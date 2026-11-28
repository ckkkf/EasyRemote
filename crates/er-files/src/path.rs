//! Path safety for incoming offers.
//!
//! A receiving peer must never be tricked into writing outside its receive
//! root. The checks here are deliberately layered:
//!
//! 1. the file name must be a single component (no separators after both
//!    separator styles are unified), non-empty, not absolute, not a Windows
//!    device name and free of NUL;
//! 2. the optional relative directory is split into components, where "..",
//!    "." and empty components are rejected and every component is scrubbed;
//! 3. directories are created one by one and any symlinked component aborts
//!    the transfer (a symlink could otherwise point at "/etc");
//! 4. an existing destination that is itself a symlink is refused even when
//!    the conflict policy says overwrite.

use crate::error::{io_error, path_invalid};
use er_core::error::Result;
use std::path::{Component, Path, PathBuf};

/// Longest accepted single path component in bytes (ext4/APFS/NTFS agree).
pub const MAX_NAME_BYTES: usize = 255;
/// Deepest accepted relative directory.
pub const MAX_DIR_DEPTH: usize = 32;
/// Longest accepted raw string before normalisation, a cheap amplification cap.
pub const MAX_RAW_BYTES: usize = 4096;

const WINDOWS_RESERVED: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8",
    "COM9", "LPT1", "LPT2", "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Unify Windows and POSIX separators so both peers agree on structure.
pub fn normalize_separators(input: &str) -> String {
    input.replace('\\', "/")
}

/// True when the string is absolute on at least one supported platform.
pub fn looks_absolute(raw: &str) -> bool {
    let unified = normalize_separators(raw);
    if unified.starts_with('/') {
        return true;
    }
    let bytes = unified.as_bytes();
    bytes.len() >= 2 && bytes[0].is_ascii_alphabetic() && bytes[1] == b':'
}

/// Windows device names are unusable on Windows and suspicious everywhere, so
/// they are rejected before any directory is created.
pub fn is_windows_reserved(name: &str) -> bool {
    let stem = name.split('.').next().unwrap_or(name).trim_end_matches(' ');
    let upper = stem.to_ascii_uppercase();
    WINDOWS_RESERVED.contains(&upper.as_str())
}

fn validate_common(raw: &str, what: &str) -> Result<()> {
    if raw.is_empty() {
        return Err(path_invalid(format!("{what} is empty")));
    }
    if raw.len() > MAX_RAW_BYTES {
        return Err(path_invalid(format!(
            "{what} is longer than {MAX_RAW_BYTES} bytes"
        )));
    }
    if raw.contains('\0') {
        return Err(path_invalid(format!("{what} contains NUL")));
    }
    Ok(())
}

fn scrub_component(input: &str) -> String {
    input
        .chars()
        .map(|c| match c {
            '<' | '>' | ':' | '"' | '|' | '?' | '*' => '_',
            c if (c as u32) < 0x20 || c as u32 == 0x7f => '_',
            c => c,
        })
        .collect()
}

/// Validate and normalise a single file name.
///
/// Illegal characters for the strictest supported platform are replaced with
/// "_"; structural problems (separators, traversal, absolute paths, device
/// names, NUL) are rejected because silently rewriting them would hide an
/// attempt to escape the receive root.
pub fn sanitize_file_name(raw: &str) -> Result<String> {
    validate_common(raw, "file name")?;
    let unified = normalize_separators(raw);
    if unified.contains('/') {
        return Err(path_invalid("file name must not contain a path separator"));
    }
    if unified == "." || unified == ".." || unified.chars().all(|c| c == '.') {
        return Err(path_invalid("file name is a traversal component"));
    }
    if looks_absolute(raw) {
        return Err(path_invalid("file name must not be absolute"));
    }
    if unified.starts_with('~') {
        return Err(path_invalid("file name must not start with '~'"));
    }
    if is_windows_reserved(&unified) {
        return Err(path_invalid("file name is a reserved device name"));
    }
    let scrubbed = scrub_component(&unified);
    // Windows silently strips trailing dots and spaces; do it explicitly so the
    // receiver and sender agree on the final name.
    let trimmed = scrubbed.trim_end_matches([' ', '.']);
    if trimmed.is_empty() {
        return Err(path_invalid("file name is empty after normalisation"));
    }
    if is_windows_reserved(trimmed) {
        return Err(path_invalid("file name is a reserved device name"));
    }
    if trimmed.len() > MAX_NAME_BYTES {
        return Err(path_invalid(format!(
            "file name exceeds {MAX_NAME_BYTES} bytes"
        )));
    }
    Ok(trimmed.to_string())
}

