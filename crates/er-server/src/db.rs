//! SQLite persistence.
//!
//! A single rusqlite connection is guarded by a Mutex and every query runs on
//! tokio's blocking pool, so handlers never block an async worker. Startup
//! applies idempotent migrations tracked by PRAGMA user_version.

use er_core::error::{EasyRemoteError, ErrorCode};
use er_core::ids::{DeviceId, PairingId, SessionId, UserId};
use rusqlite::types::Type;
use rusqlite::{params, Connection, OptionalExtension, Row};
use std::path::Path;
use std::str::FromStr;
use std::sync::{Arc, Mutex};

/// Error type used inside database closures.
#[derive(Debug, thiserror::Error)]
pub enum DbError {
    #[error("sqlite failure: {0}")]
    Sqlite(#[from] rusqlite::Error),
    #[error("{0}")]
    Domain(#[from] EasyRemoteError),
}

impl DbError {
    /// Collapse into the wire-visible error type; SQLite faults become
    /// InternalStorage and never leak SQL text to clients.
    pub fn into_domain(self) -> EasyRemoteError {
        match self {
            DbError::Domain(err) => err,
            DbError::Sqlite(err) => {
                EasyRemoteError::new(ErrorCode::InternalStorage, "database operation failed")
                    .with_detail(err.to_string())
            }
        }
    }
}

impl From<DbError> for EasyRemoteError {
    fn from(value: DbError) -> Self {
        value.into_domain()
    }
}

/// Cloneable handle to the SQLite store.
#[derive(Clone)]
pub struct Db {
    conn: Arc<Mutex<Connection>>,
    location: String,
}

impl Db {
    /// Open (or create) a database file and apply migrations.
    pub fn open(path: impl AsRef<Path>) -> Result<Self, EasyRemoteError> {
        let path = path.as_ref();
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|err| {
                    EasyRemoteError::new(
                        ErrorCode::InternalStorage,
                        format!(
                            "cannot create database directory {}: {err}",
                            parent.display()
                        ),
                    )
                })?;
            }
        }
        let conn = Connection::open(path).map_err(map_open_error)?;
        Self::from_connection(conn, path.display().to_string())
    }

    /// In-memory database used by unit and integration tests.
    pub fn open_in_memory() -> Result<Self, EasyRemoteError> {
        let conn = Connection::open_in_memory().map_err(map_open_error)?;
        Self::from_connection(conn, ":memory:".to_string())
    }

    fn from_connection(mut conn: Connection, location: String) -> Result<Self, EasyRemoteError> {
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(map_open_error)?;
        conn.pragma_update(None, "foreign_keys", "ON")
            .map_err(map_open_error)?;
        // WAL is best-effort: an in-memory database reports "memory".
        let _ = conn.pragma_update(None, "journal_mode", "WAL");
        migrate(&mut conn)?;
        Ok(Self {
            conn: Arc::new(Mutex::new(conn)),
            location,
        })
    }

    /// Human readable database location for health reporting.
    pub fn location(&self) -> &str {
        &self.location
    }

    #[cfg(test)]
    fn lock(&self) -> Result<std::sync::MutexGuard<'_, Connection>, DbError> {
        self.conn.lock().map_err(|_| {
            DbError::Domain(EasyRemoteError::new(
                ErrorCode::InternalStorage,
                "database connection lock poisoned",
            ))
        })
    }

    /// Run a closure on the blocking pool with exclusive access.
    pub async fn call<F, T>(&self, f: F) -> Result<T, DbError>
    where
        F: FnOnce(&mut Connection) -> Result<T, DbError> + Send + 'static,
        T: Send + 'static,
    {
        let conn = Arc::clone(&self.conn);
        let joined = tokio::task::spawn_blocking(move || {
            let mut guard = conn.lock().map_err(|_| {
                DbError::Domain(EasyRemoteError::new(
                    ErrorCode::InternalStorage,
                    "database connection lock poisoned",
                ))
            })?;
            f(&mut guard)
        })
        .await;
        match joined {
            Ok(result) => result,
            Err(err) => Err(DbError::Domain(
                EasyRemoteError::new(ErrorCode::InternalStorage, "database worker failed")
                    .with_detail(err.to_string()),
            )),
        }
    }

    /// Same as call but returning the domain error directly.
    pub async fn call_domain<F, T>(&self, f: F) -> Result<T, EasyRemoteError>
    where
        F: FnOnce(&mut Connection) -> Result<T, DbError> + Send + 'static,
        T: Send + 'static,
    {
        self.call(f).await.map_err(DbError::into_domain)
    }

    /// Verify the connection still answers.
    pub async fn ping(&self) -> Result<(), EasyRemoteError> {
        self.call_domain(|conn| {
            conn.query_row("SELECT 1", [], |row| row.get::<_, i64>(0))?;
            Ok(())
        })
        .await
    }
}

