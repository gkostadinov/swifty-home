//! Wall displays: a screen on the wall that cannot hold a passkey or a cookie, and
//! still reads and controls the house as a family member would.
//!
//! The owner runs `display.pair`, a critical action, which makes a short code that
//! works once, for [`PAIRING_TTL_MS`]. The display sends the code to
//! `POST /api/v1/auth/display/exchange` and gets a long-lived bearer token back,
//! once. From then on it sends `Authorization: Bearer <token>`.
//!
//! Only hashes are stored: of the code and of the token. Each display acts as its
//! own family-role person, never as the owner, and has one stable session
//! reference, so prepared actions, runs and the audit log name it like a session.
//! A display never expires on its own; the owner revokes it. What a display may
//! reach is limited in `http::guards`, and it can never run a critical action.

use std::collections::VecDeque;
use std::sync::{Mutex, PoisonError};

use axum::http::StatusCode;
use rusqlite::{params, Connection, OptionalExtension};
use serde::Serialize;
use utoipa::ToSchema;

use crate::crypto::{random_bytes, random_id, random_token, sha256_hex};
use crate::error::ApiError;
use crate::policy::Role;
use crate::sessions::{Person, Session};

/// How long a pairing code can wait to be exchanged.
pub const PAIRING_TTL_MS: i64 = 10 * 60_000;
/// How many displays may be paired and not revoked at once.
pub const MAX_DISPLAYS: i64 = 16;
/// What every display token starts with, so a leaked one is easy to recognise.
pub const TOKEN_PREFIX: &str = "swd_";
/// How many exchanges the hub answers in a minute, right or wrong, from anyone.
pub const EXCHANGES_PER_MINUTE: usize = 10;
/// `last_used_at` is written at most this often, so a display polling every few
/// seconds does not write the database on every request.
pub const LAST_USED_STEP_MS: i64 = 60_000;
/// The characters of a pairing code: no 0/O, 1/I/L or U, so it reads back from a
/// screen without doubt. A code is [`CODE_LEN`] of them, about 39 bits.
const CODE_ALPHABET: &[u8] = b"ABCDEFGHJKMNPQRSTVWXYZ23456789";
const CODE_LEN: usize = 8;
const MINUTE_MS: i64 = 60_000;

/// A paired display, as the owner's list shows it. Never the token.
#[derive(Debug, Clone, Serialize, ToSchema)]
pub struct DisplayView {
    pub id: String,
    pub name: String,
    /// The person id it acts as: its own, with the family role.
    pub user_id: String,
    pub created_at: i64,
    /// Who paired it.
    pub created_by: String,
    /// Within a minute.
    pub last_used_at: Option<i64>,
    pub revoked_at: Option<i64>,
}

/// A display that may act now.
#[derive(Debug, Clone)]
pub struct Display {
    pub id: String,
    pub name: String,
    pub session_ref: String,
    pub user_id: String,
    pub created_at: i64,
    pub last_used_at: i64,
}

impl Display {
    /// The session it acts through. It has no expiry of its own: `expires_at` and
    /// `idle_expires_at` are 0, and revoking is what ends it.
    pub fn session(&self) -> Session {
        Session {
            session_ref: self.session_ref.clone(),
            credential_id: self.id.clone(),
            device: self.name.clone(),
            person: Person { user_id: self.user_id.clone(), user_name: self.name.clone(), role: Role::Family },
            created_at: self.created_at,
            last_seen_at: self.last_used_at,
            expires_at: 0,
            idle_expires_at: 0,
            locked: false,
        }
    }
}

/// What a bearer token names.
#[derive(Debug, Clone)]
pub enum Lookup {
    Active(Display),
    /// No such display, or one that was revoked. The text is safe to return.
    Absent(&'static str),
}

/// A new pairing code, formatted for a person to read, and when it stops working.
#[derive(Debug, Clone)]
pub struct Pairing {
    pub code: String,
    pub expires_at: i64,
}

fn invalid_code() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "invalid_code", "That pairing code is not valid.")
}

/// A fresh code, as `ABCD-EFGH`.
fn new_code() -> String {
    let mut code = String::with_capacity(CODE_LEN + 1);
    // Rejection sampling keeps every character equally likely.
    let limit = (256 / CODE_ALPHABET.len() * CODE_ALPHABET.len()) as u8;
    while code.len() < CODE_LEN + 1 {
        for byte in random_bytes::<16>() {
            if code.len() == CODE_LEN + 1 {
                break;
            }
            if byte >= limit {
                continue;
            }
            if code.len() == CODE_LEN / 2 {
                code.push('-');
            }
            code.push(CODE_ALPHABET[byte as usize % CODE_ALPHABET.len()] as char);
        }
    }
    code
}

