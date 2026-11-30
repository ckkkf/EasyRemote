# ADR-0002：自建会话数据面（Noise + 可靠 UDP + 媒体分片）

* 状态：**已作废（2026-11-29）** —— 数据面改由 EasyTier + GameStream 承担，见 [ADR-0009](0009-fork-upstream-stack.md)；
  本文仅作 legacy 实现说明保留
* 日期：2026-11-28

## 背景

可复用的现成协议：Sunshine/Moonlight 的 GameStream/RTSP、WebRTC、QUIC、完全自研。
约束：低延迟、可控的 NAT 穿透、端到端加密、文件与剪贴板共享同一条已打通的路径。

## 决策

数据面由本仓库实现，分三层：

1. 握手：Noise XX（Noise_XX_25519_ChaChaPoly_BLAKE2s），票据摘要作为 prologue；
2. 可靠控制流：选择性重传层（窗口 64 包、RTO 180ms、ACK 位图），
   承载输入、剪贴板、文件与统计；
3. 媒体：分片 + ChaCha20-Poly1305 + 序号重放窗口，不重传，靠 NACK 与关键帧恢复；
   视频与音频使用独立 nonce 前缀。

## 理由

* WebRTC 需要完整 ICE/DTLS/SCTP 栈与数 MB 依赖，桌面集成复杂；
* QUIC（quinn）能提供可靠流与 datagram，但会引入第二套 TLS 证书体系，
  与已有设备身份模型重复；
* 自研可靠层约 400 行，测试覆盖丢包、乱序、重复与上限，攻击面与构建成本更小。

## 后果

* 需要自己保证重传、窗口与拥塞控制的正确性（已有针对性测试）；
* 浏览器无法直接使用 UDP：Web 客户端走 WebSocket 帧 + WebCodecs/MSE 兜底，
  延迟高于原生路径，文档中明确标注；
* 若未来替换为 QUIC，只需替换可靠层与握手层，上层帧格式不变。

## 验证

crates/er-net：STUN/中继/可靠流/媒体共 41 项测试；
crates/er-agent/tests/session_e2e.rs：真实 UDP 上的握手、输入、剪贴板、视频、256KB 文件传输；
crates/er-crypto：握手、票据、重放窗口共 44 项测试。
