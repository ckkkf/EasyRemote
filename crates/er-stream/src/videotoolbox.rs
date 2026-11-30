//! macOS VideoToolbox 解码后端（P7-T2）。
//!
//! 只做一件事：把 moonlight 交来的 Annex B 访问单元喂给 `VTDecompressionSession`，
//! 把解出来的 `CVPixelBuffer` 包成 [crate::frame::FrameHandle::Native] 交给纹理层。
//!
//! 生命周期约定：
//! * 格式描述（SPS/PPS）在第一个关键帧到达时建立，之后复用；
//! * 回调里拿到的 `CVPixelBuffer` 由我们 `CFRetain` 一份，`FrameHandle` 的 `release`
//!   闭包负责 `CFRelease`——纹理层用完必须 drop 帧，否则会漏像素缓冲；
//! * 会话 drop 时 flush + invalidate。
//!
//! 边界：不处理 B 帧重排（GameStream 只用 baseline/high，无 B 帧），不做色彩转换。

#![cfg(target_os = "macos")]

use crate::decoder::{DecodeError, Decoder};
use crate::frame::{FrameHandle, VideoFrame};
use crate::h264::{split_annex_b, to_avcc, SpsInfo};
use crate::VideoUnit;
use std::ffi::c_void;
use std::ptr;

type OSStatus = i32;
type CFTypeRef = *const c_void;
type CFAllocatorRef = *const c_void;
type CFDictionaryRef = *const c_void;
type CMFormatDescriptionRef = *mut c_void;
type CMSampleBufferRef = *mut c_void;
type CMBlockBufferRef = *mut c_void;
type VTDecompressionSessionRef = *mut c_void;
type CVImageBufferRef = *mut c_void;

/// `CMTime` 的布局（CoreMedia 公开结构，字段顺序固定）。
#[repr(C)]
#[derive(Debug, Clone, Copy, Default)]
struct CMTime {
    value: i64,
    timescale: i32,
    flags: u32,
    epoch: i64,
}

/// `VTDecodeInfoFlags`
type VTDecodeInfoFlags = u32;

type VTDecompressionOutputCallback = unsafe extern "C" fn(
    decompression_output_ref_con: *mut c_void,
    source_frame_ref_con: *mut c_void,
    status: OSStatus,
    info_flags: VTDecodeInfoFlags,
    image_buffer: CVImageBufferRef,
    presentation_time_stamp: CMTime,
    presentation_duration: CMTime,
);

#[repr(C)]
struct VTDecompressionOutputCallbackRecord {
    decompression_output_ref_con: *mut c_void,
    decompression_output_callback: Option<VTDecompressionOutputCallback>,
}

#[link(name = "CoreMedia", kind = "framework")]
extern "C" {
    fn CMVideoFormatDescriptionCreateFromH264ParameterSets(
        allocator: CFAllocatorRef,
        parameter_set_count: usize,
        parameter_set_pointers: *const *const u8,
        parameter_set_sizes: *const usize,
        nal_unit_header_length: i32,
        format_description_out: *mut CMFormatDescriptionRef,
    ) -> OSStatus;

    fn CMBlockBufferCreateWithMemoryBlock(
        structure_allocator: CFAllocatorRef,
        memory_block: *mut c_void,
        block_length: usize,
        block_allocator: CFAllocatorRef,
        custom_block_source: *const c_void,
        offset_to_data: usize,
        data_length: usize,
        flags: u32,
        block_buffer_out: *mut CMBlockBufferRef,
    ) -> OSStatus;

    fn CMSampleBufferCreate(
        allocator: CFAllocatorRef,
        data_buffer: CMBlockBufferRef,
        data_ready: u8,
        make_data_ready_callback: *const c_void,
        make_data_ready_ref_con: *mut c_void,
        format_description: CMFormatDescriptionRef,
        sample_count: usize,
        sample_timing_entry_count: usize,
        sample_timing_entries: *const c_void,
        sample_size_entry_count: usize,
        sample_size_entries: *const usize,
        sample_buffer_out: *mut CMSampleBufferRef,
    ) -> OSStatus;
}

