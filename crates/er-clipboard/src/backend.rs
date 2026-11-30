//! Clipboard backends.
//!
//! The trait is synchronous because the native APIs are: NSPasteboard,
//! Win32 OpenClipboard and X11 selections are all blocking and partly
//! thread-affine. \`ClipboardSync\` offloads every call to the blocking pool.
//!
//! V1 ships the macOS \`pbcopy\`/\`pbpaste\` backend. It is a deliberate
//! placeholder: it cannot see rich formats or change counts, and it spawns two
//! short-lived processes per poll. The interface is what matters; swapping in an
//! NSPasteboard backend later must not touch the sync engine.

use er_core::error::{EasyRemoteError, ErrorCode, Result};
#[cfg(target_os = "windows")]
use std::path::PathBuf;
use std::sync::Mutex;

/// Blocking clipboard access.
pub trait ClipboardBackend: Send + Sync + 'static {
    /// Current clipboard text; \`Ok(None)\` when the clipboard is empty or holds
    /// a non-text payload.
    fn read_text(&self) -> Result<Option<String>>;

    /// Replace the clipboard text.
    fn write_text(&self, text: &str) -> Result<()>;

    /// Short identifier used in logs and status reporting.
    fn name(&self) -> &'static str {
        "custom"
    }
}

fn backend_error(operation: &str, detail: impl std::fmt::Display) -> EasyRemoteError {
    EasyRemoteError::new(
        ErrorCode::InternalError,
        format!("clipboard backend failed to {operation}"),
    )
    .with_detail(detail.to_string())
}

/// In-memory backend for tests and for headless integration runs.
#[derive(Debug, Default)]
pub struct MemoryBackend {
    state: Mutex<MemoryState>,
}

#[derive(Debug, Default)]
struct MemoryState {
    text: Option<String>,
    reads: u64,
    writes: u64,
    fail_reads: u32,
    fail_writes: u32,
}

fn lock_state(state: &Mutex<MemoryState>) -> std::sync::MutexGuard<'_, MemoryState> {
    state.lock().unwrap_or_else(|poison| poison.into_inner())
}

impl MemoryBackend {
    pub fn new() -> Self {
        Self::default()
    }

    /// Pretend the user copied something before the engine started.
    pub fn seed(&self, text: &str) {
        lock_state(&self.state).text = Some(text.to_string());
    }

    pub fn contents(&self) -> Option<String> {
        lock_state(&self.state).text.clone()
    }

    pub fn read_count(&self) -> u64 {
        lock_state(&self.state).reads
    }

    pub fn write_count(&self) -> u64 {
        lock_state(&self.state).writes
    }

    /// Make the next \`count\` reads fail, to exercise backoff paths.
    pub fn fail_next_reads(&self, count: u32) {
        lock_state(&self.state).fail_reads = count;
    }

    /// Make the next \`count\` writes fail, to exercise permission/backoff paths.
    pub fn fail_next_writes(&self, count: u32) {
        lock_state(&self.state).fail_writes = count;
    }
}

impl ClipboardBackend for MemoryBackend {
    fn read_text(&self) -> Result<Option<String>> {
        let mut state = lock_state(&self.state);
        state.reads += 1;
        if state.fail_reads > 0 {
            state.fail_reads -= 1;
            return Err(backend_error("read", "injected read failure"));
        }
        Ok(state.text.clone())
    }

    fn write_text(&self, text: &str) -> Result<()> {
        let mut state = lock_state(&self.state);
        state.writes += 1;
        if state.fail_writes > 0 {
            state.fail_writes -= 1;
            return Err(backend_error("write", "injected write failure"));
        }
        state.text = Some(text.to_string());
        Ok(())
    }

    fn name(&self) -> &'static str {
        "memory"
    }
}

/// macOS \`pbcopy\`/\`pbpaste\` backend (V1).
///
/// Limitations, documented on purpose: text only, no change counter (so the
/// engine must poll and diff), and a process spawn per call.
#[cfg(target_os = "macos")]
#[derive(Debug, Default, Clone, Copy)]
pub struct MacOsPbcopyBackend;

#[cfg(target_os = "macos")]
impl MacOsPbcopyBackend {
    pub fn new() -> Self {
        Self
    }
}

