-- 0012 会话状态索引（R10）
--
-- /metrics 每次抓取都要数一次「活跃会话数」。没有这个索引时，
-- 它会对整张 sessions 做全表扫描——会话表是只增不减的，越跑越慢。
CREATE INDEX IF NOT EXISTS idx_sessions_state ON sessions (state);
