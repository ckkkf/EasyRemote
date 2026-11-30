//! Minimal H.264 bitstream parsing.
//!
//! The pipeline needs two facts that ffmpeg does not tell us before the first
//! frame leaves the decoder:
//!
//! * the picture size, which is only carried in the sequence parameter set, and
//!   is required to size the raw output pipe;
//! * whether a slice starts a new picture (`first_mb_in_slice == 0`), which is
//!   required to group NAL units into access units.
//!
//! Only those fields are parsed. Everything else in the SPS is skipped with the
//! correct Exp-Golomb grammar so that the cropping offsets are found exactly
//! where the specification puts them.

use er_core::error::{EasyRemoteError, ErrorCode, Result};

/// Fields of a sequence parameter set that the pipeline needs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpsInfo {
    pub profile_idc: u8,
    pub level_idc: u8,
    pub chroma_format_idc: u8,
    pub frame_mbs_only: bool,
    /// Cropped picture width in pixels.
    pub width: u32,
    /// Cropped picture height in pixels.
    pub height: u32,
}

/// A bit reader with the Exp-Golomb primitives used by H.264.
#[derive(Debug)]
pub struct BitReader<'a> {
    data: &'a [u8],
    bit: usize,
}

impl<'a> BitReader<'a> {
    pub fn new(data: &'a [u8]) -> Self {
        Self { data, bit: 0 }
    }

    pub fn remaining_bits(&self) -> usize {
        self.data.len() * 8 - self.bit
    }

    fn read_bit(&mut self) -> Result<u32> {
        if self.bit >= self.data.len() * 8 {
            return Err(bitstream_error("bitstream exhausted"));
        }
        let byte = self.data[self.bit / 8];
        let shift = 7 - (self.bit % 8);
        self.bit += 1;
        Ok(((byte >> shift) & 1) as u32)
    }

    /// Unsigned integer of `count` bits (`count <= 32`).
    pub fn u(&mut self, count: u32) -> Result<u32> {
        if count > 32 {
            return Err(bitstream_error("field wider than 32 bits"));
        }
        let mut value = 0u32;
        for _ in 0..count {
            value = (value << 1) | self.read_bit()?;
        }
        Ok(value)
    }

    /// Unsigned Exp-Golomb code.
    pub fn ue(&mut self) -> Result<u32> {
        let mut leading_zeros = 0u32;
        while self.read_bit()? == 0 {
            leading_zeros += 1;
            if leading_zeros > 31 {
                return Err(bitstream_error("Exp-Golomb code too long"));
            }
        }
        if leading_zeros == 0 {
            return Ok(0);
        }
        let suffix = self.u(leading_zeros)?;
        Ok((1u32 << leading_zeros) - 1 + suffix)
    }

    /// Signed Exp-Golomb code.
    pub fn se(&mut self) -> Result<i32> {
        let value = self.ue()?;
        let magnitude = value.div_ceil(2) as i32;
        Ok(if value % 2 == 0 {
            -magnitude
        } else {
            magnitude
        })
    }
}

fn bitstream_error(message: &str) -> EasyRemoteError {
    EasyRemoteError::new(ErrorCode::MediaDecoderFailed, message.to_string())
}

/// Remove emulation prevention bytes (`00 00 03`) from an encapsulated byte
/// sequence payload.
pub fn unescape_rbsp(ebsp: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(ebsp.len());
    let mut zeros = 0usize;
    for &byte in ebsp {
        if zeros >= 2 && byte == 0x03 {
            zeros = 0;
            continue;
        }
        if byte == 0 {
            zeros += 1;
        } else {
            zeros = 0;
        }
        out.push(byte);
    }
    out
}

fn skip_scaling_list(reader: &mut BitReader<'_>, size: usize) -> Result<()> {
    let mut last_scale: i32 = 8;
    let mut next_scale: i32 = 8;
    for _ in 0..size {
        if next_scale != 0 {
            let delta = reader.se()?;
            next_scale = (last_scale + delta + 256) % 256;
        }
        if next_scale != 0 {
            last_scale = next_scale;
        }
    }
    Ok(())
}

