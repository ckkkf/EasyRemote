//! Error construction helpers.
//!
//! Every failure surfaced by this crate carries an ER-6xxx code from the core
//! registry, so callers never have to guess whether something is a path
//! problem, a capacity problem or a protocol problem.

use er_core::error::{EasyRemoteError, ErrorCode};

/// Map an I/O failure onto the stable error registry.
pub(crate) fn io_error(context: &str, err: std::io::Error) -> EasyRemoteError {
    let code = match err.kind() {
        std::io::ErrorKind::NotFound => ErrorCode::FileNotFound,
        std::io::ErrorKind::PermissionDenied => ErrorCode::FileAccessDenied,
        std::io::ErrorKind::AlreadyExists => ErrorCode::FileAlreadyExists,
        std::io::ErrorKind::InvalidInput => ErrorCode::FilePathInvalid,
        std::io::ErrorKind::InvalidData => ErrorCode::InternalStorage,
        std::io::ErrorKind::WriteZero => ErrorCode::FileTransferAborted,
        std::io::ErrorKind::UnexpectedEof => ErrorCode::FileTransferAborted,
        _ => ErrorCode::InternalStorage,
    };
    // ENOSPC on Unix; keeping the raw check avoids depending on newer
    // ErrorKind variants than the workspace MSRV allows.
    let code = if err.raw_os_error() == Some(28) {
        ErrorCode::FileSpaceInsufficient
    } else {
        code
    };
    EasyRemoteError::new(code, format!("{context}: {}", err.kind())).with_detail(err.to_string())
}

pub(crate) fn path_invalid(message: impl Into<String>) -> EasyRemoteError {
    EasyRemoteError::new(ErrorCode::FilePathInvalid, message)
}

pub(crate) fn too_large(message: impl Into<String>) -> EasyRemoteError {
    EasyRemoteError::new(ErrorCode::FileTooLarge, message)
}

pub(crate) fn aborted(message: impl Into<String>) -> EasyRemoteError {
    EasyRemoteError::new(ErrorCode::FileTransferAborted, message)
}

pub(crate) fn timeout_error(message: impl Into<String>) -> EasyRemoteError {
    EasyRemoteError::new(ErrorCode::FileTransferTimeout, message)
}

pub(crate) fn cancelled() -> EasyRemoteError {
    EasyRemoteError::new(ErrorCode::Cancelled, "file transfer cancelled")
}

pub(crate) fn cancelled_with(reason: impl Into<String>) -> EasyRemoteError {
    EasyRemoteError::new(ErrorCode::Cancelled, reason)
}

pub(crate) fn chunk_out_of_order(message: impl Into<String>) -> EasyRemoteError {
    EasyRemoteError::new(ErrorCode::FileChunkOutOfOrder, message)
}

pub(crate) fn hash_mismatch(expected: &str, actual: &str) -> EasyRemoteError {
    EasyRemoteError::new(
        ErrorCode::FileHashMismatch,
        "received file digest does not match the offer",
    )
    .with_detail(format!("expected {expected}, got {actual}"))
}

pub(crate) fn invalid_offer(message: impl Into<String>) -> EasyRemoteError {
    EasyRemoteError::new(ErrorCode::FileTransferAborted, message)
}

/// Turn a numeric peer code back into a registry entry. Unknown numbers stay
/// internal errors, which keeps the remote value visible only in the message.
pub(crate) fn code_from_peer(number: u16) -> ErrorCode {
    match number {
        6001 => ErrorCode::FileAccessDenied,
        6002 => ErrorCode::FileNotFound,
        6003 => ErrorCode::FileAlreadyExists,
        6004 => ErrorCode::FilePathInvalid,
        6005 => ErrorCode::FileTooLarge,
        6006 => ErrorCode::FileSpaceInsufficient,
        6007 => ErrorCode::FileHashMismatch,
        6008 => ErrorCode::FileTransferAborted,
        6009 => ErrorCode::FileTransferTimeout,
        6010 => ErrorCode::FileChunkOutOfOrder,
        9007 => ErrorCode::Cancelled,
        _ => ErrorCode::InternalError,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn io_errors_map_to_registry() {
        let missing = std::io::Error::new(std::io::ErrorKind::NotFound, "gone");
        assert_eq!(io_error("open", missing).code, ErrorCode::FileNotFound);

        let denied = std::io::Error::new(std::io::ErrorKind::PermissionDenied, "nope");
        assert_eq!(io_error("open", denied).code, ErrorCode::FileAccessDenied);

        let exists = std::io::Error::new(std::io::ErrorKind::AlreadyExists, "dup");
        assert_eq!(
            io_error("create", exists).code,
            ErrorCode::FileAlreadyExists
        );

        let weird = std::io::Error::new(std::io::ErrorKind::Other, "odd");
        assert_eq!(io_error("stat", weird).code, ErrorCode::InternalStorage);
    }

    #[test]
    fn hash_mismatch_is_er_6007() {
        let err = hash_mismatch("aa", "bb");
        assert_eq!(err.code.token(), "ER-6007");
    }

    #[test]
    fn peer_codes_roundtrip() {
        assert_eq!(code_from_peer(6007), ErrorCode::FileHashMismatch);
        assert_eq!(code_from_peer(6004), ErrorCode::FilePathInvalid);
        assert_eq!(code_from_peer(9007), ErrorCode::Cancelled);
        assert_eq!(code_from_peer(1234), ErrorCode::InternalError);
    }
}
