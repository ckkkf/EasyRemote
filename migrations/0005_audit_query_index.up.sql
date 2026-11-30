-- 0005 审计查询索引（P2-T10）
--
-- 查询形态固定为「某个用户 + 可选 action + 按 (at, id) 倒序游标」，
-- 因此复合索引按 (actor_user_id, at DESC, id DESC) 建，action 过滤走第二个索引。
CREATE INDEX IF NOT EXISTS idx_audit_user_at ON audit_log (actor_user_id, at DESC, id DESC);
CREATE INDEX IF NOT EXISTS idx_audit_user_action_at
    ON audit_log (actor_user_id, action, at DESC, id DESC);
