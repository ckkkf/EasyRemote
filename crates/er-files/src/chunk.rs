//! Frame codec for the file channel.
//!
//! \`FrameKind::File\` carries two payload shapes: a JSON control message and a
//! binary chunk. They share the frame kind because the protocol reserves one
//! channel per concern, so the decoder has to disambiguate.
//!
//! Every control message is a JSON object and therefore starts with "{", while
//! a chunk starts with a raw 16 byte transfer id. A chunk id can, by chance,
//! start with the same byte, so the decoder tries JSON first and only then falls
//! back to the binary layout; a random 29+ byte prefix cannot parse as a valid
//! \`FileMessage\`.

use bytes::Bytes;
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_core::ids::TransferId;
use er_proto::file::{ChunkHeader, FileMessage, MAX_CHUNK_LEN};
use er_proto::{Frame, FrameKind};

/// Decoded content of one file frame.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum FileFrame {
    Control(FileMessage),
    Chunk { header: ChunkHeader, body: Bytes },
}

/// Build a chunk frame, validating the payload size before allocation.
pub fn encode_chunk(
    transfer_id: TransferId,
    offset: u64,
    last: bool,
    payload: &[u8],
) -> Result<Frame> {
    if payload.len() > MAX_CHUNK_LEN {
        return Err(EasyRemoteError::new(
            ErrorCode::FileTooLarge,
            "chunk payload exceeds MAX_CHUNK_LEN",
        ));
    }
    let header = ChunkHeader {
        transfer_id,
        offset,
        len: payload.len() as u32,
        last,
    };
    let bytes = header.encode(payload)?;
    Ok(Frame::new(FrameKind::File, bytes))
}

/// Build a control frame.
pub fn encode_control(message: &FileMessage) -> Result<Frame> {
    let payload = serde_json::to_vec(message)?;
    Ok(Frame::new(FrameKind::File, payload))
}

/// Decode one frame received on the file channel.
pub fn decode_file_frame(frame: &Frame) -> Result<FileFrame> {
    if frame.kind != FrameKind::File {
        return Err(EasyRemoteError::new(
            ErrorCode::InternalError,
            format!("unexpected frame kind {:?} on the file channel", frame.kind),
        ));
    }
    let payload = frame.payload.clone();
    if payload.first() == Some(&b'{') {
        match serde_json::from_slice::<FileMessage>(&payload) {
            Ok(message) => return Ok(FileFrame::Control(message)),
            Err(json_err) => {
                // A binary chunk may legitimately begin with the same byte.
                return match ChunkHeader::decode(payload) {
                    Ok((header, body)) => Ok(FileFrame::Chunk { header, body }),
                    Err(_) => Err(EasyRemoteError::new(
                        ErrorCode::FileChunkOutOfOrder,
                        "file frame is neither a control message nor a chunk",
                    )
                    .with_detail(json_err.to_string())),
                };
            }
        }
    }
    let (header, body) = ChunkHeader::decode(payload)?;
    Ok(FileFrame::Chunk { header, body })
}

#[cfg(test)]
mod tests {
    use super::*;
    use er_core::error::ErrorCode;
    use er_proto::file::ConflictPolicy;

    #[test]
    fn chunk_roundtrip() {
        let id = TransferId::from_bytes([7u8; 16]);
        let frame = encode_chunk(id, 4096, true, &vec![3u8; 1000]).expect("encode");
        match decode_file_frame(&frame).expect("decode") {
            FileFrame::Chunk { header, body } => {
                assert_eq!(header.transfer_id, id);
                assert_eq!(header.offset, 4096);
                assert!(header.last);
                assert_eq!(body.len(), 1000);
            }
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn control_roundtrip() {
        let message = FileMessage::Accept(er_proto::file::FileAccept {
            transfer_id: TransferId::generate(),
            start_offset: 1024,
            chunk_size: 65536,
        });
        let frame = encode_control(&message).expect("encode");
        assert_eq!(
            decode_file_frame(&frame).expect("decode"),
            FileFrame::Control(message)
        );
    }

    #[test]
    fn rejects_wrong_frame_kind() {
        let frame = Frame::new(FrameKind::Control, b"{}".to_vec());
        let err = decode_file_frame(&frame).expect_err("must reject");
        assert_eq!(err.code, ErrorCode::InternalError);
    }

    #[test]
    fn rejects_garbage_payload() {
        let frame = Frame::new(FrameKind::File, vec![0xff; 4]);
        assert!(decode_file_frame(&frame).is_err());
    }

    #[test]
    fn rejects_oversized_chunk_before_encoding() {
        let id = TransferId::generate();
        let payload = vec![0u8; MAX_CHUNK_LEN + 1];
        let err = encode_chunk(id, 0, false, &payload).expect_err("must reject");
        assert_eq!(err.code, ErrorCode::FileTooLarge);
    }

    #[test]
    fn offer_with_brace_in_name_still_parses_as_control() {
        let offer = FileMessage::Offer(er_proto::file::FileOffer {
            transfer_id: TransferId::generate(),
            name: "{brace.txt".into(),
            relative_dir: None,
            size: 10,
            mtime_ms: 0,
            sha256: "b".repeat(64),
            chunk_size: 65536,
            resume_from: 0,
            conflict_policy: ConflictPolicy::Rename,
        });
        let frame = encode_control(&offer).expect("encode");
        assert!(matches!(
            decode_file_frame(&frame).expect("decode"),
            FileFrame::Control(_)
        ));
    }
}
