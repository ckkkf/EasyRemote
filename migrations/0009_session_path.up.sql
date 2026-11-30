-- 0009 选路可观测（P5-T8）
--
-- 客户端连上后上报一次实际路径：direct（打洞成功）或 relay（走中继）。
-- 服务端据此统计直连率；不参与鉴权，只做可观测。
ALTER TABLE sessions ADD COLUMN IF NOT EXISTS path_kind TEXT;
ALTER TABLE sessions ADD COLUMN IF NOT EXISTS path_reported_at BIGINT;