/// Parse a sequence parameter set NAL unit (header byte included).
///
/// The fields after the cropping window (VUI, HRD) are not needed by the
/// pipeline and are ignored.
pub fn parse_sps(nal: &[u8]) -> Result<SpsInfo> {
    if nal.len() < 4 {
        return Err(bitstream_error("SPS NAL too short"));
    }
    let payload = unescape_rbsp(&nal[1..]);
    let mut reader = BitReader::new(&payload);
    let profile_idc = reader.u(8)? as u8;
    let _constraint_flags = reader.u(8)?;
    let level_idc = reader.u(8)? as u8;
    let _sps_id = reader.ue()?;

    let mut chroma_format_idc = 1u8;
    let has_chroma_info = matches!(
        profile_idc,
        100 | 110 | 122 | 244 | 44 | 83 | 86 | 118 | 128 | 138 | 139 | 134 | 135
    );
    if has_chroma_info {
        chroma_format_idc = reader.ue()? as u8;
        if chroma_format_idc == 3 {
            let _separate_colour_plane = reader.u(1)?;
        }
        let _bit_depth_luma_minus8 = reader.ue()?;
        let _bit_depth_chroma_minus8 = reader.ue()?;
        let _qpprime_y_zero_transform_bypass = reader.u(1)?;
        let seq_scaling_matrix_present = reader.u(1)?;
        if seq_scaling_matrix_present == 1 {
            let lists = if chroma_format_idc != 3 { 8 } else { 12 };
            for index in 0..lists {
                let present = reader.u(1)?;
                if present == 1 {
                    let size = if index < 6 { 16 } else { 64 };
                    skip_scaling_list(&mut reader, size)?;
                }
            }
        }
    }

    let _log2_max_frame_num_minus4 = reader.ue()?;
    let pic_order_cnt_type = reader.ue()?;
    match pic_order_cnt_type {
        0 => {
            let _log2_max_pic_order_cnt_lsb_minus4 = reader.ue()?;
        }
        1 => {
            let _delta_pic_order_always_zero_flag = reader.u(1)?;
            let _offset_for_non_ref_pic = reader.se()?;
            let _offset_for_top_to_bottom_field = reader.se()?;
            let cycle = reader.ue()?;
            if cycle > 255 {
                return Err(bitstream_error("implausible pic_order_cnt cycle length"));
            }
            for _ in 0..cycle {
                let _offset_for_ref_frame = reader.se()?;
            }
        }
        _ => {}
    }
    let _max_num_ref_frames = reader.ue()?;
    let _gaps_in_frame_num_allowed = reader.u(1)?;
    let pic_width_in_mbs_minus1 = reader.ue()?;
    let pic_height_in_map_units_minus1 = reader.ue()?;
    let frame_mbs_only = reader.u(1)? == 1;
    if !frame_mbs_only {
        let _mb_adaptive_frame_field_flag = reader.u(1)?;
    }
    let _direct_8x8_inference_flag = reader.u(1)?;
    let frame_cropping = reader.u(1)? == 1;
    let mut crop = [0u32; 4];
    if frame_cropping {
        for slot in crop.iter_mut() {
            *slot = reader.ue()?;
        }
    }

    let width_mbs = pic_width_in_mbs_minus1
        .checked_add(1)
        .ok_or_else(|| bitstream_error("width overflow"))?;
    let height_map_units = pic_height_in_map_units_minus1
        .checked_add(1)
        .ok_or_else(|| bitstream_error("height overflow"))?;
    let mut width = width_mbs
        .checked_mul(16)
        .ok_or_else(|| bitstream_error("width overflow"))?;
    let mut height = (2 - frame_mbs_only as u32)
        .checked_mul(height_map_units)
        .and_then(|v| v.checked_mul(16))
        .ok_or_else(|| bitstream_error("height overflow"))?;

    if frame_cropping {
        let (sub_width_c, sub_height_c) = match chroma_format_idc {
            1 => (2, 2),
            2 => (2, 1),
            3 => (1, 1),
            // Monochrome: the crop unit follows 4:4:4 semantics in ChromaArrayType 0.
            _ => (1, 1),
        };
        let crop_x = crop[0].saturating_add(crop[1]).saturating_mul(sub_width_c);
        let crop_y = crop[2]
            .saturating_add(crop[3])
            .saturating_mul(sub_height_c)
            .saturating_mul(2 - frame_mbs_only as u32);
        width = width.saturating_sub(crop_x);
        height = height.saturating_sub(crop_y);
    }
    if width == 0 || height == 0 {
        return Err(bitstream_error("SPS declares an empty picture"));
    }
    Ok(SpsInfo {
        profile_idc,
        level_idc,
        chroma_format_idc,
        frame_mbs_only,
        width,
        height,
    })
}