#[cfg(target_os = "macos")]
impl ClipboardBackend for MacOsPbcopyBackend {
    fn read_text(&self) -> Result<Option<String>> {
        use std::process::Command;

        let output = Command::new("pbpaste")
            .output()
            .map_err(|err| backend_error("spawn pbpaste", err))?;
        if !output.status.success() {
            return Err(EasyRemoteError::new(
                ErrorCode::InternalError,
                format!("pbpaste exited with {}", output.status),
            )
            .with_detail(String::from_utf8_lossy(&output.stderr).trim().to_string()));
        }
        if output.stdout.is_empty() {
            return Ok(None);
        }
        String::from_utf8(output.stdout).map(Some).map_err(|_| {
            EasyRemoteError::new(
                ErrorCode::ClipboardUnsupportedFormat,
                "clipboard content is not valid UTF-8",
            )
        })
    }

    fn write_text(&self, text: &str) -> Result<()> {
        use std::io::Write;
        use std::process::{Command, Stdio};

        let mut child = Command::new("pbcopy")
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| backend_error("spawn pbcopy", err))?;
        {
            let stdin = child.stdin.as_mut().ok_or_else(|| {
                EasyRemoteError::new(ErrorCode::InternalError, "pbcopy stdin is unavailable")
            })?;
            stdin
                .write_all(text.as_bytes())
                .and_then(|()| stdin.flush())
                .map_err(|err| backend_error("write to pbcopy", err))?;
        }
        // Close the pipe so pbcopy sees EOF and exits.
        drop(child.stdin.take());
        let output = child
            .wait_with_output()
            .map_err(|err| backend_error("wait for pbcopy", err))?;
        if !output.status.success() {
            return Err(EasyRemoteError::new(
                ErrorCode::InternalError,
                format!("pbcopy exited with {}", output.status),
            )
            .with_detail(String::from_utf8_lossy(&output.stderr).trim().to_string()));
        }
        Ok(())
    }

    fn name(&self) -> &'static str {
        "macos-pbcopy-v1"
    }
}

/// PowerShell script that prints the clipboard text.
///
/// PowerShell 5.1 writes stdout in the console code page, so the encoding is
/// forced to UTF-8 first. `[Console]::Out.Write` (rather than plain
/// `Get-Clipboard -Raw`) keeps the bytes exact: the host does not append a
/// newline, so the engine's content digest is stable for text without a
/// trailing line break.
#[cfg(any(target_os = "windows", test))]
pub const WINDOWS_READ_SCRIPT: &str =
    "[Console]::OutputEncoding=[Text.Encoding]::UTF8; [Console]::Out.Write((Get-Clipboard -Raw))";

/// PowerShell script that replaces the clipboard text with whatever arrives on
/// stdin. Passing the text through the pipe avoids every quoting and
/// command-line length limit that an argument would impose.
///
/// `[Console]::In` decodes stdin with the console input code page (an OEM
/// code page on a default Windows install), so UTF-8 bytes from our pipe would
/// be turned into '?' before they ever reach the clipboard. Reading the raw
/// standard input through a UTF-8 `StreamReader` keeps non-ASCII text intact;
/// this was observed in a real Windows-to-macOS run where Chinese text arrived
/// as a row of question marks.
#[cfg(any(target_os = "windows", test))]
pub const WINDOWS_WRITE_SCRIPT: &str = "$sr=New-Object IO.StreamReader([Console]::OpenStandardInput(),[Text.Encoding]::UTF8); Set-Clipboard -Value $sr.ReadToEnd()";

/// argv for one non-interactive PowerShell script.
#[cfg(any(target_os = "windows", test))]
pub fn windows_powershell_args(script: &'static str) -> [&'static str; 4] {
    ["-NoProfile", "-NonInteractive", "-Command", script]
}

/// Decode the UTF-8 bytes produced by [`WINDOWS_READ_SCRIPT`].
///
/// Empty output means "the clipboard is empty or holds a non-text payload":
/// `Get-Clipboard -Raw` returns `$null` for those, and writing `$null` emits no
/// bytes. A UTF-8 BOM is tolerated because older PowerShell hosts prepend one.
#[cfg(any(target_os = "windows", test))]
pub fn decode_windows_clipboard(bytes: &[u8]) -> Result<Option<String>> {
    let body = bytes.strip_prefix(&[0xEF, 0xBB, 0xBF]).unwrap_or(bytes);
    if body.is_empty() {
        return Ok(None);
    }
    std::str::from_utf8(body)
        .map(|text| Some(text.to_string()))
        .map_err(|_| {
            EasyRemoteError::new(
                ErrorCode::ClipboardUnsupportedFormat,
                "clipboard content is not valid UTF-8",
            )
        })
}

