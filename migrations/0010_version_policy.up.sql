-- 0010 版本策略（P10-T5）
--
-- 每个平台一行；platform='*' 是兜底。rollout_percent 控制灰度比例。
CREATE TABLE IF NOT EXISTS version_policy (
    platform            TEXT PRIMARY KEY,
    min_supported_version TEXT NOT NULL,
    latest_version      TEXT NOT NULL,
    rollout_percent     INTEGER NOT NULL DEFAULT 100
        CHECK (rollout_percent BETWEEN 0 AND 100),
    updated_at          BIGINT NOT NULL
);
