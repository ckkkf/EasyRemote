-- 0011 发布产物（P10-T6）
--
-- 每个平台每个版本一行；客户端拿它做更新决策。
-- signature 是对 canonical 串的 Ed25519 签名（base64），客户端用内置公钥验。
CREATE TABLE IF NOT EXISTS release_artifacts (
    platform     TEXT NOT NULL,
    version      TEXT NOT NULL,
    url          TEXT NOT NULL,
    sha256       TEXT NOT NULL,
    signature    TEXT NOT NULL,
    notes_url    TEXT,
    published_at BIGINT NOT NULL,
    PRIMARY KEY (platform, version)
);