/// Validate and normalise an optional relative directory.
pub fn sanitize_relative_dir(raw: &str) -> Result<PathBuf> {
    validate_common(raw, "relative directory")?;
    if looks_absolute(raw) {
        return Err(path_invalid("relative directory must not be absolute"));
    }
    let unified = normalize_separators(raw);
    let mut out = PathBuf::new();
    let mut depth = 0usize;
    for part in unified.split('/') {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." {
            return Err(path_invalid("relative directory escapes the receive root"));
        }
        if part.chars().all(|c| c == '.') {
            return Err(path_invalid(
                "relative directory contains a dot-only component",
            ));
        }
        if part.starts_with('~') {
            return Err(path_invalid(
                "relative directory must not use home expansion",
            ));
        }
        if is_windows_reserved(part) {
            return Err(path_invalid(
                "relative directory uses a reserved device name",
            ));
        }
        let scrubbed = scrub_component(part);
        let trimmed = scrubbed.trim_end_matches([' ', '.']);
        if trimmed.is_empty() {
            return Err(path_invalid("relative directory component is empty"));
        }
        if trimmed.len() > MAX_NAME_BYTES {
            return Err(path_invalid(format!(
                "relative directory component exceeds {MAX_NAME_BYTES} bytes"
            )));
        }
        out.push(trimmed);
        depth += 1;
        if depth > MAX_DIR_DEPTH {
            return Err(path_invalid(format!(
                "relative directory deeper than {MAX_DIR_DEPTH}"
            )));
        }
    }
    Ok(out)
}

/// "report.pdf" + 1 -> "report (1).pdf", ".bashrc" + 1 -> ".bashrc (1)".
pub fn numbered_name(name: &str, index: u32) -> String {
    let path = Path::new(name);
    let stem = path.file_stem().and_then(|s| s.to_str()).unwrap_or(name);
    match path.extension().and_then(|e| e.to_str()) {
        Some(ext) if !stem.is_empty() => format!("{stem} ({index}).{ext}"),
        _ => format!("{stem} ({index})"),
    }
}

/// Reserved-name-aware variant operating on a full path.
pub fn numbered_path(path: &Path, index: u32) -> PathBuf {
    let parent = path.parent().map(Path::to_path_buf).unwrap_or_default();
    let name = path.file_name().and_then(|n| n.to_str()).unwrap_or("file");
    parent.join(numbered_name(name, index))
}

/// Resolve the destination for an offer below \`root\`, creating intermediate
/// directories only after every existing component passed the symlink check.
///
/// Returns the sanitised absolute destination path.
pub async fn prepare_destination(
    root: &Path,
    name: &str,
    relative_dir: Option<&str>,
) -> Result<PathBuf> {
    let name = sanitize_file_name(name)?;
    let rel = match relative_dir {
        Some(dir) if !dir.is_empty() => sanitize_relative_dir(dir)?,
        _ => PathBuf::new(),
    };

    let mut dir = root.to_path_buf();
    for component in rel.components() {
        let part = match component {
            Component::Normal(part) => part,
            _ => {
                return Err(path_invalid(
                    "relative directory contains an unexpected component",
                ))
            }
        };
        dir.push(part);
        match tokio::fs::symlink_metadata(&dir).await {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(path_invalid("directory component is a symlink"));
            }
            Ok(meta) if !meta.is_dir() => {
                return Err(path_invalid(
                    "directory component exists and is not a directory",
                ));
            }
            Ok(_) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                match tokio::fs::create_dir(&dir).await {
                    Ok(()) => {}
                    // Another transfer may have created it between the check
                    // and the create; that is fine as long as it is a real dir.
                    Err(create_err) if create_err.kind() == std::io::ErrorKind::AlreadyExists => {
                        let meta = tokio::fs::symlink_metadata(&dir)
                            .await
                            .map_err(|e| io_error("stat receive directory", e))?;
                        if meta.file_type().is_symlink() || !meta.is_dir() {
                            return Err(path_invalid(
                                "directory component is not a real directory",
                            ));
                        }
                    }
                    Err(create_err) => {
                        return Err(io_error("create receive directory", create_err));
                    }
                }
            }
            Err(err) => return Err(io_error("stat receive directory", err)),
        }
    }

    let dest = dir.join(name);
    match tokio::fs::symlink_metadata(&dest).await {
        Ok(meta) if meta.file_type().is_symlink() => {
            return Err(path_invalid("destination is a symlink"));
        }
        Ok(_) => {}
        Err(_) => {}
    }
    Ok(dest)
}

