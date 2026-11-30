//! 解码输出帧的契约（P7-T3，与 P8 纹理层共同冻结）。
//!
//! 这一层要回答一个问题：**解码器把画面交给谁、用什么形式交**。
//! 约定：
//!
//! * 帧是**不透明句柄** + 元数据；纹理层只认句柄，不认像素格式；
//! * 句柄的释放由接收方负责（`FrameHandle` 实现了 `Drop` 时由后端决定是否真的释放）；
//! * 元数据（宽高、pts、是否关键帧）是纹理层唯一允许读的东西。
//!
//! 冻结原因：P8 的 Flutter 纹理注册在另一个 crate 里，接口一旦变动两边都要改。

/// 一帧解码结果的不透明句柄。
pub enum FrameHandle {
    /// 平台原生像素缓冲（macOS: CVPixelBufferRef，Windows: ID3D11Texture2D 等）。
    ///
    /// 用裸指针是因为纹理层要把它直接注册给 GPU；生命周期由 [VideoFrame] 的
    /// `release` 闭包管理，不在 Rust 的类型系统里。
    Native {
        ptr: *mut std::ffi::c_void,
        release: Option<Box<dyn FnOnce(*mut std::ffi::c_void) + Send>>,
    },
    /// 软件解码出来的 YUV/RGB 平面（回退路径与测试用）。
    Planes(Vec<u8>),
}

impl std::fmt::Debug for FrameHandle {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            FrameHandle::Native { ptr, .. } => write!(f, "FrameHandle::Native({ptr:p})"),
            FrameHandle::Planes(data) => write!(f, "FrameHandle::Planes({} bytes)", data.len()),
        }
    }
}

impl FrameHandle {
    /// 原生句柄的裸指针；软件帧返回 `None`。
    pub fn as_native_ptr(&self) -> Option<*mut std::ffi::c_void> {
        match self {
            FrameHandle::Native { ptr, .. } => Some(*ptr),
            FrameHandle::Planes(_) => None,
        }
    }

    pub fn as_planes(&self) -> Option<&[u8]> {
        match self {
            FrameHandle::Planes(data) => Some(data),
            FrameHandle::Native { .. } => None,
        }
    }
}

// 安全说明：句柄是一次性所有权凭证——创建它的线程把它**移动**给纹理层，
// 释放闭包（CFRelease / CVPixelBufferRelease 等）本身是线程安全的，
// 而且每个句柄只会被释放一次（Drop 里 take 掉闭包）。因此跨线程移动是安全的。
unsafe impl Send for FrameHandle {}

impl Drop for FrameHandle {
    fn drop(&mut self) {
        if let FrameHandle::Native { ptr, release } = self {
            if let Some(release) = release.take() {
                release(*ptr);
            }
        }
    }
}

/// 解码器交给纹理层的一帧。
#[derive(Debug)]
pub struct VideoFrame {
    pub handle: FrameHandle,
    pub width: u32,
    pub height: u32,
    /// 呈现时间戳（微秒），与 `VideoUnit::pts_us` 同源。
    pub pts_us: u64,
    pub keyframe: bool,
}

impl VideoFrame {
    /// 软件帧的便捷构造（测试与回退后端用）。
    pub fn from_planes(
        data: Vec<u8>,
        width: u32,
        height: u32,
        pts_us: u64,
        keyframe: bool,
    ) -> Self {
        Self {
            handle: FrameHandle::Planes(data),
            width,
            height,
            pts_us,
            keyframe,
        }
    }

    /// 一帧的字节数（软件帧可直接算；原生帧未知）。
    pub fn byte_len(&self) -> Option<usize> {
        self.handle.as_planes().map(|data| data.len())
    }
}

/// 纹理层的接收回调。
pub type FrameSink = Box<dyn FnMut(VideoFrame) + Send>;

/// 帧队列（解码线程 → 渲染线程）。
///
/// 用有界队列 + 「丢最旧」策略：渲染跟不上时宁可丢帧，也不要让延迟无限累积。
#[derive(Debug)]
pub struct FrameQueue {
    capacity: usize,
    frames: std::collections::VecDeque<VideoFrame>,
    dropped: u64,
}

impl FrameQueue {
    pub fn new(capacity: usize) -> Self {
        Self {
            capacity: capacity.max(1),
            frames: std::collections::VecDeque::new(),
            dropped: 0,
        }
    }

    /// 入队；满了就丢掉最旧的一帧并返回 true（表示发生了丢帧）。
    pub fn push(&mut self, frame: VideoFrame) -> bool {
        let mut dropped = false;
        while self.frames.len() >= self.capacity {
            self.frames.pop_front();
            self.dropped += 1;
            dropped = true;
        }
        self.frames.push_back(frame);
        dropped
    }

    pub fn pop(&mut self) -> Option<VideoFrame> {
        self.frames.pop_front()
    }

    pub fn len(&self) -> usize {
        self.frames.len()
    }

    pub fn is_empty(&self) -> bool {
        self.frames.is_empty()
    }

    pub fn dropped(&self) -> u64 {
        self.dropped
    }

    pub fn clear(&mut self) {
        self.frames.clear();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(pts: u64) -> VideoFrame {
        VideoFrame::from_planes(vec![0u8; 16], 1920, 1080, pts, pts == 0)
    }

    #[test]
    fn software_frames_expose_their_bytes() {
        let frame = frame(0);
        assert_eq!(frame.byte_len(), Some(16));
        assert!(frame.keyframe);
        assert!(frame.handle.as_native_ptr().is_none());
    }

    #[test]
    fn the_queue_drops_the_oldest_frame_when_full() {
        let mut queue = FrameQueue::new(2);
        assert!(!queue.push(frame(1)));
        assert!(!queue.push(frame(2)));
        assert!(queue.push(frame(3)), "third push must drop");
        assert_eq!(queue.len(), 2);
        assert_eq!(queue.dropped(), 1);
        assert_eq!(queue.pop().map(|f| f.pts_us), Some(2));
        assert_eq!(queue.pop().map(|f| f.pts_us), Some(3));
        assert!(queue.pop().is_none());
    }

    #[test]
    fn native_handles_release_exactly_once() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        static RELEASED: AtomicUsize = AtomicUsize::new(0);
        {
            let handle = FrameHandle::Native {
                ptr: std::ptr::null_mut(),
                release: Some(Box::new(|_| {
                    RELEASED.fetch_add(1, Ordering::Relaxed);
                })),
            };
            assert!(handle.as_native_ptr().is_some());
        }
        assert_eq!(RELEASED.load(Ordering::Relaxed), 1);
    }
}