/// Windows backend built on the PowerShell clipboard cmdlets, with `clip.exe` as
/// a write-only fallback.
///
/// Limitations, documented on purpose: text only, one process spawn per read
/// (the engine polls, so a poll interval of a few hundred milliseconds is
/// assumed), and `Get-Clipboard -Raw` cannot report a change counter. The
/// `clip.exe` fallback writes through the ANSI code page, so it is only chosen
/// when PowerShell cannot run at all.
#[cfg(target_os = "windows")]
#[derive(Debug, Clone)]
pub struct WindowsClipboardBackend {
    powershell: PathBuf,
    clip: PathBuf,
}

#[cfg(target_os = "windows")]
impl Default for WindowsClipboardBackend {
    fn default() -> Self {
        Self::new()
    }
}

#[cfg(target_os = "windows")]
impl WindowsClipboardBackend {
    pub fn new() -> Self {
        Self {
            powershell: PathBuf::from("powershell.exe"),
            clip: PathBuf::from("clip.exe"),
        }
    }

    /// Backend with explicit executables; used by tests to reach the error
    /// paths without touching the real clipboard.
    pub fn with_programs(powershell: impl Into<PathBuf>, clip: impl Into<PathBuf>) -> Self {
        Self {
            powershell: powershell.into(),
            clip: clip.into(),
        }
    }

    fn write_via_powershell(&self, text: &str) -> Result<()> {
        use std::io::Write;
        use std::process::{Command, Stdio};

        let mut child = Command::new(&self.powershell)
            .args(windows_powershell_args(WINDOWS_WRITE_SCRIPT))
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| backend_error("spawn powershell.exe Set-Clipboard", err))?;
        {
            let stdin = child.stdin.as_mut().ok_or_else(|| {
                EasyRemoteError::new(
                    ErrorCode::InternalError,
                    "powershell.exe stdin is unavailable",
                )
            })?;
            stdin
                .write_all(text.as_bytes())
                .and_then(|()| stdin.flush())
                .map_err(|err| backend_error("write clipboard text to powershell.exe", err))?;
        }
        // Close the pipe so ReadToEnd() sees EOF and the script proceeds.
        drop(child.stdin.take());
        let output = child
            .wait_with_output()
            .map_err(|err| backend_error("wait for powershell.exe", err))?;
        if !output.status.success() {
            return Err(EasyRemoteError::new(
                ErrorCode::InternalError,
                format!("powershell.exe Set-Clipboard exited with {}", output.status),
            )
            .with_detail(String::from_utf8_lossy(&output.stderr).trim().to_string()));
        }
        Ok(())
    }

    fn write_via_clip(&self, text: &str) -> Result<()> {
        use std::io::Write;
        use std::process::{Command, Stdio};

        let mut child = Command::new(&self.clip)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|err| backend_error("spawn clip.exe", err))?;
        {
            let stdin = child.stdin.as_mut().ok_or_else(|| {
                EasyRemoteError::new(ErrorCode::InternalError, "clip.exe stdin is unavailable")
            })?;
            stdin
                .write_all(text.as_bytes())
                .and_then(|()| stdin.flush())
                .map_err(|err| backend_error("write clipboard text to clip.exe", err))?;
        }
        drop(child.stdin.take());
        let output = child
            .wait_with_output()
            .map_err(|err| backend_error("wait for clip.exe", err))?;
        if !output.status.success() {
            return Err(EasyRemoteError::new(
                ErrorCode::InternalError,
                format!("clip.exe exited with {}", output.status),
            )
            .with_detail(String::from_utf8_lossy(&output.stderr).trim().to_string()));
        }
        Ok(())
    }
}

#[cfg(target_os = "windows")]
impl ClipboardBackend for WindowsClipboardBackend {
    fn read_text(&self) -> Result<Option<String>> {
        use std::process::{Command, Stdio};

        let output = Command::new(&self.powershell)
            .args(windows_powershell_args(WINDOWS_READ_SCRIPT))
            .stdin(Stdio::null())
            .output()
            .map_err(|err| backend_error("spawn powershell.exe Get-Clipboard", err))?;
        if !output.status.success() {
            return Err(EasyRemoteError::new(
                ErrorCode::InternalError,
                format!("powershell.exe Get-Clipboard exited with {}", output.status),
            )
            .with_detail(String::from_utf8_lossy(&output.stderr).trim().to_string()));
        }
        decode_windows_clipboard(&output.stdout)
    }

