# ADR-0005：媒体管线用进程适配器起步

* 状态：**已作废（2026-11-29）** —— 采集/编码由 Sunshine 承担，解码渲染走 moonlight-common-c + 原生纹理，
  见 [ADR-0009](0009-fork-upstream-stack.md)
* 日期：2026-11-28

## 决策

V1 的编码与解码通过 ffmpeg 子进程完成（macOS 默认 h264_videotoolbox，回退 libx264），
采集在 macOS 走 ffmpeg avfoundation（后续切 ScreenCaptureKit 原生实现）。
接口为 FrameSource / Encoder / Decoder trait，替换实现不影响协议与会话层。

## 理由

* 硬件编码 API（VideoToolbox/NVENC/VAAPI/MediaCodec）各平台差异大，
  先用统一适配器打通链路，避免在协议未稳定前投入四套实现；
* ffmpeg 的 Annex-B 输出与我们的 NAL 扫描、关键帧检测直接对齐；
* 子进程隔离崩溃：编码器异常不会带走会话进程。

## 代价

* 每次改码率需重启编码进程（产生一次 IDR）；
* 多一次内存拷贝与管道开销（测量方法见 requirements.md 第 9 节）；

## 替换计划

1. macOS：VideoToolbox 原生编码（VTCompressionSession）+ ScreenCaptureKit 采集；
2. Windows：Media Foundation / NVENC；
3. Linux：VAAPI；
4. 移动端：MediaCodec / VideoToolbox。

每一层以现有 trait 为边界，通过 crates/er-media 的能力探测选择后端。
