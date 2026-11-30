-- 回滚 0007
ALTER TABLE sessions DROP COLUMN IF EXISTS controller_activated_at;
ALTER TABLE sessions DROP COLUMN IF EXISTS host_activated_at;
ALTER TABLE sessions DROP COLUMN IF EXISTS activated_at;
