//! H.264 码流处理（P7-T2 的前半段，纯 Rust、可单测）。
//!
//! 解码器（VideoToolbox 等）不接受 Annex B（`00 00 01` 起始码），要 AVCC
//! （4 字节大端长度前缀）；而且创建解码会话前必须先拿到 SPS/PPS 才能建格式描述。
//! 这里把这两件事做完，FFI 那层就只剩「喂数据、取帧」。
//!
//! 边界：只处理 **NAL 单元层面**，不解析 slice 数据，不做熵解码。

/// 一个 NAL 单元（不含起始码）。
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NalUnit<'a> {
    pub data: &'a [u8],
}

impl<'a> NalUnit<'a> {
    /// NAL 类型（低 5 位）。
    pub fn nal_type(&self) -> u8 {
        self.data.first().map(|byte| byte & 0x1f).unwrap_or(0)
    }

    pub fn is_sps(&self) -> bool {
        self.nal_type() == 7
    }

    pub fn is_pps(&self) -> bool {
        self.nal_type() == 8
    }

    pub fn is_idr(&self) -> bool {
        self.nal_type() == 5
    }
}

/// 把 Annex B 字节流切成 NAL 单元（去掉起始码与末尾填充）。
pub fn split_annex_b(stream: &[u8]) -> Vec<NalUnit<'_>> {
    let mut out = Vec::new();
    let mut starts: Vec<(usize, usize)> = Vec::new(); // (起始码位置, 长度)
    let mut index = 0;
    while index + 3 <= stream.len() {
        if stream[index] == 0 && stream[index + 1] == 0 {
            if stream[index + 2] == 1 {
                starts.push((index, 3));
                index += 3;
                continue;
            }
            if index + 4 <= stream.len() && stream[index + 2] == 0 && stream[index + 3] == 1 {
                starts.push((index, 4));
                index += 4;
                continue;
            }
        }
        index += 1;
    }
    for (position, (code_at, code_len)) in starts.iter().enumerate() {
        let start = code_at + code_len;
        let end = starts
            .get(position + 1)
            .map(|(next_at, _)| *next_at)
            .unwrap_or(stream.len());
        // 去掉尾部零字节（Annex B 允许 trailing_zero_8bits）。
        let mut stop = end;
        while stop > start && stream[stop - 1] == 0 {
            stop -= 1;
        }
        if stop > start {
            out.push(NalUnit {
                data: &stream[start..stop],
            });
        }
    }
    out
}

