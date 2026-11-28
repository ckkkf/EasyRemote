//! Incremental Annex-B byte-stream scanning.
//!
//! ffmpeg writes H.264 as an Annex-B byte stream: NAL units are separated by
//! 3-byte (`00 00 01`) or 4-byte (`00 00 00 01`) start codes. Reads from the
//! child process arrive in arbitrary chunks, so start codes are frequently
//! split across two reads. [`AnnexBScanner`] keeps the tail of a partially
//! received start code and only emits a NAL once its terminating start code has
//! been observed (or the stream ends), which also removes the trailing zero
//! bytes belonging to a 4-byte start code.
//!
//! [`AccessUnitAssembler`] then groups NAL units into access units (one coded
//! picture) using the rules from ITU-T H.264 Annex B:
//!
//! * an access unit delimiter (type 9) or a parameter-set / SEI NAL (types 6,
//!   7, 8, 13..18) that follows a slice starts the next access unit;
//! * a VCL NAL whose `first_mb_in_slice` is 0 starts the next access unit;
//! * slices with `first_mb_in_slice > 0` belong to the picture being built
//!   (multi-slice pictures are common with hardware encoders).

use crate::h264::first_mb_in_slice;

/// Start code emitted when re-serialising NAL units.
pub const START_CODE: [u8; 4] = [0x00, 0x00, 0x00, 0x01];

/// H.264 NAL unit type constants used by the pipeline.
pub mod nal_type {
    pub const NON_IDR_SLICE: u8 = 1;
    pub const IDR_SLICE: u8 = 5;
    pub const SEI: u8 = 6;
    pub const SPS: u8 = 7;
    pub const PPS: u8 = 8;
    pub const AUD: u8 = 9;
}

/// NAL unit type of a raw NAL (with header byte, without start code).
pub fn nal_type(nal: &[u8]) -> u8 {
    nal.first().map(|byte| byte & 0x1f).unwrap_or(0)
}

/// Whether the type carries slice data (VCL).
pub const fn is_vcl(unit_type: u8) -> bool {
    unit_type >= 1 && unit_type <= 5
}

fn find_start_code(buf: &[u8]) -> Option<(usize, usize)> {
    let mut i = 0;
    while i + 2 < buf.len() {
        if buf[i] == 0 && buf[i + 1] == 0 {
            if buf[i + 2] == 1 {
                return Some((i, 3));
            }
            if i + 3 < buf.len() && buf[i + 2] == 0 && buf[i + 3] == 1 {
                return Some((i, 4));
            }
        }
        i += 1;
    }
    None
}

fn trim_trailing_zeros(buf: &[u8]) -> &[u8] {
    let mut end = buf.len();
    while end > 0 && buf[end - 1] == 0 {
        end -= 1;
    }
    &buf[..end]
}

/// Bytes buffered before the scanner compacts its window.
const COMPACT_THRESHOLD: usize = 64 * 1024;

/// Incremental NAL splitter.
#[derive(Debug, Default)]
pub struct AnnexBScanner {
    buf: Vec<u8>,
    rescan_from: usize,
    data_start: Option<usize>,
    nal_count: u64,
}

impl AnnexBScanner {
    pub fn new() -> Self {
        Self::default()
    }

    /// Feed a chunk; returns every NAL unit completed by this chunk.
    pub fn push(&mut self, data: &[u8]) -> Vec<Vec<u8>> {
        if data.is_empty() {
            return Vec::new();
        }
        self.buf.extend_from_slice(data);
        let mut out = Vec::new();
        let mut pos = self.rescan_from;
        while let Some((offset, len)) = find_start_code(&self.buf[pos..]) {
            let abs = pos + offset;
            if let Some(start) = self.data_start {
                if abs > start {
                    let nal = trim_trailing_zeros(&self.buf[start..abs]);
                    if !nal.is_empty() {
                        self.nal_count += 1;
                        out.push(nal.to_vec());
                    }
                }
            }
            self.data_start = Some(abs + len);
            pos = abs + len;
        }
        self.rescan_from = pos;
        self.compact();
        out
    }

