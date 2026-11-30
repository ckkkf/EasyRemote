-- 0002 平台表：图形验证码、配对 PIN 中转、权益位（P1-T3）
--
-- 三张表都由 Redis 承担热路径（TTL + 一次性），数据库只做审计与兜底，
-- 因此字段保持最小，避免和 Redis 抢职责。

CREATE TABLE IF NOT EXISTS captchas (
    id          TEXT PRIMARY KEY,
    answer_hash TEXT NOT NULL,
    ip          TEXT,
    ua_hash     TEXT,
    created_at  BIGINT NOT NULL,
    expires_at  BIGINT NOT NULL,
    consumed    BOOLEAN NOT NULL DEFAULT FALSE
);
CREATE INDEX IF NOT EXISTS idx_captchas_expires ON captchas (expires_at);

CREATE TABLE IF NOT EXISTS device_pins (
    device_id  TEXT PRIMARY KEY,
    session_id TEXT,
    pin_hash   TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    expires_at BIGINT NOT NULL,
    consumed   BOOLEAN NOT NULL DEFAULT FALSE
);
CREATE INDEX IF NOT EXISTS idx_device_pins_expires ON device_pins (expires_at);

CREATE TABLE IF NOT EXISTS entitlements (
    user_id    TEXT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    plan       TEXT NOT NULL DEFAULT 'free',
    max_height INTEGER NOT NULL DEFAULT 1080,
    max_fps    INTEGER NOT NULL DEFAULT 60,
    max_kbps   INTEGER NOT NULL DEFAULT 12000,
    updated_at BIGINT NOT NULL
);