#[link(name = "VideoToolbox", kind = "framework")]
extern "C" {
    fn VTDecompressionSessionCreate(
        allocator: CFAllocatorRef,
        video_format_description: CMFormatDescriptionRef,
        video_decoder_specification: CFDictionaryRef,
        destination_image_buffer_attributes: CFDictionaryRef,
        output_callback: *const VTDecompressionOutputCallbackRecord,
        decompression_session_out: *mut VTDecompressionSessionRef,
    ) -> OSStatus;

    fn VTDecompressionSessionDecodeFrame(
        session: VTDecompressionSessionRef,
        sample_buffer: CMSampleBufferRef,
        flags: u32,
        source_frame_ref_con: *mut c_void,
        info_flags_out: *mut VTDecodeInfoFlags,
    ) -> OSStatus;

    fn VTDecompressionSessionWaitForAsynchronousFrames(
        session: VTDecompressionSessionRef,
    ) -> OSStatus;

    fn VTDecompressionSessionInvalidate(session: VTDecompressionSessionRef);
}

#[link(name = "CoreFoundation", kind = "framework")]
extern "C" {
    fn CFRetain(cf: CFTypeRef) -> CFTypeRef;
    fn CFRelease(cf: CFTypeRef);
}

/// 一次解码请求的上下文：回调需要知道把帧投递到哪。
struct DecodeContext {
    /// 解码出的帧通过它回到 Rust 侧（同步等待模式下一次只有一个）。
    frames: std::sync::Mutex<Vec<VideoFrame>>,
}

unsafe extern "C" fn on_decoded(
    ref_con: *mut c_void,
    _source_frame_ref_con: *mut c_void,
    status: OSStatus,
    _info_flags: VTDecodeInfoFlags,
    image_buffer: CVImageBufferRef,
    pts: CMTime,
    _duration: CMTime,
) {
    if ref_con.is_null() || status != 0 || image_buffer.is_null() {
        return;
    }
    let context = &*(ref_con as *const DecodeContext);
    // 我们自己持有一份引用：纹理层 drop 帧时才释放。
    CFRetain(image_buffer as CFTypeRef);
    let ptr: *mut c_void = image_buffer;
    let frame = VideoFrame {
        handle: FrameHandle::Native {
            ptr,
            release: Some(Box::new(|ptr| {
                if !ptr.is_null() {
                    unsafe { CFRelease(ptr as CFTypeRef) };
                }
            })),
        },
        width: 0,
        height: 0,
        pts_us: (pts.value.max(0) as u64) * 1_000_000 / (pts.timescale.max(1) as u64),
        keyframe: false,
    };
    if let Ok(mut frames) = context.frames.lock() {
        frames.push(frame);
    }
}

/// VideoToolbox 解码器。
pub struct VideoToolboxDecoder {
    session: VTDecompressionSessionRef,
    format: CMFormatDescriptionRef,
    context: Box<DecodeContext>,
    width: u32,
    height: u32,
}