/// Re-check a destination right before publishing, because the world may have
/// changed while the bytes were in flight.
pub async fn reject_symlink(path: &Path) -> Result<()> {
    if let Ok(meta) = tokio::fs::symlink_metadata(path).await {
        if meta.file_type().is_symlink() {
            return Err(path_invalid("destination is a symlink"));
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_traversal_and_absolute_names() {
        for raw in [
            "..",
            ".",
            "../../etc/passwd",
            "/etc/passwd",
            "C:\\Windows\\win.ini",
            "a/b",
        ] {
            assert!(sanitize_file_name(raw).is_err(), "{raw} must be rejected");
        }
    }

    #[test]
    fn rejects_nul_and_reserved_names() {
        assert!(sanitize_file_name("a\0b").is_err());
        for raw in ["CON", "con.txt", "NUL", "LPT9.tar.gz", "COM1.log", "aux "] {
            assert!(sanitize_file_name(raw).is_err(), "{raw} must be rejected");
        }
    }

    #[test]
    fn scrubs_illegal_characters() {
        assert_eq!(
            sanitize_file_name("we:ird?.txt").expect("ok"),
            "we_ird_.txt"
        );
        assert_eq!(sanitize_file_name("tab\there").expect("ok"), "tab_here");
        assert_eq!(sanitize_file_name("trailing.  ").expect("ok"), "trailing");
        assert_eq!(sanitize_file_name(".bashrc").expect("ok"), ".bashrc");
    }

    #[test]
    fn rejects_overlong_names() {
        let long = "a".repeat(MAX_NAME_BYTES + 1);
        assert!(sanitize_file_name(&long).is_err());
    }

    #[test]
    fn relative_dir_normalisation() {
        assert_eq!(
            sanitize_relative_dir("2026\\11").expect("ok"),
            PathBuf::from("2026/11")
        );
        assert_eq!(
            sanitize_relative_dir("./a//b/").expect("ok"),
            PathBuf::from("a/b")
        );
        assert!(sanitize_relative_dir("../a").is_err());
        assert!(sanitize_relative_dir("a/../../b").is_err());
        assert!(sanitize_relative_dir("/abs").is_err());
        assert!(sanitize_relative_dir("C:\\abs").is_err());
        assert!(sanitize_relative_dir("a/./../b").is_err());
        let deep = (0..MAX_DIR_DEPTH + 1)
            .map(|i| format!("d{i}"))
            .collect::<Vec<_>>()
            .join("/");
        assert!(sanitize_relative_dir(&deep).is_err());
    }

    #[test]
    fn numbering_keeps_extension() {
        assert_eq!(numbered_name("report.pdf", 1), "report (1).pdf");
        assert_eq!(numbered_name("noext", 2), "noext (2)");
        assert_eq!(numbered_name(".bashrc", 1), ".bashrc (1)");
    }

    #[test]
    fn windows_separators_are_unified() {
        assert_eq!(normalize_separators("a\\b\\c"), "a/b/c");
        assert!(looks_absolute("\\\\server\\share"));
        assert!(looks_absolute("D:/data"));
    }
}
