-- 回滚 0009
ALTER TABLE sessions DROP COLUMN IF EXISTS path_reported_at;
ALTER TABLE sessions DROP COLUMN IF EXISTS path_kind;
