-- 回滚 0006
DROP INDEX IF EXISTS idx_devices_user_vip;
DROP INDEX IF EXISTS idx_devices_user_code;
ALTER TABLE devices DROP COLUMN IF EXISTS can_host;
ALTER TABLE devices DROP COLUMN IF EXISTS unattended_confirmed_at;
ALTER TABLE devices DROP COLUMN IF EXISTS connect_password_hash;
ALTER TABLE devices DROP COLUMN IF EXISTS policy;
ALTER TABLE devices DROP COLUMN IF EXISTS virtual_ip;
ALTER TABLE devices DROP COLUMN IF EXISTS device_code;
