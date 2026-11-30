-- 0006 设备域：设备码 / 虚拟 IP / 连接策略（P3-T1）
--
-- * device_code：9 位数字，**账号内**唯一（跨账号可重复，避免把全局枚举空间摊薄）；
-- * virtual_ip：账号网段内固定地址，删除设备时回收；
-- * policy：approval（默认）/ password / unattended；
-- * unattended 需要二次确认时间戳，未确认不得生效。

ALTER TABLE devices ADD COLUMN IF NOT EXISTS device_code TEXT;
ALTER TABLE devices ADD COLUMN IF NOT EXISTS virtual_ip TEXT;
ALTER TABLE devices ADD COLUMN IF NOT EXISTS policy TEXT NOT NULL DEFAULT 'approval'
    CHECK (policy IN ('approval', 'password', 'unattended'));
ALTER TABLE devices ADD COLUMN IF NOT EXISTS connect_password_hash TEXT;
ALTER TABLE devices ADD COLUMN IF NOT EXISTS unattended_confirmed_at BIGINT;
ALTER TABLE devices ADD COLUMN IF NOT EXISTS can_host BOOLEAN NOT NULL DEFAULT TRUE;

-- 老设备补发设备码：账号内按创建顺序编号（1e8 + n），天然不冲突。
-- 窗口函数不能直接写在 UPDATE 里，用子查询先算好再按 id 回填。
UPDATE devices d
   SET device_code = numbered.code
  FROM (
        SELECT id,
               lpad((100000000 + row_number() OVER (
                        PARTITION BY user_id ORDER BY created_at, id))::text, 9, '0') AS code
          FROM devices
         WHERE device_code IS NULL
       ) AS numbered
 WHERE d.id = numbered.id;

ALTER TABLE devices ALTER COLUMN device_code SET NOT NULL;

CREATE UNIQUE INDEX IF NOT EXISTS idx_devices_user_code ON devices (user_id, device_code);
CREATE UNIQUE INDEX IF NOT EXISTS idx_devices_user_vip
    ON devices (user_id, virtual_ip) WHERE virtual_ip IS NOT NULL;
