-- 0008 账号虚拟网络（P5-T1）
--
-- 一个账号 = 一个虚拟网络：网名、密钥、网段都由服务端生成并保管。
-- 密钥用主密钥（配置 network_master_key）加密后存库，明文只在 bootstrap 时下发。
CREATE TABLE IF NOT EXISTS networks (
    user_id                   TEXT PRIMARY KEY REFERENCES users(id) ON DELETE CASCADE,
    network_name              TEXT NOT NULL UNIQUE,
    network_secret_ciphertext TEXT NOT NULL,
    cidr                      TEXT NOT NULL,
    version                   INTEGER NOT NULL DEFAULT 1,
    created_at                BIGINT NOT NULL,
    rotated_at                BIGINT
);
