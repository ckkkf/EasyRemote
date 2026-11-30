-- 0003 账号：用户名与封禁状态（P2-T1/T2）
--
-- username 允许为空的历史数据用 id 派生占位名补齐，随后加唯一约束；
-- status 只有 active / banned 两态，封禁由服务端判定并即时生效。

ALTER TABLE users ADD COLUMN IF NOT EXISTS username TEXT;
ALTER TABLE users ADD COLUMN IF NOT EXISTS status TEXT NOT NULL DEFAULT 'active'
    CHECK (status IN ('active', 'banned'));

UPDATE users
   SET username = 'user_' || substr(id, 5, 12)
 WHERE username IS NULL;

ALTER TABLE users ALTER COLUMN username SET NOT NULL;
CREATE UNIQUE INDEX IF NOT EXISTS idx_users_username ON users (username);