/// The code as it is hashed: capitals, without the dash or spaces a person may
/// type. Anything that cannot be a code is `None`.
pub fn normalize_code(text: &str) -> Option<String> {
    if text.len() > 32 {
        return None;
    }
    let code: String = text.chars().filter(|c| *c != '-' && *c != ' ').map(|c| c.to_ascii_uppercase()).collect();
    (code.len() == CODE_LEN && code.bytes().all(|b| CODE_ALPHABET.contains(&b))).then_some(code)
}

fn code_hash(normalized: &str) -> String {
    sha256_hex(format!("swifty-display-code\0{normalized}").as_bytes())
}

fn token_hash(token: &str) -> String {
    sha256_hex(token.as_bytes())
}

fn active_count(conn: &Connection) -> rusqlite::Result<i64> {
    conn.query_row("SELECT COUNT(*) FROM displays WHERE revoked_at IS NULL", [], |row| row.get(0))
}

/// Why no more displays can be paired now, if there is a reason.
pub fn pairing_refusal(conn: &Connection) -> rusqlite::Result<Option<ApiError>> {
    Ok((active_count(conn)? >= MAX_DISPLAYS).then(|| {
        ApiError::new(
            StatusCode::CONFLICT,
            "too_many_displays",
            format!("At most {MAX_DISPLAYS} displays can be paired. Revoke one first."),
        )
    }))
}

/// Makes a pairing code. The code exists only in this reply; its hash is stored.
pub fn create_pairing(conn: &Connection, now: i64, name: Option<&str>, created_by: &str) -> Result<Pairing, ApiError> {
    if let Some(error) = pairing_refusal(conn)? {
        return Err(error);
    }
    let code = new_code();
    let normalized = normalize_code(&code).ok_or_else(|| ApiError::internal("a made code did not normalise"))?;
    let expires_at = now + PAIRING_TTL_MS;
    conn.execute(
        "INSERT INTO display_pairings (id, code_hash, name, created_by, created_at, expires_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![random_id(), code_hash(&normalized), name, created_by, now, expires_at],
    )?;
    Ok(Pairing { code, expires_at })
}