fn map_open_error(err: rusqlite::Error) -> EasyRemoteError {
    EasyRemoteError::new(ErrorCode::InternalStorage, "cannot open database")
        .with_detail(err.to_string())
}

/// Current schema version. Bump together with a new migration statement.
const SCHEMA_VERSION: i64 = 1;

const MIGRATION_V1: &str = r#"
CREATE TABLE IF NOT EXISTS users (
    id            TEXT PRIMARY KEY,
    email         TEXT NOT NULL UNIQUE,
    display_name  TEXT NOT NULL,
    password_hash TEXT NOT NULL,
    created_at    INTEGER NOT NULL
);

CREATE TABLE IF NOT EXISTS devices (
    id           TEXT PRIMARY KEY,
    user_id      TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
    name         TEXT NOT NULL,
    platform     TEXT NOT NULL,
    app_version  TEXT NOT NULL,
    os_version   TEXT NOT NULL,
    public_key   TEXT NOT NULL,
    fingerprint  TEXT NOT NULL,
    capabilities TEXT NOT NULL,
    token_hash   TEXT NOT NULL UNIQUE,
    trusted      INTEGER NOT NULL DEFAULT 0,
    revoked      INTEGER NOT NULL DEFAULT 0,
    last_seen    INTEGER NOT NULL,
    created_at   INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_devices_user ON devices(user_id);

CREATE TABLE IF NOT EXISTS pairings (
    id         TEXT PRIMARY KEY,
    user_id    TEXT NOT NULL,
    device_id  TEXT NOT NULL,
    code_hash  TEXT NOT NULL,
    attempts   INTEGER NOT NULL DEFAULT 0,
    confirmed  INTEGER NOT NULL DEFAULT 0,
    created_at INTEGER NOT NULL,
    expires_at INTEGER NOT NULL
);
CREATE INDEX IF NOT EXISTS idx_pairings_device ON pairings(device_id);

CREATE TABLE IF NOT EXISTS sessions (
    id                   TEXT PRIMARY KEY,
    host_device_id       TEXT NOT NULL,
    controller_device_id TEXT NOT NULL,
    controller_name      TEXT NOT NULL,
    state                TEXT NOT NULL,
    mode                 TEXT NOT NULL,
    permissions          INTEGER NOT NULL,
    reason               TEXT,
    ticket               TEXT,
    relay_json           TEXT,
    created_at           INTEGER NOT NULL,
    expires_at           INTEGER NOT NULL,
    approved_at          INTEGER,
    ended_at             INTEGER
);
CREATE INDEX IF NOT EXISTS idx_sessions_host ON sessions(host_device_id);
CREATE INDEX IF NOT EXISTS idx_sessions_controller ON sessions(controller_device_id);
CREATE INDEX IF NOT EXISTS idx_sessions_expires ON sessions(expires_at);

CREATE TABLE IF NOT EXISTS candidates (
    id         INTEGER PRIMARY KEY AUTOINCREMENT,
    session_id TEXT NOT NULL,
    device_id  TEXT NOT NULL,
    generation INTEGER NOT NULL,
    payload    TEXT NOT NULL,
    created_at INTEGER NOT NULL,
    UNIQUE(session_id, device_id, generation)
);
CREATE INDEX IF NOT EXISTS idx_candidates_session ON candidates(session_id);

CREATE TABLE IF NOT EXISTS refresh_tokens (
    jti        TEXT PRIMARY KEY,
    user_id    TEXT NOT NULL,
    family_id  TEXT NOT NULL,
    token_hash TEXT NOT NULL,
    issued_at  INTEGER NOT NULL,
    expires_at INTEGER NOT NULL,
    used_at    INTEGER,
    revoked    INTEGER NOT NULL DEFAULT 0
);
CREATE INDEX IF NOT EXISTS idx_refresh_user ON refresh_tokens(user_id);
CREATE INDEX IF NOT EXISTS idx_refresh_family ON refresh_tokens(family_id);

CREATE TABLE IF NOT EXISTS audit_log (
    id              INTEGER PRIMARY KEY AUTOINCREMENT,
    at              INTEGER NOT NULL,
    action          TEXT NOT NULL,
    actor_user_id   TEXT,
    actor_device_id TEXT,
    target          TEXT,
    detail          TEXT,
    remote_addr     TEXT
);
CREATE INDEX IF NOT EXISTS idx_audit_at ON audit_log(at);
"#;

/// Apply migrations idempotently.
pub fn migrate(conn: &mut Connection) -> Result<(), EasyRemoteError> {
    let version: i64 = conn
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .map_err(|err| {
            EasyRemoteError::new(ErrorCode::InternalStorage, "cannot read schema version")
                .with_detail(err.to_string())
        })?;
    if version < SCHEMA_VERSION {
        let tx = conn.transaction().map_err(|err| {
            EasyRemoteError::new(ErrorCode::InternalStorage, "cannot start migration")
                .with_detail(err.to_string())
        })?;
        tx.execute_batch(MIGRATION_V1).map_err(|err| {
            EasyRemoteError::new(ErrorCode::InternalStorage, "schema migration failed")
                .with_detail(err.to_string())
        })?;
        tx.pragma_update(None, "user_version", SCHEMA_VERSION)
            .map_err(|err| {
                EasyRemoteError::new(ErrorCode::InternalStorage, "cannot record schema version")
                    .with_detail(err.to_string())
            })?;
        tx.commit().map_err(|err| {
            EasyRemoteError::new(ErrorCode::InternalStorage, "cannot commit migration")
                .with_detail(err.to_string())
        })?;
    }
    Ok(())
}

fn parse_id<T>(raw: String, column: usize) -> rusqlite::Result<T>
where
    T: FromStr,
    T::Err: std::error::Error + Send + Sync + 'static,
{
    raw.parse::<T>()
        .map_err(|err| rusqlite::Error::FromSqlConversionFailure(column, Type::Text, Box::new(err)))
}

fn is_unique_violation(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(inner, _) if inner.code == rusqlite::ErrorCode::ConstraintViolation
    )
}