    fn write_text(&self, text: &str) -> Result<()> {
        match self.write_via_powershell(text) {
            Ok(()) => Ok(()),
            Err(primary) => {
                let primary_detail = primary
                    .detail
                    .clone()
                    .unwrap_or_else(|| primary.message.clone());
                match self.write_via_clip(text) {
                    Ok(()) => {
                        tracing::warn!(
                            error = %primary_detail,
                            "powershell.exe could not write the clipboard; clip.exe succeeded"
                        );
                        Ok(())
                    }
                    Err(secondary) => {
                        let secondary_detail = secondary
                            .detail
                            .clone()
                            .unwrap_or_else(|| secondary.message.clone());
                        Err(EasyRemoteError::new(
                            ErrorCode::InternalError,
                            "clipboard backend failed to write",
                        )
                        .with_detail(format!(
                            "powershell.exe: {primary_detail}; clip.exe: {secondary_detail}"
                        )))
                    }
                }
            }
        }
    }

    fn name(&self) -> &'static str {
        "windows-powershell"
    }
}

/// Backend used when the platform has no implementation yet.
#[derive(Debug, Default, Clone, Copy)]
pub struct UnsupportedBackend;

impl ClipboardBackend for UnsupportedBackend {
    fn read_text(&self) -> Result<Option<String>> {
        Err(EasyRemoteError::new(
            ErrorCode::NotImplemented,
            "no clipboard backend for this platform",
        ))
    }

    fn write_text(&self, _text: &str) -> Result<()> {
        Err(EasyRemoteError::new(
            ErrorCode::NotImplemented,
            "no clipboard backend for this platform",
        ))
    }

    fn name(&self) -> &'static str {
        "unsupported"
    }
}

#[cfg(target_os = "macos")]
pub type PlatformBackend = MacOsPbcopyBackend;

#[cfg(target_os = "windows")]
pub type PlatformBackend = WindowsClipboardBackend;