/// Spends a pairing code and pairs the display: its own family-role person, and a
/// token that exists only in this reply. The update is the only thing that can
/// spend the code, so of any number of exchanges only one gets through. The name
/// the owner gave when pairing wins over the one the display sends.
pub fn exchange(conn: &Connection, now: i64, code: &str, name: Option<&str>) -> Result<(String, Display), ApiError> {
    let Some(normalized) = normalize_code(code) else {
        return Err(invalid_code());
    };
    let spent: Option<(String, Option<String>, String)> = conn
        .query_row(
            "UPDATE display_pairings SET used_at = ?1
             WHERE code_hash = ?2 AND used_at IS NULL AND expires_at > ?1
             RETURNING id, name, created_by",
            params![now, code_hash(&normalized)],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    let Some((pairing_id, owner_name, created_by)) = spent else {
        return Err(invalid_code());
    };
    if let Some(error) = pairing_refusal(conn)? {
        return Err(error);
    }
    let name = owner_name.or_else(|| name.map(str::to_string)).unwrap_or_else(|| "Wall display".to_string());
    let user_id = random_id();
    conn.execute(
        "INSERT INTO users (id, handle, name, role, created_at) VALUES (?1, ?2, ?3, 'family', ?4)",
        params![user_id, format!("display-{}", random_id()), name, now],
    )?;
    let token = format!("{TOKEN_PREFIX}{}", random_token());
    let display =
        Display { id: random_id(), name, session_ref: random_id(), user_id, created_at: now, last_used_at: now };
    conn.execute(
        "INSERT INTO displays (id, name, token_hash, session_ref, user_id, created_by, created_at, last_used_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?7)",
        params![display.id, display.name, token_hash(&token), display.session_ref, display.user_id, created_by, now],
    )?;
    conn.execute("UPDATE display_pairings SET display_id = ?1 WHERE id = ?2", params![display.id, pairing_id])?;
    Ok((token, display))
}

/// Resolves a bearer token. A revoked display, or one whose person was removed,
/// is absent. Using it is recorded in `last_used_at`, at most once a minute.
pub fn lookup(conn: &Connection, now: i64, token: &str) -> rusqlite::Result<Lookup> {
    if !token.starts_with(TOKEN_PREFIX) || token.len() > 128 {
        return Ok(Lookup::Absent("invalid_token"));
    }
    let row = conn
        .query_row(
            "SELECT d.id, d.name, d.session_ref, d.user_id, d.created_at, d.last_used_at, d.revoked_at, u.removed_at
             FROM displays d JOIN users u ON u.id = d.user_id WHERE d.token_hash = ?1",
            params![token_hash(token)],
            |row| {
                Ok((
                    Display {
                        id: row.get(0)?,
                        name: row.get(1)?,
                        session_ref: row.get(2)?,
                        user_id: row.get(3)?,
                        created_at: row.get(4)?,
                        last_used_at: row.get::<_, Option<i64>>(5)?.unwrap_or(0),
                    },
                    row.get::<_, Option<i64>>(6)?.or(row.get::<_, Option<i64>>(7)?),
                ))
            },
        )
        .optional()?;
    let Some((mut display, revoked_at)) = row else {
        return Ok(Lookup::Absent("invalid_token"));
    };
    if revoked_at.is_some() {
        return Ok(Lookup::Absent("display_revoked"));
    }
    if now - display.last_used_at >= LAST_USED_STEP_MS {
        conn.execute("UPDATE displays SET last_used_at = ?1 WHERE id = ?2", params![now, display.id])?;
        display.last_used_at = now;
    }
    Ok(Lookup::Active(display))
}

/// Every display, revoked ones included, newest first.
pub fn list(conn: &Connection) -> rusqlite::Result<Vec<DisplayView>> {
    let mut statement = conn.prepare(
        "SELECT id, name, user_id, created_at, created_by, last_used_at, revoked_at
         FROM displays ORDER BY created_at DESC, rowid DESC",
    )?;
    let rows = statement.query_map([], |row| {
        Ok(DisplayView {
            id: row.get(0)?,
            name: row.get(1)?,
            user_id: row.get(2)?,
            created_at: row.get(3)?,
            created_by: row.get(4)?,
            last_used_at: row.get(5)?,
            revoked_at: row.get(6)?,
        })
    })?;
    rows.collect()
}

/// Revokes a display: its token stops working, and so does its person. Returns
/// the display's name and its session reference, or `None` when there is no
/// such display that is not already revoked.
pub fn revoke(conn: &Connection, now: i64, id: &str) -> rusqlite::Result<Option<(String, String, String)>> {
    let revoked: Option<(String, String, String)> = conn
        .query_row(
            "UPDATE displays SET revoked_at = ?1 WHERE id = ?2 AND revoked_at IS NULL
             RETURNING name, session_ref, user_id",
            params![now, id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    if let Some((_, _, user_id)) = &revoked {
        conn.execute("UPDATE users SET removed_at = ?1 WHERE id = ?2 AND removed_at IS NULL", params![now, user_id])?;
        crate::sharing::forget_person(conn, user_id)?;
    }
    Ok(revoked)
}

/// Whether this credential reference is a display's.
pub fn is_display(conn: &Connection, credential_id: &str) -> rusqlite::Result<bool> {
    conn.query_row("SELECT EXISTS(SELECT 1 FROM displays WHERE id = ?1)", params![credential_id], |row| row.get(0))
}

/// Counts exchanges, right or wrong, over the last minute, from anyone. A code has
/// about 39 bits and lives ten minutes, so at this rate guessing one is hopeless.
#[derive(Debug, Default)]
pub struct ExchangeLimiter {
    recent: Mutex<VecDeque<i64>>,
}

impl ExchangeLimiter {
    /// Whether one more exchange may be tried now. Counts it if so.
    pub fn admit(&self, now: i64) -> bool {
        let mut recent = self.recent.lock().unwrap_or_else(PoisonError::into_inner);
        while recent.front().is_some_and(|at| *at <= now - MINUTE_MS) {
            recent.pop_front();
        }
        if recent.len() >= EXCHANGES_PER_MINUTE {
            return false;
        }
        recent.push_back(now);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn codes_are_eight_unambiguous_characters_with_a_dash() {
        for _ in 0..200 {
            let code = new_code();
            assert_eq!(code.len(), 9, "{code}");
            assert_eq!(&code[4..5], "-");
            assert!(code.chars().filter(|c| *c != '-').all(|c| CODE_ALPHABET.contains(&(c as u8))), "{code}");
            assert_eq!(normalize_code(&code).unwrap().len(), 8);
        }
    }

    #[test]
    fn a_code_is_read_back_however_it_was_typed() {
        assert_eq!(normalize_code("abcd-efgh").as_deref(), Some("ABCDEFGH"));
        assert_eq!(normalize_code(" ABCD EFGH ").as_deref(), Some("ABCDEFGH"));
        for wrong in ["", "ABCD-EFG", "ABCD-EFGHJ", "ABCD-EFG0", "ABCD-EFGI", "ÄBCD-EFGH", &"A".repeat(40)] {
            assert_eq!(normalize_code(wrong), None, "{wrong}");
        }
    }

    #[test]
    fn the_limiter_admits_a_few_a_minute() {
        let limiter = ExchangeLimiter::default();
        for _ in 0..EXCHANGES_PER_MINUTE {
            assert!(limiter.admit(1_000));
        }
        assert!(!limiter.admit(30_000));
        assert!(limiter.admit(61_000), "a minute later");
    }
}
