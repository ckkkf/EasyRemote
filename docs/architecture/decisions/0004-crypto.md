# ADR-0004：加密与会话密钥

* 状态：部分作废（2026-11-29）—— Noise 会话密钥不再保护主路径流量（改由 EasyTier 隧道 + GameStream 承担），
  设备身份与本地密钥存储仍有效
* 日期：2026-11-28

## 决策

* 设备身份：Ed25519（签名/指纹）+ X25519（Noise 静态密钥），文件 0600；
* 授权：控制面用 HMAC-SHA256 签发短时票据（base64url(payload).base64url(mac)）；
* 握手：Noise XX，prologue = SHA-256("EasyRemote/v1/ticket-prologue" || ticket)；
* 密钥派生：HKDF-SHA256(handshake_hash || ticket)，按通道与方向派生 6 把密钥；
* 记录层：ChaCha20-Poly1305，12 字节 nonce = 4 字节方向前缀 + 8 字节显式计数器，
  计数器严格递增，重放/乱序直接拒绝；
* 数据报：序号参与 nonce，1024 位滑动窗口去重；
* 视频/音频：同密钥不同前缀（末字节 XOR 0x01），避免 nonce 复用。

## 明确不做

* 不自研分组密码、哈希或密钥交换；
* 不使用 EasyTier 的内部加密作为端到端保障（其密钥派生使用 DefaultHasher 的发现见
  docs/research/easytier-analysis.md，不作为本产品信任根）；
* 不在日志中输出密钥、票据或剪贴板内容。

## 后果与风险

* 无前向保密轮换：会话密钥随会话销毁，长期密钥泄露影响历史会话，
  后续加入 X25519 临时密钥轮换（Noise ee 已协商，重握手即可）；
* 票据 TTL 由控制面约束（默认 120s），时钟偏移需在部署文档中说明。
