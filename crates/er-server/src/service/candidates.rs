//! 候选地址与中继分配（从 `service.rs` 拆出，R3 单文件 ≤800 行）。
//!
//! 候选地址是打洞的输入：数量与长度都要设上限，否则一条报文就能撑爆内存。

use crate::db;
use crate::state::AppState;
use er_core::error::{EasyRemoteError, ErrorCode, Result};
use er_core::ids::SessionId;
use er_proto::api::{CandidateDto, CandidateListDto};

use super::*;

pub(super) fn validate_candidates(candidates: &[CandidateDto]) -> Result<()> {
    if candidates.is_empty() {
        return Err(EasyRemoteError::new(
            crate::error::BAD_REQUEST,
            "candidate list must not be empty",
        ));
    }
    if candidates.len() > MAX_CANDIDATES {
        return Err(EasyRemoteError::new(
            crate::error::BAD_REQUEST,
            "too many candidates in one submission",
        ));
    }
    for candidate in candidates {
        if candidate.kind.is_empty()
            || candidate.protocol.is_empty()
            || candidate.address.is_empty()
            || candidate.address.len() > MAX_CANDIDATE_ADDRESS
        {
            return Err(EasyRemoteError::new(
                crate::error::BAD_REQUEST,
                "candidate fields are invalid",
            ));
        }
    }
    Ok(())
}

/// Merge candidate rows into one deduplicated, priority-sorted list.
pub(super) fn merge_candidates(
    records: &[db::CandidateRecord],
) -> Result<(Vec<CandidateDto>, u32)> {
    let mut seen = HashSet::new();
    let mut merged = Vec::new();
    let mut generation = 0u32;
    for record in records {
        generation = generation.max(record.generation);
        let parsed: Vec<CandidateDto> = serde_json::from_str(&record.payload).map_err(|err| {
            EasyRemoteError::new(ErrorCode::InternalError, "stored candidates are invalid")
                .with_detail(err.to_string())
        })?;
        for candidate in parsed {
            let key = format!(
                "{}|{}|{}",
                candidate.kind, candidate.address, candidate.protocol
            );
            if seen.insert(key) {
                merged.push(candidate);
            }
        }
    }
    merged.sort_by_key(|candidate| std::cmp::Reverse(candidate.priority));
    Ok((merged, generation))
}

/// Store candidates and forward them to the peer.
pub async fn submit_candidates(
    state: &AppState,
    device: &DeviceRecord,
    session_id: SessionId,
    generation_hint: Option<u32>,
    candidates: Vec<CandidateDto>,
    now: i64,
) -> Result<CandidateListDto> {
    validate_candidates(&candidates)?;
    let record = load_record(state, session_id, now).await?;
    if record.host_device_id != device.id && record.controller_device_id != device.id {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionPermissionDenied,
            "device is not a participant of this session",
        ));
    }
    if parse_state(&record.state)?.is_terminal() {
        return Err(EasyRemoteError::new(
            ErrorCode::SessionExpired,
            "session already finished",
        ));
    }
    let device_id = device.id;
    let next = db::next_candidate_generation(state.db.pool(), session_id, device_id).await?;
    let generation = generation_hint.unwrap_or(0).max(next);
    let payload = serde_json::to_string(&candidates)?;
    db::upsert_candidates(
        state.db.pool(),
        session_id,
        device_id,
        generation,
        &payload,
        now,
    )
    .await?;
    let peer = if record.host_device_id == device.id {
        record.controller_device_id
    } else {
        record.host_device_id
    };
    state.hub.send(
        peer,
        SignalServerToClient::Candidates {
            session_id,
            generation,
            candidates,
        },
    );
    list_candidates_inner(state, session_id).await
}

async fn list_candidates_inner(
    state: &AppState,
    session_id: SessionId,
) -> Result<CandidateListDto> {
    let records = db::list_candidates(state.db.pool(), session_id).await?;
    let (candidates, generation) = merge_candidates(&records)?;
    Ok(CandidateListDto {
        session_id,
        candidates,
        generation,
    })
}

/// List every candidate known for the session.
pub async fn list_candidates(state: &AppState, session_id: SessionId) -> Result<CandidateListDto> {
    list_candidates_inner(state, session_id).await
}
