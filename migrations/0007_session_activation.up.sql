-- 0007 会话激活时间（P4-T4）
--
-- 两端各自上报「已连上」，都到齐才算 active；单边上报只是记录，
-- 超时未齐则由维护任务回落 approved 并计诊断（P4-T4 后半段）。
ALTER TABLE sessions ADD COLUMN IF NOT EXISTS activated_at BIGINT;
ALTER TABLE sessions ADD COLUMN IF NOT EXISTS host_activated_at BIGINT;
ALTER TABLE sessions ADD COLUMN IF NOT EXISTS controller_activated_at BIGINT;
