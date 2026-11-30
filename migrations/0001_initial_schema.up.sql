-- 0001 初始表结构（与 crates/er-server/src/db/schema.rs 的 SQLite 版本一一对应）
--
-- 约定（全库统一）：
--   * ID 是 26 字符 Crockford base32 文本（见 er_core::ids）；
--   * 时间戳是 Unix 毫秒，BIGINT；
--   * 布尔用 BOOLEAN，sqlx 直接映射成 bool；
--   * 迁移只前进，回滚走同名的 .down.sql。

CREATE TABLE IF NOT EXISTS users (
    id            TEXT PRIMARY KEY,
    email         TEXT NOT NULL UNIQUE,
    display_name  TEXT NOT NULL,
    password_hash TEXT NOT NULL,
    created_at    BIGINT NOT NULL
);

CREATE TABLE IF NOT EXISTS devices (
    id           TEXT PRIMARY KEY,
    user_id      TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name         TEXT NOT NULL,
    platform     TEXT NOT NULL,
    app_version  TEXT NOT NULL,
    os_version   TEXT NOT NULL,
    public_key   TEXT NOT NULL,
    fingerprint  TEXT NOT NULL,
    capabilities TEXT NOT NULL,
    token_hash   TEXT NOT NULL UNIQUE,
    trusted      BOOLEAN NOT NULL DEFAULT FALSE,
    revoked      BOOLEAN NOT NULL DEFAULT FALSE,
    last_seen    BIGINT NOT NULL,
    created_at   BIGINT NOT NULL
);
-- 复合索引直接支撑「按账号 + 创建时间」的游标分页，省掉排序（P1-T13 EXPLAIN 结论）。
CREATE INDEX IF NOT EXISTS idx_devices_user_created ON devices (user_id, created_at, id);

CREATE TABLE IF NOT EXISTS pairings (
    id         TEXT PRIMARY KEY,
    user_id    TEXT NOT NULL,
    device_id  TEXT NOT NULL,
    code_hash  TEXT NOT NULL,
    attempts   INTEGER NOT NULL DEFAULT 0,
    confirmed  BOOLEAN NOT NULL DEFAULT FALSE,
    created_at BIGINT NOT NULL,
    expires_at BIGINT NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_pairings_device ON pairings (device_id);

CREATE TABLE IF NOT EXISTS sessions (
    id                   TEXT PRIMARY KEY,
    host_device_id       TEXT NOT NULL,
    controller_device_id TEXT NOT NULL,
    controller_name      TEXT NOT NULL,
    state                TEXT NOT NULL,
    mode                 TEXT NOT NULL,
    permissions          INTEGER NOT NULL,
    reason               TEXT,
    ticket               TEXT,
    relay_json           TEXT,
    created_at           BIGINT NOT NULL,
    expires_at           BIGINT NOT NULL,
    approved_at          BIGINT,
    ended_at             BIGINT
);
-- 会话列表按 host + 创建时间倒序分页；DESC 让游标查询免排序。
CREATE INDEX IF NOT EXISTS idx_sessions_host_created ON sessions (host_device_id, created_at DESC, id);
CREATE INDEX IF NOT EXISTS idx_sessions_controller ON sessions (controller_device_id);
CREATE INDEX IF NOT EXISTS idx_sessions_expires ON sessions (expires_at);

CREATE TABLE IF NOT EXISTS candidates (
    id         BIGSERIAL PRIMARY KEY,
    session_id TEXT NOT NULL,
    device_id  TEXT NOT NULL,
    generation INTEGER NOT NULL,
    payload    TEXT NOT NULL,
    created_at BIGINT NOT NULL,
    UNIQUE (session_id, device_id, generation)
);
CREATE INDEX IF NOT EXISTS idx_candidates_session ON candidates (session_id);

CREATE TABLE IF NOT EXISTS refresh_tokens (
    jti        TEXT PRIMARY KEY,
    user_id    TEXT NOT NULL,
    family_id  TEXT NOT NULL,
    token_hash TEXT NOT NULL,
    issued_at  BIGINT NOT NULL,
    expires_at BIGINT NOT NULL,
    used_at    BIGINT,
    revoked    BOOLEAN NOT NULL DEFAULT FALSE
);
CREATE INDEX IF NOT EXISTS idx_refresh_user ON refresh_tokens (user_id);
CREATE INDEX IF NOT EXISTS idx_refresh_family ON refresh_tokens (family_id);

CREATE TABLE IF NOT EXISTS audit_log (
    id              BIGSERIAL PRIMARY KEY,
    at              BIGINT NOT NULL,
    action          TEXT NOT NULL,
    actor_user_id   TEXT,
    actor_device_id TEXT,
    target          TEXT,
    detail          TEXT,
    remote_addr     TEXT
);
CREATE INDEX IF NOT EXISTS idx_audit_at ON audit_log (at);
CREATE INDEX IF NOT EXISTS idx_audit_action_at ON audit_log (action, at DESC);