    /// Flush the final NAL (stream ended without a trailing start code).
    pub fn finish(&mut self) -> Vec<Vec<u8>> {
        let mut out = Vec::new();
        if let Some(start) = self.data_start.take() {
            if start < self.buf.len() {
                let nal = trim_trailing_zeros(&self.buf[start..]);
                if !nal.is_empty() {
                    self.nal_count += 1;
                    out.push(nal.to_vec());
                }
            }
        }
        self.buf.clear();
        self.rescan_from = 0;
        out
    }

    /// Number of complete NAL units emitted so far.
    pub fn nal_count(&self) -> u64 {
        self.nal_count
    }

    /// Bytes retained for the next call (a partial NAL).
    pub fn pending_bytes(&self) -> usize {
        self.data_start
            .map(|start| self.buf.len() - start)
            .unwrap_or(0)
    }

    pub fn reset(&mut self) {
        self.buf.clear();
        self.rescan_from = 0;
        self.data_start = None;
        self.nal_count = 0;
    }

    fn compact(&mut self) {
        if let Some(start) = self.data_start {
            if start >= COMPACT_THRESHOLD {
                self.buf.drain(..start);
                self.data_start = Some(0);
                self.rescan_from -= start;
            }
        } else if self.buf.len() > COMPACT_THRESHOLD {
            // Leading garbage without any start code: keep room for a partial
            // 4-byte start code and drop the rest.
            let keep = self.buf.len() - 3;
            self.buf.drain(..keep);
            self.rescan_from = self.rescan_from.saturating_sub(keep);
        }
    }
}

/// One coded picture assembled from its NAL units.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AccessUnit {
    /// NAL units joined with 4-byte start codes, ready to hand to a decoder or
    /// to the transport.
    pub data: Vec<u8>,
    /// True when the unit contains an IDR slice (type 5) and is self-contained.
    pub keyframe: bool,
    /// NAL types in order, for diagnostics.
    pub nal_types: Vec<u8>,
}

impl AccessUnit {
    pub fn len(&self) -> usize {
        self.data.len()
    }

    pub fn is_empty(&self) -> bool {
        self.data.is_empty()
    }
}

#[derive(Debug, Default)]
struct AccessUnitBuilder {
    data: Vec<u8>,
    keyframe: bool,
    has_vcl: bool,
    nal_types: Vec<u8>,
}

impl AccessUnitBuilder {
    fn push(&mut self, nal: &[u8]) {
        self.data.extend_from_slice(&START_CODE);
        self.data.extend_from_slice(nal);
        let unit_type = nal_type(nal);
        self.nal_types.push(unit_type);
        if unit_type == nal_type::IDR_SLICE {
            self.keyframe = true;
        }
        if is_vcl(unit_type) {
            self.has_vcl = true;
        }
    }

    fn finish(&mut self) -> Option<AccessUnit> {
        if !self.has_vcl {
            // Parameter sets and SEI without a picture are not decodable on
            // their own and are dropped instead of being emitted as an empty
            // access unit.
            self.data.clear();
            self.nal_types.clear();
            self.keyframe = false;
            return None;
        }
        let unit = AccessUnit {
            data: std::mem::take(&mut self.data),
            keyframe: self.keyframe,
            nal_types: std::mem::take(&mut self.nal_types),
        };
        self.keyframe = false;
        self.has_vcl = false;
        Some(unit)
    }
}

/// Groups NAL units into access units.
#[derive(Debug, Default)]
pub struct AccessUnitAssembler {
    current: Option<AccessUnitBuilder>,
    completed: u64,
}

impl AccessUnitAssembler {
    pub fn new() -> Self {
        Self::default()
    }

    /// Push one complete NAL. Returns an access unit when the new NAL begins a
    /// following picture.
    pub fn push(&mut self, nal: &[u8]) -> Option<AccessUnit> {
        let unit_type = nal_type(nal);
        let starts_new = match self.current.as_ref() {
            None => false,
            Some(builder) => builder.has_vcl && nal_starts_new_access_unit(unit_type, nal),
        };
        if starts_new {
            let finished = self.current.as_mut().and_then(|builder| builder.finish());
            let mut builder = AccessUnitBuilder::default();
            builder.push(nal);
            self.current = Some(builder);
            if finished.is_some() {
                self.completed += 1;
            }
            return finished;
        }
        self.current
            .get_or_insert_with(AccessUnitBuilder::default)
            .push(nal);
        None
    }