/// 把 NAL 单元转成 AVCC（4 字节长度前缀）。
pub fn to_avcc(units: &[NalUnit<'_>]) -> Vec<u8> {
    let mut out = Vec::with_capacity(units.iter().map(|u| u.data.len() + 4).sum());
    for unit in units {
        out.extend_from_slice(&(unit.data.len() as u32).to_be_bytes());
        out.extend_from_slice(unit.data);
    }
    out
}

/// SPS 里解码需要的字段。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SpsInfo {
    pub profile_idc: u8,
    pub level_idc: u8,
    pub width: u32,
    pub height: u32,
    /// 4:2:0 = 1，4:2:2 = 2，4:4:4 = 3。
    pub chroma_format_idc: u8,
    pub bit_depth_luma: u8,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum H264Error {
    #[error("the bitstream ended before the field could be read")]
    Truncated,
    #[error("the SPS is malformed: {0}")]
    BadSps(&'static str),
}

struct BitReader<'a> {
    data: &'a [u8],
    bit: usize,
}

impl<'a> BitReader<'a> {
    fn new(data: &'a [u8]) -> Self {
        Self { data, bit: 0 }
    }

    fn read_bit(&mut self) -> Result<u32, H264Error> {
        let byte = *self.data.get(self.bit / 8).ok_or(H264Error::Truncated)?;
        let shift = 7 - (self.bit % 8);
        self.bit += 1;
        Ok(u32::from((byte >> shift) & 1))
    }

    fn read_bits(&mut self, count: u32) -> Result<u32, H264Error> {
        let mut value = 0;
        for _ in 0..count {
            value = (value << 1) | self.read_bit()?;
        }
        Ok(value)
    }

    /// 无符号指数哥伦布。
    fn read_ue(&mut self) -> Result<u32, H264Error> {
        let mut zeros = 0;
        while self.read_bit()? == 0 {
            zeros += 1;
            if zeros > 31 {
                return Err(H264Error::BadSps("ue(v) is too long"));
            }
        }
        let rest = if zeros == 0 {
            0
        } else {
            self.read_bits(zeros)?
        };
        Ok((1u32 << zeros) - 1 + rest)
    }

    /// 有符号指数哥伦布。
    fn read_se(&mut self) -> Result<i32, H264Error> {
        let value = self.read_ue()? as i64;
        let signed = if value % 2 == 0 {
            -(value / 2)
        } else {
            (value + 1) / 2
        };
        Ok(signed as i32)
    }
}

/// 去掉防竞争字节（0x000003 → 0x0000）。
fn strip_emulation_prevention(data: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(data.len());
    let mut zeros = 0;
    for &byte in data {
        if zeros >= 2 && byte == 3 {
            zeros = 0;
            continue;
        }
        out.push(byte);
        if byte == 0 {
            zeros += 1;
        } else {
            zeros = 0;
        }
    }
    out
}

impl SpsInfo {
    /// 解析一个 SPS NAL（含 1 字节 NAL 头）。
    /// 解析一个 SPS NAL（含 1 字节 NAL 头）。
    ///
    /// **比特顺序不能改**：H.264 的 SPS 是无分隔的比特流，少读/多读一位后面全错。
    /// 所以拆分只按「语义段落」切，每一段都严格按规范顺序读，切完再按原顺序调用。
    pub fn parse(nal: &[u8]) -> Result<Self, H264Error> {
        if nal.len() < 4 {
            return Err(H264Error::Truncated);
        }
        let rbsp = strip_emulation_prevention(&nal[1..]);
        let mut reader = BitReader::new(&rbsp);
        let profile_idc = reader.read_bits(8)? as u8;
        let _constraint_flags = reader.read_bits(8)?;
        let level_idc = reader.read_bits(8)? as u8;
        let _sps_id = reader.read_ue()?;

        let profile = parse_high_profile(&mut reader, profile_idc)?;
        let _log2_max_frame_num = reader.read_ue()?;
        let pic_order_cnt_type = reader.read_ue()?;
        skip_poc_fields(&mut reader, pic_order_cnt_type)?;
        let _max_num_ref_frames = reader.read_ue()?;
        let _gaps_allowed = reader.read_bit()?;

        let frame = parse_frame_size(&mut reader)?;
        let (width, height) =
            frame.dimensions(profile.chroma_format_idc, profile.separate_colour_plane);

        Ok(Self {
            profile_idc,
            level_idc,
            width,
            height,
            chroma_format_idc: profile.chroma_format_idc as u8,
            bit_depth_luma: profile.bit_depth_luma,
        })
    }
}

/// 高档次 profile 才有的字段（色度格式、位深、缩放矩阵）。
struct HighProfile {
    chroma_format_idc: u32,
    separate_colour_plane: bool,
    bit_depth_luma: u8,
}

/// 只有这些 profile 带 chroma_format_idc 等扩展字段（H.264 表 A-1 的高档次集合）。
const HIGH_PROFILES: [u8; 13] = [100, 110, 122, 244, 44, 83, 86, 118, 128, 138, 139, 134, 135];

fn parse_high_profile(
    reader: &mut BitReader<'_>,
    profile_idc: u8,
) -> Result<HighProfile, H264Error> {
    let mut profile = HighProfile {
        chroma_format_idc: 1,
        separate_colour_plane: false,
        bit_depth_luma: 8,
    };
    if !HIGH_PROFILES.contains(&profile_idc) {
        return Ok(profile);
    }
    profile.chroma_format_idc = reader.read_ue()?;
    if profile.chroma_format_idc == 3 {
        profile.separate_colour_plane = reader.read_bit()? == 1;
    }
    profile.bit_depth_luma = reader.read_ue()? as u8 + 8;
    let _bit_depth_chroma = reader.read_ue()?;
    let _qpprime = reader.read_bit()?;
    if reader.read_bit()? == 1 {
        skip_scaling_lists(reader, profile.chroma_format_idc)?;
    }
    Ok(profile)
}

/// 跳过缩放矩阵：只读不存（我们不重编码，矩阵用不上，但必须读掉否则后面错位）。
fn skip_scaling_lists(reader: &mut BitReader<'_>, chroma_format_idc: u32) -> Result<(), H264Error> {
    let lists = if chroma_format_idc != 3 { 8 } else { 12 };
    for index in 0..lists {
        if reader.read_bit()? == 1 {
            let size = if index < 6 { 16 } else { 64 };
            let mut last = 8i32;
            let mut next = 8i32;
            for _ in 0..size {
                if next != 0 {
                    next = (last + reader.read_se()? + 256) % 256;
                }
                last = if next == 0 { last } else { next };
            }
        }
    }
    Ok(())
}

/// pic_order_cnt_type 决定后面有多少个字段要读。
fn skip_poc_fields(reader: &mut BitReader<'_>, pic_order_cnt_type: u32) -> Result<(), H264Error> {
    match pic_order_cnt_type {
        0 => {
            let _ = reader.read_ue()?;
        }
        1 => {
            let _ = reader.read_bit()?;
            let _ = reader.read_se()?;
            let _ = reader.read_se()?;
            let cycle = reader.read_ue()?;
            for _ in 0..cycle {
                let _ = reader.read_se()?;
            }
        }
        _ => {}
    }
    Ok(())
}

/// 帧尺寸相关字段（宏块数、帧场标志、裁剪窗口）。
struct FrameSize {
    width_in_mbs: u32,
    height_in_map_units: u32,
    frame_mbs_only: bool,
    crop: (u32, u32, u32, u32),
}

fn parse_frame_size(reader: &mut BitReader<'_>) -> Result<FrameSize, H264Error> {
    let width_in_mbs = reader.read_ue()? + 1;
    let height_in_map_units = reader.read_ue()? + 1;
    let frame_mbs_only = reader.read_bit()? == 1;
    if !frame_mbs_only {
        let _mb_adaptive = reader.read_bit()?;
    }
    let _direct_8x8 = reader.read_bit()?;
    let cropping = reader.read_bit()? == 1;
    let mut crop = (0u32, 0u32, 0u32, 0u32);
    if cropping {
        crop = (
            reader.read_ue()?,
            reader.read_ue()?,
            reader.read_ue()?,
            reader.read_ue()?,
        );
    }
    Ok(FrameSize {
        width_in_mbs,
        height_in_map_units,
        frame_mbs_only,
        crop,
    })
}

impl FrameSize {
    /// 把宏块数与裁剪窗口换算成像素尺寸（纯计算，无 IO）。
    fn dimensions(&self, chroma_format_idc: u32, separate_colour_plane: bool) -> (u32, u32) {
        let chroma_array_type = if separate_colour_plane {
            0
        } else {
            chroma_format_idc
        };
        let (sub_width_c, sub_height_c) = match chroma_array_type {
            1 => (2u32, 2u32),
            2 => (2, 1),
            _ => (1, 1),
        };
        let crop_unit_x = if chroma_array_type == 0 {
            1
        } else {
            sub_width_c
        };
        let crop_unit_y = if chroma_array_type == 0 {
            2 - u32::from(self.frame_mbs_only)
        } else {
            sub_height_c * (2 - u32::from(self.frame_mbs_only))
        };
        let (left, right, top, bottom) = self.crop;
        let width = self.width_in_mbs * 16 - (left + right) * crop_unit_x;
        let height = (2 - u32::from(self.frame_mbs_only)) * self.height_in_map_units * 16
            - (top + bottom) * crop_unit_y;
        (width, height)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 极简 SPS 写入器：只为验证解析器的对称性（不是通用编码器）。
    struct SpsWriter {
        bits: Vec<u8>,
        bit: usize,
    }

    impl SpsWriter {
        fn new() -> Self {
            Self {
                bits: Vec::new(),
                bit: 0,
            }
        }
        fn bit(&mut self, value: u32) {
            if self.bit.is_multiple_of(8) {
                self.bits.push(0);
            }
            if value & 1 == 1 {
                let index = self.bits.len() - 1;
                let shift = 7 - (self.bit % 8);
                self.bits[index] |= 1 << shift;
            }
            self.bit += 1;
        }
        fn bits_n(&mut self, value: u32, count: u32) {
            for index in (0..count).rev() {
                self.bit((value >> index) & 1);
            }
        }
        fn ue(&mut self, value: u32) {
            let code = value + 1;
            let len = 32 - code.leading_zeros();
            for _ in 0..(len - 1) {
                self.bit(0);
            }
            self.bits_n(code, len);
        }
        fn finish(mut self) -> Vec<u8> {
            // rbsp_trailing_bits
            self.bit(1);
            while !self.bit.is_multiple_of(8) {
                self.bit(0);
            }
            let mut out = vec![0x67u8]; // NAL header: SPS
            out.extend_from_slice(&self.bits);
            out
        }
    }

    fn sps_for(width: u32, height: u32, profile: u32) -> Vec<u8> {
        let mut writer = SpsWriter::new();
        writer.bits_n(profile, 8);
        writer.bits_n(0, 8);
        writer.bits_n(31, 8); // level 3.1
        writer.ue(0); // sps id
        if profile == 100 {
            writer.ue(1); // chroma_format_idc = 4:2:0
            writer.ue(0); // bit_depth_luma_minus8
            writer.ue(0); // bit_depth_chroma_minus8
            writer.bit(0); // qpprime
            writer.bit(0); // no scaling matrix
        }
        writer.ue(0); // log2_max_frame_num_minus4
        writer.ue(0); // pic_order_cnt_type
        writer.ue(0); // log2_max_pic_order_cnt_lsb_minus4
        writer.ue(1); // max_num_ref_frames
        writer.bit(0); // gaps
                       // 高度不是 16 的倍数时要靠裁剪补差（1080 = 68*16 - 4*2）。
        let map_units = height.div_ceil(16);
        let crop_bottom = (map_units * 16 - height) / 2;
        writer.ue(width / 16 - 1);
        writer.ue(map_units - 1);
        writer.bit(1); // frame_mbs_only
        writer.bit(1); // direct_8x8
        if crop_bottom > 0 {
            writer.bit(1); // cropping
            writer.ue(0); // left
            writer.ue(0); // right
            writer.ue(0); // top
            writer.ue(crop_bottom);
        } else {
            writer.bit(0); // no cropping
        }
        writer.bit(0); // no vui
        writer.finish()
    }

    #[test]
    fn splits_annex_b_and_strips_zero_padding() {
        let stream = [0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3, 0, 0, 0, 1, 0x65, 9];
        let units = split_annex_b(&stream);
        assert_eq!(units.len(), 3);
        assert!(units[0].is_sps());
        assert_eq!(units[0].data, &[0x67, 1, 2]);
        assert!(units[1].is_pps());
        assert!(units[2].is_idr());
        assert_eq!(units[2].data, &[0x65, 9]);
    }

    #[test]
    fn avcc_prefixes_each_unit_with_its_length() {
        let stream = [0, 0, 1, 0x67, 1, 2, 0, 0, 1, 0x68, 3];
        let units = split_annex_b(&stream);
        let avcc = to_avcc(&units);
        assert_eq!(&avcc[..4], &3u32.to_be_bytes());
        assert_eq!(&avcc[4..7], &[0x67, 1, 2]);
        assert_eq!(&avcc[7..11], &2u32.to_be_bytes());
        assert_eq!(&avcc[11..], &[0x68, 3]);
    }

    #[test]
    fn parses_a_baseline_sps() {
        let sps = sps_for(1920, 1080, 66);
        let info = SpsInfo::parse(&sps).expect("parse");
        assert_eq!(info.profile_idc, 66);
        assert_eq!(info.level_idc, 31);
        assert_eq!((info.width, info.height), (1920, 1080));
        assert_eq!(info.bit_depth_luma, 8);
    }

    #[test]
    fn parses_a_high_profile_sps() {
        let sps = sps_for(1280, 720, 100);
        let info = SpsInfo::parse(&sps).expect("parse");
        assert_eq!(info.profile_idc, 100);
        assert_eq!((info.width, info.height), (1280, 720));
        assert_eq!(info.chroma_format_idc, 1);
    }

    #[test]
    fn truncated_sps_is_reported_not_guessed() {
        let sps = sps_for(1920, 1080, 66);
        let truncated = &sps[..3];
        assert!(matches!(
            SpsInfo::parse(truncated),
            Err(H264Error::Truncated)
        ));
    }

    #[test]
    fn emulation_prevention_bytes_are_removed() {
        assert_eq!(
            strip_emulation_prevention(&[0, 0, 3, 0, 0, 3, 1]),
            vec![0, 0, 0, 0, 1]
        );
    }
}