impl VideoToolboxDecoder {
    /// 用 SPS/PPS 建立解码会话。
    pub fn new(sps: &[u8], pps: &[u8]) -> Result<Self, DecodeError> {
        let info = SpsInfo::parse(sps).map_err(|err| DecodeError::Bitstream(err.to_string()))?;
        let mut sets: [&[u8]; 2] = [sps, pps];
        let pointers: Vec<*const u8> = sets.iter_mut().map(|set| set.as_ptr()).collect();
        let sizes: Vec<usize> = sets.iter().map(|set| set.len()).collect();
        let mut format: CMFormatDescriptionRef = ptr::null_mut();
        let status = unsafe {
            CMVideoFormatDescriptionCreateFromH264ParameterSets(
                ptr::null(),
                2,
                pointers.as_ptr(),
                sizes.as_ptr(),
                4, // AVCC 的 4 字节长度前缀
                &mut format,
            )
        };
        if status != 0 || format.is_null() {
            return Err(DecodeError::DecodeFailed(format!(
                "CMVideoFormatDescriptionCreateFromH264ParameterSets failed: {status}"
            )));
        }

        let mut context = Box::new(DecodeContext {
            frames: std::sync::Mutex::new(Vec::new()),
        });
        let callback = VTDecompressionOutputCallbackRecord {
            decompression_output_ref_con: (&mut *context as *mut DecodeContext) as *mut c_void,
            decompression_output_callback: Some(on_decoded),
        };
        let mut session: VTDecompressionSessionRef = ptr::null_mut();
        let status = unsafe {
            VTDecompressionSessionCreate(
                ptr::null(),
                format,
                ptr::null(),
                ptr::null(),
                &callback,
                &mut session,
            )
        };
        if status != 0 || session.is_null() {
            unsafe { CFRelease(format as CFTypeRef) };
            return Err(DecodeError::DecodeFailed(format!(
                "VTDecompressionSessionCreate failed: {status}"
            )));
        }

        Ok(Self {
            session,
            format,
            context,
            width: info.width,
            height: info.height,
        })
    }
}

// 安全说明：VTDecompressionSession 的解码调用在单线程内串行发生（我们不加锁跨线程调用），
// 会话句柄本身只在本结构里；`Send` 是让解码器能跟着会话状态机在线程间移动。
unsafe impl Send for VideoToolboxDecoder {}

impl Decoder for VideoToolboxDecoder {
    fn submit(&mut self, unit: &VideoUnit) -> Result<Option<VideoFrame>, DecodeError> {
        let units = split_annex_b(&unit.data);
        if units.is_empty() {
            return Ok(None);
        }
        let avcc = to_avcc(&units);

        let mut block: CMBlockBufferRef = ptr::null_mut();
        // memory_block 为 null 时 CMBlockBuffer 自己分配并复制数据（flags 0 = 允许拷贝）。
        let status = unsafe {
            CMBlockBufferCreateWithMemoryBlock(
                ptr::null(),
                ptr::null_mut(),
                avcc.len(),
                ptr::null(),
                ptr::null(),
                0,
                avcc.len(),
                0,
                &mut block,
            )
        };
        if status != 0 || block.is_null() {
            return Err(DecodeError::DecodeFailed(format!(
                "CMBlockBufferCreateWithMemoryBlock failed: {status}"
            )));
        }

        let mut sample: CMSampleBufferRef = ptr::null_mut();
        let sizes = [avcc.len()];
        let status = unsafe {
            CMSampleBufferCreate(
                ptr::null(),
                block,
                b'\x01', // dataReady = true
                ptr::null(),
                ptr::null_mut(),
                self.format,
                1,
                0,
                ptr::null(),
                1,
                sizes.as_ptr(),
                &mut sample,
            )
        };
        unsafe { CFRelease(block as CFTypeRef) };
        if status != 0 || sample.is_null() {
            return Err(DecodeError::DecodeFailed(format!(
                "CMSampleBufferCreate failed: {status}"
            )));
        }

        let mut info_flags: VTDecodeInfoFlags = 0;
        let status = unsafe {
            VTDecompressionSessionDecodeFrame(
                self.session,
                sample,
                0,
                (&mut *self.context as *mut DecodeContext) as *mut c_void,
                &mut info_flags,
            )
        };
        unsafe {
            CFRelease(sample as CFTypeRef);
            VTDecompressionSessionWaitForAsynchronousFrames(self.session);
        }
        if status != 0 {
            return Err(DecodeError::DecodeFailed(format!(
                "VTDecompressionSessionDecodeFrame failed: {status}"
            )));
        }

        let frame = self
            .context
            .frames
            .lock()
            .ok()
            .and_then(|mut frames| frames.pop());
        Ok(frame.map(|mut frame| {
            frame.width = self.width;
            frame.height = self.height;
            frame.keyframe = unit.keyframe;
            frame
        }))
    }