    /// Flush the picture in progress (end of stream).
    pub fn finish(&mut self) -> Option<AccessUnit> {
        let finished = self.current.as_mut().and_then(|builder| builder.finish());
        self.current = None;
        if finished.is_some() {
            self.completed += 1;
        }
        finished
    }

    pub fn completed(&self) -> u64 {
        self.completed
    }

    pub fn reset(&mut self) {
        self.current = None;
        self.completed = 0;
    }
}

fn nal_starts_new_access_unit(unit_type: u8, nal: &[u8]) -> bool {
    if is_vcl(unit_type) {
        // A picture starts at the first slice group; further slices of a
        // multi-slice picture carry first_mb_in_slice > 0.
        return first_mb_in_slice(nal)
            .map(|first| first == 0)
            .unwrap_or(true);
    }
    matches!(unit_type, 6 | 7 | 8 | 9 | 13..=18)
}

/// NAL types present in a complete Annex-B buffer, start codes included.
///
/// Unlike the incremental scanner, this carries no state between calls, so it
/// sees the last NAL of a chunk too. Access-unit decisions ("does this chunk
/// carry an IDR?") must not depend on the next chunk having arrived yet.
pub fn nal_types_in(data: &[u8]) -> Vec<u8> {
    let mut types = Vec::new();
    let mut index = 0;
    while index + 3 < data.len() {
        if data[index] == 0 && data[index + 1] == 0 {
            let (nal_index, advanced) = if data[index + 2] == 1 {
                (index + 3, 3)
            } else if data[index + 2] == 0 && data[index + 3] == 1 {
                (index + 4, 4)
            } else {
                index += 1;
                continue;
            };
            if let Some(byte) = data.get(nal_index) {
                types.push(byte & 0x1f);
            }
            index += advanced;
            continue;
        }
        index += 1;
    }
    types
}

/// Whether a buffer contains a NAL unit of the requested type.
pub fn contains_nal_type(data: &[u8], wanted: u8) -> bool {
    nal_types_in(data).contains(&wanted)
}

/// Serialise NAL units as an Annex-B buffer with 4-byte start codes.
pub fn serialize_nals(nals: &[Vec<u8>]) -> Vec<u8> {
    let mut data = Vec::with_capacity(nals.iter().map(|nal| nal.len() + 4).sum());
    for nal in nals {
        data.extend_from_slice(&START_CODE);
        data.extend_from_slice(nal);
    }
    data
}

/// The most recent SPS/PPS pair seen on a stream.
///
/// H.264 decoders cannot start without the parameter sets, and they are only
/// guaranteed to be present on the keyframe that begins the stream. ffmpeg
/// repeats them in front of every IDR only when the encoder is asked to
/// (`repeat-headers` for x264); hardware encoders may emit them once. Caching
/// the pair here serves both ends of the pipe:
///
/// * the encoder prepends it to every IDR, so a receiver that joins at any
///   keyframe is self-contained;
/// * the decoder frames a keyframe whose SPS/PPS were lost in transit, and can
///   tell "no parameter sets yet" apart from "no picture yet".
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ParameterSets {
    sps: Option<Vec<u8>>,
    pps: Option<Vec<u8>>,
}

impl ParameterSets {
    pub fn new() -> Self {
        Self::default()
    }

    /// Record a NAL if it is an SPS or a PPS.
    pub fn observe(&mut self, nal: &[u8]) {
        match nal_type(nal) {
            nal_type::SPS => self.sps = Some(nal.to_vec()),
            nal_type::PPS => self.pps = Some(nal.to_vec()),
            _ => {}
        }
    }

    pub fn is_complete(&self) -> bool {
        self.sps.is_some() && self.pps.is_some()
    }

    pub fn sps(&self) -> Option<&[u8]> {
        self.sps.as_deref()
    }

    pub fn pps(&self) -> Option<&[u8]> {
        self.pps.as_deref()
    }