/// `first_mb_in_slice` of a slice NAL unit (header byte included).
pub fn first_mb_in_slice(nal: &[u8]) -> Result<u32> {
    if nal.len() < 2 {
        return Err(bitstream_error("slice NAL too short"));
    }
    let payload = unescape_rbsp(&nal[1..]);
    let mut reader = BitReader::new(&payload);
    reader.ue()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn hex(input: &str) -> Vec<u8> {
        let cleaned: String = input.chars().filter(|c| !c.is_whitespace()).collect();
        (0..cleaned.len() / 2)
            .map(|i| u8::from_str_radix(&cleaned[i * 2..i * 2 + 2], 16).unwrap())
            .collect()
    }

    #[test]
    fn exp_golomb_roundtrip() {
        // 0 -> '1', 1 -> '010', 2 -> '011', 3 -> '00100'
        let data = [0b1010_0110, 0b0100_0000];
        let mut reader = BitReader::new(&data);
        assert_eq!(reader.ue().unwrap(), 0);
        assert_eq!(reader.ue().unwrap(), 1);
        assert_eq!(reader.ue().unwrap(), 2);
        assert_eq!(reader.ue().unwrap(), 3);
        assert!(reader.ue().is_err());
    }

    #[test]
    fn signed_exp_golomb_maps_zero_one_two() {
        // se: 0->1, 1->010, -1->011, 2->00100
        let data = [0b1010_0110, 0b0100_0000];
        let mut reader = BitReader::new(&data);
        assert_eq!(reader.se().unwrap(), 0);
        assert_eq!(reader.se().unwrap(), 1);
        assert_eq!(reader.se().unwrap(), -1);
        assert_eq!(reader.se().unwrap(), 2);
    }

    #[test]
    fn emulation_prevention_bytes_are_removed() {
        let escaped = [0x00, 0x00, 0x03, 0x01, 0x00, 0x00, 0x03, 0x02];
        assert_eq!(
            unescape_rbsp(&escaped),
            vec![0x00, 0x00, 0x01, 0x00, 0x00, 0x02]
        );
        // A literal 00 00 03 sequence spanning the parser boundary.
        assert_eq!(unescape_rbsp(&[0x00, 0x00, 0x03]), vec![0x00, 0x00]);
    }

    #[test]
    fn parses_high_profile_420_sps_with_cropping() {
        // Captured from: ffmpeg -f lavfi -i testsrc=size=1000x562 -pix_fmt yuv420p
        //   -c:v libx264 -f h264
        let sps =
            hex("67 64 00 1f ac d9 40 fc 12 79 62 30 11 00 00 03 00 01 00 00 03 00 3c 0f 18 31 96");
        let info = parse_sps(&sps).unwrap();
        assert_eq!(info.profile_idc, 100);
        assert_eq!(info.level_idc, 31);
        assert_eq!(info.chroma_format_idc, 1);
        assert!(info.frame_mbs_only);
        // 1000x562 is padded to 1008x576 macroblocks and cropped back.
        assert_eq!((info.width, info.height), (1000, 562));
    }

    #[test]
    fn parses_high_profile_420_sps_without_cropping() {
        let sps = hex("67 64 00 0d ac d9 41 41 fb 01 10 00 00 03 00 10 00 00 03 03 c0 f1 42 99 60");
        let info = parse_sps(&sps).unwrap();
        assert_eq!((info.width, info.height), (320, 240));
        assert_eq!(info.profile_idc, 100);
    }

    #[test]
    fn parses_444_sps_with_different_crop_units() {
        // libx264 default (4:4:4) encode of the same 1000x562 source: the crop
        // unit is one pixel per side instead of two.
        let sps = hex(
            "67 f4 00 1f 91 9b 28 1f 82 4f 13 1f 80 88 00 00 03 00 08 00 00 03 01 e0 78 c1 8c b0",
        );
        let info = parse_sps(&sps).unwrap();
        assert_eq!(info.chroma_format_idc, 3);
        assert_eq!((info.width, info.height), (1000, 562));
    }

    #[test]
    fn truncated_sps_is_rejected() {
        let err = parse_sps(&[0x67, 0x64]).unwrap_err();
        assert_eq!(err.code, ErrorCode::MediaDecoderFailed);
        let err = parse_sps(&[0x67, 0x64, 0x00, 0x1f, 0xac]).unwrap_err();
        assert_eq!(err.code, ErrorCode::MediaDecoderFailed);
    }

    #[test]
    fn empty_sps_is_rejected() {
        let err = parse_sps(&[]).unwrap_err();
        assert_eq!(err.code, ErrorCode::MediaDecoderFailed);
    }

    #[test]
    fn first_mb_in_slice_reads_the_leading_ue() {
        // 0x80 -> '1' -> 0; 0x40 -> '010' -> 1; 0x60 -> '011' -> 2
        assert_eq!(first_mb_in_slice(&[0x41, 0x80]).unwrap(), 0);
        assert_eq!(first_mb_in_slice(&[0x41, 0x40]).unwrap(), 1);
        assert_eq!(first_mb_in_slice(&[0x41, 0x60]).unwrap(), 2);
        assert!(first_mb_in_slice(&[0x41]).is_err());
    }

    #[test]
    fn first_mb_un_escapes_the_slice_header() {
        // 00 00 03 01 must be read as 00 00 01. With three bytes of payload
        // before the emulation-prevention byte there are 23 leading zero bits,
        // so the value is 2^24 - 2 rather than a parse failure.
        let nal = [0x41, 0x00, 0x00, 0x03, 0x01, 0xff, 0xff, 0xff, 0xff, 0xff];
        assert_eq!(first_mb_in_slice(&nal).unwrap(), 0x00ff_fffe);
        // Without enough suffix bits the same header is rejected.
        assert!(first_mb_in_slice(&[0x41, 0x00, 0x00, 0x03, 0x01, 0xff]).is_err());
    }
}