    fn flush(&mut self) {
        unsafe { VTDecompressionSessionWaitForAsynchronousFrames(self.session) };
        if let Ok(mut frames) = self.context.frames.lock() {
            frames.clear();
        }
    }

    fn backend_name(&self) -> &'static str {
        "videotoolbox"
    }
}

impl Drop for VideoToolboxDecoder {
    fn drop(&mut self) {
        unsafe {
            if !self.session.is_null() {
                VTDecompressionSessionInvalidate(self.session);
                CFRelease(self.session as CFTypeRef);
            }
            if !self.format.is_null() {
                CFRelease(self.format as CFTypeRef);
            }
        }
    }
}

/// 延迟创建的解码器：VideoToolbox 必须先拿到 SPS/PPS 才能建会话，
/// 而它们藏在第一个关键帧里。所以第一帧先解析参数集，再建会话，然后解同一帧。
pub struct DeferredVideoToolbox {
    inner: Option<VideoToolboxDecoder>,
}

impl DeferredVideoToolbox {
    pub fn new() -> Self {
        Self { inner: None }
    }
}

impl Default for DeferredVideoToolbox {
    fn default() -> Self {
        Self::new()
    }
}

impl Decoder for DeferredVideoToolbox {
    fn submit(&mut self, unit: &VideoUnit) -> Result<Option<VideoFrame>, DecodeError> {
        if self.inner.is_none() {
            if !unit.keyframe {
                return Err(DecodeError::NeedsKeyframe);
            }
            let units = split_annex_b(&unit.data);
            let sps = units.iter().find(|nal| nal.is_sps()).map(|nal| nal.data);
            let pps = units.iter().find(|nal| nal.is_pps()).map(|nal| nal.data);
            let (Some(sps), Some(pps)) = (sps, pps) else {
                return Err(DecodeError::Bitstream(
                    "keyframe is missing SPS/PPS".to_string(),
                ));
            };
            self.inner = Some(VideoToolboxDecoder::new(sps, pps)?);
        }
        match self.inner.as_mut() {
            Some(decoder) => decoder.submit(unit),
            None => Ok(None),
        }
    }

    fn flush(&mut self) {
        if let Some(decoder) = self.inner.as_mut() {
            decoder.flush();
        }
        // 参数集可能变了（重新协商分辨率），下次关键帧重建会话。
        self.inner = None;
    }

    fn backend_name(&self) -> &'static str {
        "videotoolbox"
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn garbage_parameter_sets_are_reported_not_crashed() {
        // 无效 SPS：解析先失败，根本不进 FFI。
        let err = VideoToolboxDecoder::new(&[0x67, 0xff], &[0x68, 0xee]);
        assert!(err.is_err());
    }

    #[test]
    fn a_plausible_sps_reaches_the_format_description_call() {
        // 用一个结构合法但参数集内容无效的 SPS：FFI 会返回错误码，但不会崩。
        let mut writer = Vec::new();
        writer.extend_from_slice(&[0x67, 0x42, 0x00, 0x1f]);
        // 简单填充若干字节，让解析器能走完（否则会在 Truncated 处返回）。
        writer.extend_from_slice(&[0xff; 24]);
        match VideoToolboxDecoder::new(&writer, &[0x68, 0xce, 0x3c, 0x80]) {
            Ok(_) => {}
            Err(DecodeError::Bitstream(_)) => {}
            Err(DecodeError::DecodeFailed(message)) => {
                assert!(message.contains("CMVideoFormatDescription"));
            }
            Err(other) => panic!("unexpected error: {other}"),
        }
    }
}