    pub fn clear(&mut self) {
        self.sps = None;
        self.pps = None;
    }

    /// Annex-B bytes for a keyframe: SPS then PPS, skipping the one already
    /// present in the unit.
    pub fn prefix_for(&self, has_sps: bool, has_pps: bool) -> Option<Vec<u8>> {
        let mut out = Vec::new();
        if !has_sps {
            let sps = self.sps.as_ref()?;
            out.extend_from_slice(&START_CODE);
            out.extend_from_slice(sps);
        }
        if !has_pps {
            let pps = self.pps.as_ref()?;
            out.extend_from_slice(&START_CODE);
            out.extend_from_slice(pps);
        }
        if out.is_empty() {
            None
        } else {
            Some(out)
        }
    }

    /// Add the cached parameter sets in front of an access unit that lacks them.
    ///
    /// Returns true when the unit was rewritten. The caller decides whether the
    /// unit is a keyframe; this only touches the bytes and the NAL type list.
    pub fn ensure_present(&self, unit: &mut AccessUnit) -> bool {
        let has_sps = unit.nal_types.contains(&nal_type::SPS);
        let has_pps = unit.nal_types.contains(&nal_type::PPS);
        if has_sps && has_pps {
            return false;
        }
        let Some(prefix) = self.prefix_for(has_sps, has_pps) else {
            return false;
        };
        let mut data = prefix;
        data.extend_from_slice(&unit.data);
        unit.data = data;
        let mut types = Vec::with_capacity(unit.nal_types.len() + 2);
        if !has_sps {
            types.push(nal_type::SPS);
        }
        if !has_pps {
            types.push(nal_type::PPS);
        }
        types.extend(unit.nal_types.iter().copied());
        unit.nal_types = types;
        true
    }
}