// ---------------------------------------------------------------------------
// Records
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UserRecord {
    pub id: UserId,
    pub email: String,
    pub display_name: String,
    pub password_hash: String,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct DeviceRecord {
    pub id: DeviceId,
    pub user_id: UserId,
    pub name: String,
    pub platform: String,
    pub app_version: String,
    pub os_version: String,
    pub public_key: String,
    pub fingerprint: String,
    pub capabilities: String,
    pub token_hash: String,
    pub trusted: bool,
    pub revoked: bool,
    pub last_seen: i64,
    pub created_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PairingRecord {
    pub id: PairingId,
    pub user_id: UserId,
    pub device_id: DeviceId,
    pub code_hash: String,
    pub attempts: u32,
    pub confirmed: bool,
    pub created_at: i64,
    pub expires_at: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionRecord {
    pub id: SessionId,
    pub host_device_id: DeviceId,
    pub controller_device_id: DeviceId,
    pub controller_name: String,
    pub state: String,
    pub mode: String,
    pub permissions: u8,
    pub reason: Option<String>,
    pub ticket: Option<String>,
    pub relay_json: Option<String>,
    pub created_at: i64,
    pub expires_at: i64,
    pub approved_at: Option<i64>,
    pub ended_at: Option<i64>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CandidateRecord {
    pub device_id: DeviceId,
    pub generation: u32,
    pub payload: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RefreshRecord {
    pub jti: String,
    pub user_id: UserId,
    pub family_id: String,
    pub token_hash: String,
    pub issued_at: i64,
    pub expires_at: i64,
    pub used_at: Option<i64>,
    pub revoked: bool,
}

#[derive(Debug, Clone, Default)]
pub struct AuditEntry {
    pub at: i64,
    pub action: String,
    pub actor_user_id: Option<UserId>,
    pub actor_device_id: Option<DeviceId>,
    pub target: Option<String>,
    pub detail: Option<String>,
    pub remote_addr: Option<String>,
}

// ---------------------------------------------------------------------------
// Users
// ---------------------------------------------------------------------------

fn user_from_row(row: &Row<'_>) -> rusqlite::Result<UserRecord> {
    Ok(UserRecord {
        id: parse_id(row.get(0)?, 0)?,
        email: row.get(1)?,
        display_name: row.get(2)?,
        password_hash: row.get(3)?,
        created_at: row.get(4)?,
    })
}

pub fn insert_user(conn: &Connection, user: &UserRecord) -> Result<(), DbError> {
    let result = conn.execute(
        "INSERT INTO users (id, email, display_name, password_hash, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            user.id.to_string(),
            user.email,
            user.display_name,
            user.password_hash,
            user.created_at
        ],
    );
    match result {
        Ok(_) => Ok(()),
        Err(err) if is_unique_violation(&err) => Err(DbError::Domain(EasyRemoteError::new(
            ErrorCode::AuthEmailTaken,
            "email is already registered",
        ))),
        Err(err) => Err(err.into()),
    }
}

pub fn find_user_by_email(conn: &Connection, email: &str) -> Result<Option<UserRecord>, DbError> {
    Ok(conn
        .query_row(
            "SELECT id, email, display_name, password_hash, created_at FROM users WHERE email = ?1",
            params![email],
            user_from_row,
        )
        .optional()?)
}

pub fn find_user_by_id(conn: &Connection, id: UserId) -> Result<Option<UserRecord>, DbError> {
    Ok(conn
        .query_row(
            "SELECT id, email, display_name, password_hash, created_at FROM users WHERE id = ?1",
            params![id.to_string()],
            user_from_row,
        )
        .optional()?)
}

// ---------------------------------------------------------------------------
// Devices
// ---------------------------------------------------------------------------

fn device_from_row(row: &Row<'_>) -> rusqlite::Result<DeviceRecord> {
    Ok(DeviceRecord {
        id: parse_id(row.get(0)?, 0)?,
        user_id: parse_id(row.get(1)?, 1)?,
        name: row.get(2)?,
        platform: row.get(3)?,
        app_version: row.get(4)?,
        os_version: row.get(5)?,
        public_key: row.get(6)?,
        fingerprint: row.get(7)?,
        capabilities: row.get(8)?,
        token_hash: row.get(9)?,
        trusted: row.get::<_, i64>(10)? != 0,
        revoked: row.get::<_, i64>(11)? != 0,
        last_seen: row.get(12)?,
        created_at: row.get(13)?,
    })
}

const DEVICE_COLUMNS: &str = "id, user_id, name, platform, app_version, os_version, public_key, fingerprint, capabilities, token_hash, trusted, revoked, last_seen, created_at";

pub fn insert_device(conn: &Connection, device: &DeviceRecord) -> Result<(), DbError> {
    conn.execute(
        "INSERT INTO devices (id, user_id, name, platform, app_version, os_version,
             public_key, fingerprint, capabilities, token_hash, trusted, revoked, last_seen, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![
            device.id.to_string(),
            device.user_id.to_string(),
            device.name,
            device.platform,
            device.app_version,
            device.os_version,
            device.public_key,
            device.fingerprint,
            device.capabilities,
            device.token_hash,
            device.trusted as i64,
            device.revoked as i64,
            device.last_seen,
            device.created_at
        ],
    )?;
    Ok(())
}

pub fn find_device(conn: &Connection, id: DeviceId) -> Result<Option<DeviceRecord>, DbError> {
    let sql = format!("SELECT {DEVICE_COLUMNS} FROM devices WHERE id = ?1");
    Ok(conn
        .query_row(&sql, params![id.to_string()], device_from_row)
        .optional()?)
}

pub fn find_device_by_token_hash(
    conn: &Connection,
    token_hash: &str,
) -> Result<Option<DeviceRecord>, DbError> {
    let sql = format!("SELECT {DEVICE_COLUMNS} FROM devices WHERE token_hash = ?1");
    Ok(conn
        .query_row(&sql, params![token_hash], device_from_row)
        .optional()?)
}

pub fn list_devices(conn: &Connection, user_id: UserId) -> Result<Vec<DeviceRecord>, DbError> {
    let sql =
        format!("SELECT {DEVICE_COLUMNS} FROM devices WHERE user_id = ?1 ORDER BY created_at ASC");
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![user_id.to_string()], device_from_row)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

pub fn touch_device(conn: &Connection, id: DeviceId, now_ms: i64) -> Result<(), DbError> {
    conn.execute(
        "UPDATE devices SET last_seen = ?2 WHERE id = ?1",
        params![id.to_string(), now_ms],
    )?;
    Ok(())
}

pub fn update_device(
    conn: &Connection,
    id: DeviceId,
    name: Option<&str>,
    trusted: Option<bool>,
) -> Result<Option<DeviceRecord>, DbError> {
    if let Some(name) = name {
        conn.execute(
            "UPDATE devices SET name = ?2 WHERE id = ?1",
            params![id.to_string(), name],
        )?;
    }
    if let Some(trusted) = trusted {
        conn.execute(
            "UPDATE devices SET trusted = ?2 WHERE id = ?1",
            params![id.to_string(), trusted as i64],
        )?;
    }
    find_device(conn, id)
}

/// Mark a device as revoked. The row stays so the audit trail and the device
/// list keep showing what happened; every token check now fails with ER-2003.
pub fn revoke_device(conn: &Connection, id: DeviceId, now_ms: i64) -> Result<usize, DbError> {
    let changed = conn.execute(
        "UPDATE devices SET revoked = 1, last_seen = ?2 WHERE id = ?1 AND revoked = 0",
        rusqlite::params![id.to_string(), now_ms],
    )?;
    Ok(changed)
}

pub fn delete_device(conn: &Connection, id: DeviceId) -> Result<usize, DbError> {
    Ok(conn.execute("DELETE FROM devices WHERE id = ?1", params![id.to_string()])?)
}

// ---------------------------------------------------------------------------
// Pairings
// ---------------------------------------------------------------------------

fn pairing_from_row(row: &Row<'_>) -> rusqlite::Result<PairingRecord> {
    Ok(PairingRecord {
        id: parse_id(row.get(0)?, 0)?,
        user_id: parse_id(row.get(1)?, 1)?,
        device_id: parse_id(row.get(2)?, 2)?,
        code_hash: row.get(3)?,
        attempts: row.get::<_, i64>(4)? as u32,
        confirmed: row.get::<_, i64>(5)? != 0,
        created_at: row.get(6)?,
        expires_at: row.get(7)?,
    })
}

pub fn insert_pairing(conn: &Connection, pairing: &PairingRecord) -> Result<(), DbError> {
    conn.execute(
        "INSERT INTO pairings (id, user_id, device_id, code_hash, attempts, confirmed, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            pairing.id.to_string(),
            pairing.user_id.to_string(),
            pairing.device_id.to_string(),
            pairing.code_hash,
            pairing.attempts as i64,
            pairing.confirmed as i64,
            pairing.created_at,
            pairing.expires_at
        ],
    )?;
    Ok(())
}

pub fn find_pairing(conn: &Connection, id: PairingId) -> Result<Option<PairingRecord>, DbError> {
    Ok(conn
        .query_row(
            "SELECT id, user_id, device_id, code_hash, attempts, confirmed, created_at, expires_at
             FROM pairings WHERE id = ?1",
            params![id.to_string()],
            pairing_from_row,
        )
        .optional()?)
}

pub fn bump_pairing_attempt(conn: &Connection, id: PairingId) -> Result<u32, DbError> {
    let attempts: i64 = conn.query_row(
        "UPDATE pairings SET attempts = attempts + 1 WHERE id = ?1 RETURNING attempts",
        params![id.to_string()],
        |row| row.get(0),
    )?;
    Ok(attempts as u32)
}

pub fn confirm_pairing(conn: &Connection, id: PairingId) -> Result<(), DbError> {
    conn.execute(
        "UPDATE pairings SET confirmed = 1 WHERE id = ?1",
        params![id.to_string()],
    )?;
    Ok(())
}

pub fn prune_pairings(conn: &Connection, now_ms: i64) -> Result<usize, DbError> {
    Ok(conn.execute(
        "DELETE FROM pairings WHERE expires_at < ?1",
        params![now_ms],
    )?)
}

// ---------------------------------------------------------------------------
// Sessions
// ---------------------------------------------------------------------------

const SESSION_COLUMNS: &str =
    "id, host_device_id, controller_device_id, controller_name, state, mode,
    permissions, reason, ticket, relay_json, created_at, expires_at, approved_at, ended_at";

fn session_from_row(row: &Row<'_>) -> rusqlite::Result<SessionRecord> {
    Ok(SessionRecord {
        id: parse_id(row.get(0)?, 0)?,
        host_device_id: parse_id(row.get(1)?, 1)?,
        controller_device_id: parse_id(row.get(2)?, 2)?,
        controller_name: row.get(3)?,
        state: row.get(4)?,
        mode: row.get(5)?,
        permissions: row.get::<_, i64>(6)? as u8,
        reason: row.get(7)?,
        ticket: row.get(8)?,
        relay_json: row.get(9)?,
        created_at: row.get(10)?,
        expires_at: row.get(11)?,
        approved_at: row.get(12)?,
        ended_at: row.get(13)?,
    })
}

pub fn insert_session(conn: &Connection, session: &SessionRecord) -> Result<(), DbError> {
    conn.execute(
        "INSERT INTO sessions (id, host_device_id, controller_device_id, controller_name, state,
             mode, permissions, reason, ticket, relay_json, created_at, expires_at, approved_at, ended_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
        params![
            session.id.to_string(),
            session.host_device_id.to_string(),
            session.controller_device_id.to_string(),
            session.controller_name,
            session.state,
            session.mode,
            session.permissions as i64,
            session.reason,
            session.ticket,
            session.relay_json,
            session.created_at,
            session.expires_at,
            session.approved_at,
            session.ended_at
        ],
    )?;
    Ok(())
}

pub fn save_session(conn: &Connection, session: &SessionRecord) -> Result<(), DbError> {
    conn.execute(
        "UPDATE sessions SET state = ?2, ticket = ?3, relay_json = ?4, approved_at = ?5, ended_at = ?6
         WHERE id = ?1",
        params![
            session.id.to_string(),
            session.state,
            session.ticket,
            session.relay_json,
            session.approved_at,
            session.ended_at
        ],
    )?;
    Ok(())
}

pub fn find_session(conn: &Connection, id: SessionId) -> Result<Option<SessionRecord>, DbError> {
    let sql = format!("SELECT {SESSION_COLUMNS} FROM sessions WHERE id = ?1");
    Ok(conn
        .query_row(&sql, params![id.to_string()], session_from_row)
        .optional()?)
}

pub fn list_sessions_for_user(
    conn: &Connection,
    user_id: UserId,
) -> Result<Vec<SessionRecord>, DbError> {
    let sql = format!(
        "SELECT s.id, s.host_device_id, s.controller_device_id, s.controller_name, s.state, s.mode,
                s.permissions, s.reason, s.ticket, s.relay_json, s.created_at, s.expires_at,
                s.approved_at, s.ended_at
         FROM sessions s JOIN devices d ON d.id = s.host_device_id
         WHERE d.user_id = ?1 ORDER BY s.created_at DESC LIMIT 200"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![user_id.to_string()], session_from_row)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

/// Sessions that are past their expiry but still marked pending/approved.
pub fn list_expired_sessions(
    conn: &Connection,
    now_ms: i64,
) -> Result<Vec<SessionRecord>, DbError> {
    let sql = format!(
        "SELECT {SESSION_COLUMNS} FROM sessions
         WHERE expires_at <= ?1 AND state IN ('pending', 'approved', 'active')"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(params![now_ms], session_from_row)?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Candidates
// ---------------------------------------------------------------------------

pub fn upsert_candidates(
    conn: &Connection,
    session_id: SessionId,
    device_id: DeviceId,
    generation: u32,
    payload: &str,
    now_ms: i64,
) -> Result<(), DbError> {
    conn.execute(
        "INSERT INTO candidates (session_id, device_id, generation, payload, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(session_id, device_id, generation)
         DO UPDATE SET payload = excluded.payload, created_at = excluded.created_at",
        params![
            session_id.to_string(),
            device_id.to_string(),
            generation as i64,
            payload,
            now_ms
        ],
    )?;
    Ok(())
}

/// Next generation number for a device's candidate submissions.
pub fn next_candidate_generation(
    conn: &Connection,
    session_id: SessionId,
    device_id: DeviceId,
) -> Result<u32, DbError> {
    let current: Option<i64> = conn.query_row(
        "SELECT MAX(generation) FROM candidates WHERE session_id = ?1 AND device_id = ?2",
        params![session_id.to_string(), device_id.to_string()],
        |row| row.get(0),
    )?;
    Ok(current.unwrap_or(0) as u32 + 1)
}

pub fn list_candidates(
    conn: &Connection,
    session_id: SessionId,
) -> Result<Vec<CandidateRecord>, DbError> {
    let mut stmt = conn.prepare(
        "SELECT device_id, generation, payload FROM candidates WHERE session_id = ?1 ORDER BY id ASC",
    )?;
    let rows = stmt.query_map(params![session_id.to_string()], |row| {
        Ok(CandidateRecord {
            device_id: parse_id(row.get(0)?, 0)?,
            generation: row.get::<_, i64>(1)? as u32,
            payload: row.get(2)?,
        })
    })?;
    let mut out = Vec::new();
    for row in rows {
        out.push(row?);
    }
    Ok(out)
}

// ---------------------------------------------------------------------------
// Refresh tokens
// ---------------------------------------------------------------------------

fn refresh_from_row(row: &Row<'_>) -> rusqlite::Result<RefreshRecord> {
    Ok(RefreshRecord {
        jti: row.get(0)?,
        user_id: parse_id(row.get(1)?, 1)?,
        family_id: row.get(2)?,
        token_hash: row.get(3)?,
        issued_at: row.get(4)?,
        expires_at: row.get(5)?,
        used_at: row.get(6)?,
        revoked: row.get::<_, i64>(7)? != 0,
    })
}

pub fn insert_refresh(conn: &Connection, record: &RefreshRecord) -> Result<(), DbError> {
    conn.execute(
        "INSERT INTO refresh_tokens (jti, user_id, family_id, token_hash, issued_at, expires_at, used_at, revoked)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
        params![
            record.jti,
            record.user_id.to_string(),
            record.family_id,
            record.token_hash,
            record.issued_at,
            record.expires_at,
            record.used_at,
            record.revoked as i64
        ],
    )?;
    Ok(())
}

pub fn find_refresh(conn: &Connection, jti: &str) -> Result<Option<RefreshRecord>, DbError> {
    Ok(conn
        .query_row(
            "SELECT jti, user_id, family_id, token_hash, issued_at, expires_at, used_at, revoked
             FROM refresh_tokens WHERE jti = ?1",
            params![jti],
            refresh_from_row,
        )
        .optional()?)
}

/// Mark a refresh token as consumed; returns the number of rows changed so
/// callers can detect a concurrent rotation race.
pub fn mark_refresh_used(conn: &Connection, jti: &str, now_ms: i64) -> Result<usize, DbError> {
    Ok(conn.execute(
        "UPDATE refresh_tokens SET used_at = ?2 WHERE jti = ?1 AND used_at IS NULL",
        params![jti, now_ms],
    )?)
}

pub fn revoke_family(conn: &Connection, family_id: &str) -> Result<usize, DbError> {
    Ok(conn.execute(
        "UPDATE refresh_tokens SET revoked = 1 WHERE family_id = ?1",
        params![family_id],
    )?)
}

pub fn revoke_refresh(conn: &Connection, jti: &str) -> Result<usize, DbError> {
    Ok(conn.execute(
        "UPDATE refresh_tokens SET revoked = 1 WHERE jti = ?1",
        params![jti],
    )?)
}

pub fn revoke_user_refresh(conn: &Connection, user_id: UserId) -> Result<usize, DbError> {
    Ok(conn.execute(
        "UPDATE refresh_tokens SET revoked = 1 WHERE user_id = ?1",
        params![user_id.to_string()],
    )?)
}

pub fn prune_refresh_tokens(conn: &Connection, now_ms: i64) -> Result<usize, DbError> {
    Ok(conn.execute(
        "DELETE FROM refresh_tokens WHERE expires_at < ?1 OR (revoked = 1 AND used_at IS NOT NULL)",
        params![now_ms],
    )?)
}

// ---------------------------------------------------------------------------
// Audit
// ---------------------------------------------------------------------------

pub fn insert_audit(conn: &Connection, entry: &AuditEntry) -> Result<(), DbError> {
    conn.execute(
        "INSERT INTO audit_log (at, action, actor_user_id, actor_device_id, target, detail, remote_addr)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            entry.at,
            entry.action,
            entry.actor_user_id.map(|id| id.to_string()),
            entry.actor_device_id.map(|id| id.to_string()),
            entry.target,
            entry.detail,
            entry.remote_addr
        ],
    )?;
    Ok(())
}

pub fn count_audit(conn: &Connection, action: &str) -> Result<i64, DbError> {
    Ok(conn.query_row(
        "SELECT COUNT(*) FROM audit_log WHERE action = ?1",
        params![action],
        |row| row.get(0),
    )?)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::util::now_ms;

    fn sample_user() -> UserRecord {
        UserRecord {
            id: UserId::generate(),
            email: "a@example.com".into(),
            display_name: "Ada".into(),
            password_hash: "hash".into(),
            created_at: now_ms(),
        }
    }

    fn sample_device(user_id: UserId) -> DeviceRecord {
        DeviceRecord {
            id: DeviceId::generate(),
            user_id,
            name: "Mac".into(),
            platform: "macos".into(),
            app_version: "0.1.0".into(),
            os_version: "15".into(),
            public_key: "pk".into(),
            fingerprint: "abcd".into(),
            capabilities: "{}".into(),
            token_hash: format!("tok-{}", DeviceId::generate()),
            trusted: false,
            revoked: false,
            last_seen: 1,
            created_at: 1,
        }
    }

    #[test]
    fn migrations_are_idempotent() {
        let db = Db::open_in_memory().unwrap();
        let mut guard = db.lock().unwrap();
        migrate(&mut guard).unwrap();
        migrate(&mut guard).unwrap();
        let version: i64 = guard
            .query_row("PRAGMA user_version", [], |row| row.get(0))
            .unwrap();
        assert_eq!(version, SCHEMA_VERSION);
    }

    #[test]
    fn user_crud_and_unique_email() {
        let db = Db::open_in_memory().unwrap();
        let guard = db.lock().unwrap();
        let user = sample_user();
        insert_user(&guard, &user).unwrap();
        assert_eq!(
            find_user_by_email(&guard, "a@example.com")
                .unwrap()
                .unwrap(),
            user
        );
        assert_eq!(find_user_by_id(&guard, user.id).unwrap().unwrap(), user);
        let mut dup = user.clone();
        dup.id = UserId::generate();
        let err = insert_user(&guard, &dup).unwrap_err();
        assert_eq!(err.into_domain().code, ErrorCode::AuthEmailTaken);
        assert!(find_user_by_id(&guard, UserId::generate())
            .unwrap()
            .is_none());
    }

    #[test]
    fn device_lifecycle() {
        let db = Db::open_in_memory().unwrap();
        let guard = db.lock().unwrap();
        let user = sample_user();
        insert_user(&guard, &user).unwrap();
        let mut device = sample_device(user.id);
        insert_device(&guard, &device).unwrap();
        assert_eq!(list_devices(&guard, user.id).unwrap().len(), 1);
        assert_eq!(
            find_device_by_token_hash(&guard, &device.token_hash)
                .unwrap()
                .unwrap()
                .id,
            device.id
        );
        let updated = update_device(&guard, device.id, Some("Renamed"), Some(true))
            .unwrap()
            .unwrap();
        assert_eq!(updated.name, "Renamed");
        assert!(updated.trusted);
        touch_device(&guard, device.id, 42).unwrap();
        assert_eq!(
            find_device(&guard, device.id).unwrap().unwrap().last_seen,
            42
        );
        assert_eq!(delete_device(&guard, device.id).unwrap(), 1);
        assert!(find_device(&guard, device.id).unwrap().is_none());
        device.trusted = true;
    }

    #[test]
    fn pairing_attempts_and_confirmation() {
        let db = Db::open_in_memory().unwrap();
        let guard = db.lock().unwrap();
        let user = sample_user();
        insert_user(&guard, &user).unwrap();
        let device = sample_device(user.id);
        insert_device(&guard, &device).unwrap();
        let pairing = PairingRecord {
            id: PairingId::generate(),
            user_id: user.id,
            device_id: device.id,
            code_hash: "hash".into(),
            attempts: 0,
            confirmed: false,
            created_at: 10,
            expires_at: 20,
        };
        insert_pairing(&guard, &pairing).unwrap();
        assert_eq!(find_pairing(&guard, pairing.id).unwrap().unwrap(), pairing);
        assert_eq!(bump_pairing_attempt(&guard, pairing.id).unwrap(), 1);
        assert_eq!(bump_pairing_attempt(&guard, pairing.id).unwrap(), 2);
        confirm_pairing(&guard, pairing.id).unwrap();
        assert!(find_pairing(&guard, pairing.id).unwrap().unwrap().confirmed);
        assert_eq!(prune_pairings(&guard, 21).unwrap(), 1);
    }

    #[test]
    fn session_candidates_and_refresh_queries() {
        let db = Db::open_in_memory().unwrap();
        let guard = db.lock().unwrap();
        let user = sample_user();
        insert_user(&guard, &user).unwrap();
        let host = sample_device(user.id);
        let controller = sample_device(user.id);
        insert_device(&guard, &host).unwrap();
        insert_device(&guard, &controller).unwrap();
        let session = SessionRecord {
            id: SessionId::generate(),
            host_device_id: host.id,
            controller_device_id: controller.id,
            controller_name: controller.name.clone(),
            state: "pending".into(),
            mode: "control".into(),
            permissions: 0b1111,
            reason: None,
            ticket: None,
            relay_json: None,
            created_at: 100,
            expires_at: 200,
            approved_at: None,
            ended_at: None,
        };
        insert_session(&guard, &session).unwrap();
        assert_eq!(find_session(&guard, session.id).unwrap().unwrap(), session);
        assert_eq!(list_sessions_for_user(&guard, user.id).unwrap().len(), 1);
        assert_eq!(list_expired_sessions(&guard, 201).unwrap().len(), 1);
        let mut updated = session.clone();
        updated.state = "approved".into();
        updated.ticket = Some("ticket".into());
        save_session(&guard, &updated).unwrap();
        assert_eq!(
            find_session(&guard, session.id).unwrap().unwrap().state,
            "approved"
        );
        upsert_candidates(&guard, session.id, host.id, 1, r#"[{"kind":"host"}]"#, 5).unwrap();
        upsert_candidates(&guard, session.id, host.id, 1, r#"[{"kind":"srflx"}]"#, 6).unwrap();
        let candidates = list_candidates(&guard, session.id).unwrap();
        assert_eq!(candidates.len(), 1);
        assert!(candidates[0].payload.contains("srflx"));

        let refresh = RefreshRecord {
            jti: "j1".into(),
            user_id: user.id,
            family_id: "f1".into(),
            token_hash: "h1".into(),
            issued_at: 1,
            expires_at: 100,
            used_at: None,
            revoked: false,
        };
        insert_refresh(&guard, &refresh).unwrap();
        assert_eq!(mark_refresh_used(&guard, "j1", 5).unwrap(), 1);
        assert_eq!(mark_refresh_used(&guard, "j1", 6).unwrap(), 0);
        assert!(find_refresh(&guard, "j1")
            .unwrap()
            .unwrap()
            .used_at
            .is_some());
        assert_eq!(revoke_family(&guard, "f1").unwrap(), 1);
        assert!(find_refresh(&guard, "j1").unwrap().unwrap().revoked);
        assert_eq!(prune_refresh_tokens(&guard, 101).unwrap(), 1);
        let mut entry = AuditEntry::default();
        entry.at = 1;
        entry.action = "session.create".into();
        insert_audit(&guard, &entry).unwrap();
        assert_eq!(count_audit(&guard, "session.create").unwrap(), 1);
    }

    #[tokio::test]
    async fn async_call_runs_on_blocking_pool() {
        let db = Db::open_in_memory().unwrap();
        db.call_domain(|conn| {
            conn.execute("INSERT INTO audit_log (at, action) VALUES (1, 'test')", [])?;
            Ok(())
        })
        .await
        .unwrap();
        let count: i64 = db
            .call_domain(|conn| {
                Ok(conn.query_row("SELECT COUNT(*) FROM audit_log", [], |r| r.get(0))?)
            })
            .await
            .unwrap();
        assert_eq!(count, 1);
        db.ping().await.unwrap();
    }
}
