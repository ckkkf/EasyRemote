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

#[cfg(not(target_os = "macos"))]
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