#[cfg(not(any(target_os = "macos", target_os = "windows")))]
pub type PlatformBackend = UnsupportedBackend;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_backend_roundtrips_text() {
        let backend = MemoryBackend::new();
        assert_eq!(backend.read_text().expect("read"), None);
        backend.write_text("hello").expect("write");
        assert_eq!(backend.read_text().expect("read"), Some("hello".into()));
        assert_eq!(backend.contents(), Some("hello".into()));
        assert_eq!(backend.read_count(), 2);
        assert_eq!(backend.write_count(), 1);
    }

    #[test]
    fn seeded_text_is_visible_without_a_write() {
        let backend = MemoryBackend::new();
        backend.seed("preexisting");
        assert_eq!(
            backend.read_text().expect("read"),
            Some("preexisting".into())
        );
        assert_eq!(backend.write_count(), 0);
    }

    #[test]
    fn injected_failures_are_one_shot() {
        let backend = MemoryBackend::new();
        backend.seed("keep");
        backend.fail_next_reads(1);
        let err = backend.read_text().expect_err("read must fail");
        assert_eq!(err.code, ErrorCode::InternalError);
        assert_eq!(backend.read_text().expect("read"), Some("keep".into()));

        backend.fail_next_writes(1);
        let err = backend.write_text("nope").expect_err("write must fail");
        assert_eq!(err.code, ErrorCode::InternalError);
        assert_eq!(
            backend.contents(),
            Some("keep".into()),
            "failed write is a no-op"
        );
        backend.write_text("done").expect("write");
        assert_eq!(backend.contents(), Some("done".into()));
    }

    #[test]
    fn empty_write_clears_the_clipboard() {
        let backend = MemoryBackend::new();
        backend.write_text("x").expect("write");
        backend.write_text("").expect("clear");
        assert_eq!(backend.read_text().expect("read"), Some(String::new()));
    }

    #[test]
    fn windows_read_script_forces_utf8_and_exact_bytes() {
        let args = windows_powershell_args(WINDOWS_READ_SCRIPT);
        assert_eq!(args[0], "-NoProfile");
        assert_eq!(args[1], "-NonInteractive");
        assert_eq!(args[2], "-Command");
        assert!(args[3].contains("Get-Clipboard -Raw"));
        assert!(
            args[3].contains("[Console]::OutputEncoding=[Text.Encoding]::UTF8"),
            "read script must force UTF-8: {}",
            args[3]
        );
        // Plain Get-Clipboard would let PowerShell append a newline to the
        // text; the byte-exact form must be used instead.
        assert!(args[3].contains("[Console]::Out.Write"));
    }

    #[test]
    fn windows_write_script_reads_stdin_as_utf8() {
        let args = windows_powershell_args(WINDOWS_WRITE_SCRIPT);
        assert!(args[3].contains("Set-Clipboard"));
        // UTF-8 must be explicit: [Console]::In uses the console input code
        // page, which mangles non-ASCII text on a default Windows install.
        assert!(
            args[3].contains("[Text.Encoding]::UTF8"),
            "write script must decode stdin as UTF-8: {}",
            args[3]
        );
        assert!(args[3].contains("OpenStandardInput"));
        assert!(
            !args[3].contains("[Console]::In.ReadToEnd()"),
            "the console reader must not be used: {}",
            args[3]
        );
    }

    #[test]
    fn windows_output_decoding_handles_empty_bom_and_invalid_utf8() {
        // Empty clipboard: Get-Clipboard -Raw is $null and prints nothing.
        assert_eq!(decode_windows_clipboard(b"").expect("empty"), None);
        // BOM only.
        assert_eq!(
            decode_windows_clipboard(&[0xEF, 0xBB, 0xBF]).expect("bom"),
            None
        );
        // BOM plus content, and plain multi-byte content.
        assert_eq!(
            decode_windows_clipboard(&[0xEF, 0xBB, 0xBF, b'h', b'i']).expect("bom text"),
            Some("hi".to_string())
        );
        let text = "剪贴板-café";
        assert_eq!(
            decode_windows_clipboard(text.as_bytes()).expect("utf8"),
            Some(text.to_string())
        );
        // A non-UTF-8 payload is a format problem, not an internal failure.
        let err = decode_windows_clipboard(&[0xFF, 0xFE, 0x41]).expect_err("invalid utf8");
        assert_eq!(err.code, ErrorCode::ClipboardUnsupportedFormat);
    }

    #[cfg(target_os = "windows")]
    #[test]
    fn missing_powershell_reports_the_spawn_failure() {
        let backend = WindowsClipboardBackend::with_programs(
            "C:\\nonexistent\\powershell.exe",
            "C:\\nonexistent\\clip.exe",
        );
        let err = backend.read_text().expect_err("read must fail");
        assert_eq!(err.code, ErrorCode::InternalError);
        assert_eq!(
            err.message,
            "clipboard backend failed to spawn powershell.exe Get-Clipboard"
        );
        let detail = err.detail.unwrap_or_default();
        assert!(
            !detail.is_empty(),
            "the spawn error must be preserved as detail"
        );

        // Write tries PowerShell first and then clip.exe; both are missing, so
        // the combined failure names both programs.
        let err = backend.write_text("x").expect_err("write must fail");
        assert_eq!(err.code, ErrorCode::InternalError);
        let detail = err.detail.unwrap_or_default();
        assert!(detail.contains("powershell.exe"), "{detail}");
        assert!(detail.contains("clip.exe"), "{detail}");
    }

    #[cfg(target_os = "windows")]
    #[test]
    #[ignore = "writes the real Windows clipboard; the clipboard is session scoped, so run it from an interactive session with --ignored"]
    fn real_clipboard_roundtrips_through_powershell() {
        let backend = WindowsClipboardBackend::new();
        let payload = "easyremote-windows-clipboard-测试";
        backend.write_text(payload).expect("write");
        assert_eq!(
            backend.read_text().expect("read"),
            Some(payload.to_string())
        );
        backend.write_text("").expect("clear");
        assert_eq!(backend.name(), "windows-powershell");
    }

    #[test]
    fn unsupported_backend_reports_not_implemented() {
        let backend = UnsupportedBackend;
        assert_eq!(
            backend.read_text().expect_err("read").code,
            ErrorCode::NotImplemented
        );
        assert_eq!(
            backend.write_text("x").expect_err("write").code,
            ErrorCode::NotImplemented
        );
    }
}
