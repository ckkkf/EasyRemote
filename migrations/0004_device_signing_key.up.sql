-- 0004 设备签名密钥（P2-T6）
--
-- 每个设备一枚 HMAC 密钥，注册时下发一次；服务端存明文（与令牌哈希同库，
-- 数据库被攻破等价于账号被攻破，见 security.md X2），但绝不进日志。
ALTER TABLE devices ADD COLUMN IF NOT EXISTS signing_key TEXT;