/// Split a complete Annex-B buffer into NAL units (testing / tooling helper).
pub fn split_annexb(data: &[u8]) -> Vec<Vec<u8>> {
    let mut scanner = AnnexBScanner::new();
    let mut out = scanner.push(data);
    out.extend(scanner.finish());
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn stream() -> Vec<u8> {
        let mut data = Vec::new();
        // SPS, PPS, SEI, IDR slice (first_mb=0), non-IDR slice, slice #2 of the
        // same picture (first_mb=1).
        data.extend_from_slice(&[0, 0, 0, 1, 0x67, 0x64, 0x00, 0x1f]);
        data.extend_from_slice(&[0, 0, 1, 0x68, 0xeb, 0xe3]);
        data.extend_from_slice(&[0, 0, 0, 1, 0x06, 0x05, 0x01, 0x02]);
        data.extend_from_slice(&[0, 0, 0, 1, 0x65, 0x80, 0xaa, 0xbb]);
        data.extend_from_slice(&[0, 0, 1, 0x41, 0x80, 0xcc]);
        data.extend_from_slice(&[0, 0, 0, 1, 0x41, 0x40, 0xdd]);
        data
    }

    #[test]
    fn splits_three_and_four_byte_start_codes() {
        let nals = split_annexb(&stream());
        assert_eq!(nals.len(), 6);
        assert_eq!(nal_type(&nals[0]), nal_type::SPS);
        assert_eq!(nal_type(&nals[1]), nal_type::PPS);
        assert_eq!(nal_type(&nals[2]), nal_type::SEI);
        assert_eq!(nal_type(&nals[3]), nal_type::IDR_SLICE);
        assert_eq!(nals[3], vec![0x65, 0x80, 0xaa, 0xbb]);
        assert_eq!(nals[5], vec![0x41, 0x40, 0xdd]);
    }

    #[test]
    fn survives_every_chunk_boundary() {
        let full = stream();
        let reference = split_annexb(&full);
        for split in 0..=full.len() {
            let mut scanner = AnnexBScanner::new();
            let mut nals = scanner.push(&full[..split]);
            nals.extend(scanner.push(&full[split..]));
            nals.extend(scanner.finish());
            assert_eq!(nals, reference, "split at {split} changed the NAL sequence");
        }
    }

    #[test]
    fn survives_byte_by_byte_feeding() {
        let full = stream();
        let reference = split_annexb(&full);
        let mut scanner = AnnexBScanner::new();
        let mut nals = Vec::new();
        for byte in &full {
            nals.extend(scanner.push(std::slice::from_ref(byte)));
        }
        nals.extend(scanner.finish());
        assert_eq!(nals, reference);
    }

    #[test]
    fn trailing_zeros_of_four_byte_prefix_are_trimmed() {
        // 00 00 00 00 01: the extra zero belongs to the start code, not the NAL.
        let data = [0u8, 0, 0, 0, 1, 0x67, 0x11, 0, 0, 0, 1, 0x68, 0x22];
        let nals = split_annexb(&data);
        assert_eq!(nals, vec![vec![0x67, 0x11], vec![0x68, 0x22]]);
    }

    #[test]
    fn sei_nals_are_preserved_and_bounded() {
        let mut data = vec![0, 0, 0, 1, nal_type::SEI];
        data.extend_from_slice(&[0xff; 200]);
        data.extend_from_slice(&[0, 0, 1, nal_type::IDR_SLICE, 0x80]);
        let nals = split_annexb(&data);
        assert_eq!(nals.len(), 2);
        assert_eq!(nals[0].len(), 201);
        assert_eq!(nal_type(&nals[0]), nal_type::SEI);
    }

    #[test]
    fn finish_emits_the_last_nal_without_trailing_start_code() {
        let mut scanner = AnnexBScanner::new();
        assert!(scanner.push(&[0, 0, 0, 1, 0x67, 0xaa]).is_empty());
        let tail = scanner.finish();
        assert_eq!(tail, vec![vec![0x67, 0xaa]]);
        assert_eq!(scanner.nal_count(), 1);
        assert_eq!(scanner.pending_bytes(), 0);
    }

    #[test]
    fn leading_garbage_is_ignored() {
        let mut scanner = AnnexBScanner::new();
        let mut data = vec![0xde, 0xad, 0xbe, 0xef];
        data.extend_from_slice(&[0, 0, 0, 1, 0x67, 0x01]);
        data.extend_from_slice(&[0, 0, 1, 0x68, 0x02]);
        let mut nals = scanner.push(&data);
        nals.extend(scanner.finish());
        assert_eq!(nals, vec![vec![0x67, 0x01], vec![0x68, 0x02]]);
    }

    #[test]
    fn scanner_compacts_large_streams() {
        let mut scanner = AnnexBScanner::new();
        let mut data = Vec::new();
        for _ in 0..400 {
            data.extend_from_slice(&[0, 0, 0, 1, 0x41]);
            data.extend_from_slice(&[0x55; 400]); // 160 kB total
        }
        data.extend_from_slice(&[0, 0, 0, 1, 0x41, 0x80]);
        let mut nals = scanner.push(&data);
        nals.extend(scanner.finish());
        assert_eq!(nals.len(), 401);
        assert_eq!(scanner.nal_count(), 401);
        // The window must not grow with the stream length.
        assert!(
            scanner.buf.len() < COMPACT_THRESHOLD + 4096,
            "buffer grew to {}",
            scanner.buf.len()
        );
    }

    fn keyframe_unit() -> AccessUnit {
        let mut assembler = AccessUnitAssembler::new();
        assembler.push(&[0x65, 0x80, 0x01]);
        assembler
            .push(&[0x41, 0x80])
            .expect("the next picture completes the IDR")
    }

    #[test]
    fn parameter_sets_are_prepended_to_a_keyframe_that_lacks_them() {
        let mut sets = ParameterSets::new();
        sets.observe(&[0x67, 0x64, 0x00, 0x1f]);
        sets.observe(&[0x68, 0xeb, 0xe3]);
        assert!(sets.is_complete());

        let mut unit = keyframe_unit();
        assert!(sets.ensure_present(&mut unit));
        assert_eq!(unit.nal_types, vec![7, 8, 5]);
        assert_eq!(
            unit.data,
            vec![
                0, 0, 0, 1, 0x67, 0x64, 0x00, 0x1f, // SPS
                0, 0, 0, 1, 0x68, 0xeb, 0xe3, // PPS
                0, 0, 0, 1, 0x65, 0x80, 0x01, // IDR
            ]
        );
        // A second call is a no-op.
        assert!(!sets.ensure_present(&mut unit));
        assert_eq!(unit.nal_types, vec![7, 8, 5]);
    }

    #[test]
    fn only_the_missing_parameter_set_is_inserted() {
        let mut sets = ParameterSets::new();
        sets.observe(&[0x67, 0x11]);
        sets.observe(&[0x68, 0x22]);
        let mut unit = keyframe_unit();
        // Pretend the SPS survived and only the PPS was lost.
        unit.data = vec![0, 0, 0, 1, 0x67, 0x11, 0, 0, 0, 1, 0x65, 0x80];
        unit.nal_types = vec![7, 5];
        assert!(sets.ensure_present(&mut unit));
        // Only the PPS was missing, so only the PPS is inserted.
        assert_eq!(unit.nal_types, vec![8, 7, 5]);
        assert_eq!(&unit.data[..9], &[0, 0, 0, 1, 0x68, 0x22, 0, 0, 0]);
    }

    #[test]
    fn an_incomplete_cache_never_rewrites_a_unit() {
        let mut sets = ParameterSets::new();
        sets.observe(&[0x67, 0x11]); // SPS only
        let mut unit = keyframe_unit();
        let before = unit.clone();
        assert!(!sets.ensure_present(&mut unit));
        assert_eq!(unit, before);
        assert!(!ParameterSets::default().is_complete());
    }

    #[test]
    fn parameter_sets_round_trip_through_annexb_serialisation() {
        let nals = vec![vec![0x67, 0x01], vec![0x68, 0x02]];
        let serialised = serialize_nals(&nals);
        assert_eq!(split_annexb(&serialised), nals);
    }

    #[test]
    fn assembler_groups_multi_slice_pictures() {
        let mut assembler = AccessUnitAssembler::new();
        // Parameter sets and SEI attach to the first picture.
        assert!(assembler.push(&[0x67, 0x64]).is_none());
        assert!(assembler.push(&[0x68, 0xeb]).is_none());
        assert!(assembler.push(&[0x06, 0x05]).is_none());
        assert!(assembler.push(&[0x65, 0x80, 0x01]).is_none()); // IDR, first_mb=0
        assert!(assembler.push(&[0x65, 0x40, 0x02]).is_none()); // second slice, first_mb=1
        let au = assembler
            .push(&[0x41, 0x80, 0x03])
            .expect("next picture starts");
        assert_eq!(au.nal_types, vec![7, 8, 6, 5, 5]);
        assert!(au.keyframe);
        assert_eq!(au.data.len(), 4 * 5 + 2 + 2 + 2 + 3 + 3);
        assert!(au.data.starts_with(&START_CODE));
        let tail = assembler.finish().expect("last picture");
        assert_eq!(tail.nal_types, vec![1]);
        assert!(!tail.keyframe);
        assert_eq!(assembler.completed(), 2);
    }

    #[test]
    fn assembler_starts_new_picture_on_parameter_sets() {
        let mut assembler = AccessUnitAssembler::new();
        assembler.push(&[0x41, 0x80]);
        let done = assembler
            .push(&[0x67, 0x64])
            .expect("SPS after slice starts a picture");
        assert_eq!(done.nal_types, vec![1]);
        // The SPS now belongs to the next (incomplete) picture.
        assert!(assembler.finish().is_none());
    }

    #[test]
    fn assembler_treats_aud_as_boundary() {
        let mut assembler = AccessUnitAssembler::new();
        assembler.push(&[0x41, 0x80]);
        let done = assembler.push(&[0x09, 0x10]).expect("AUD starts a picture");
        assert_eq!(done.nal_types, vec![1]);
    }

    #[test]
    fn unparsable_slice_is_isolated() {
        // A truncated slice header cannot be parsed; the assembler must not
        // merge it into the previous picture.
        let mut assembler = AccessUnitAssembler::new();
        assembler.push(&[0x41, 0x80]);
        let done = assembler
            .push(&[0x41])
            .expect("unparsable slice starts a picture");
        assert_eq!(done.nal_types, vec![1]);
    }
}
