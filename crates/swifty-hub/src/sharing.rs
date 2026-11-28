//! What the owner shares of each device with everyone else in the house.
//!
//! Each device is [`Sharing::Hidden`], [`Sharing::See`] or [`Sharing::Control`] for
//! everyone but the owner: family members and wall displays alike, since a display
//! acts as a family member of its own and whatever it can do, anyone standing in
//! front of it can do. Without a choice of the owner's, a device keeps its class's
//! default: lights, music, TV, pets and the camera are controlled, everything else
//! hidden, exactly as before there was a setting. Only a level that differs from
//! that default is stored, in `device_sharing`, by target, like names and notes, so
//! it survives the device being removed and found again.
//!
//! On top of that the owner may give one person a level of their own for a device:
//! a family member, or one wall display (each display is a person of its own, so a
//! board's "Mosaico · Partner" and "Mosaico · Guest" can differ). That level wins
//! over the device's for that person only, wider or narrower, and is kept in
//! `person_sharing` until the owner sets it back to "same as everyone" or the person
//! is removed (a display revoked). Everyone without one follows the device's level.
//!
//! A person's own level can also be [`Sharing::Full`]: control, and the actions the
//! device's integration added that need no passkey (a plugin's own action needs the
//! passkey unless the owner chose a tap for it on that integration, see
//! [`taps_by_instance`]). Everyone's level is never full.
//!
//! The device index carries both and `policy` reads them there, so the device list,
//! the state, the catalog, events and every action route agree.

use std::collections::BTreeMap;

use rusqlite::{params, Connection, OptionalExtension};
use serde::{Deserialize, Serialize};
use swifty_plugin_api::{Audience, DeviceClass};

/// How far a device is shared with everyone who is not the owner: family members
/// and wall displays.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum Sharing {
    /// Not listed and not read. Anything that names it is refused as owner-only.
    Hidden,
    /// Listed and read, and nothing on it runs.
    See,
    /// Listed, read, and its actions run: every action the catalog itself has for
    /// it that does not need a passkey step-up. An action a plugin added stays the
    /// owner's.
    Control,
    /// Control, and also the actions its integration's plugin added that need no
    /// passkey (each still confirmed with a tap, when its tier asks for one). Only a
    /// person's own level can be full, never everyone's: the owner picks who.
    Full,
}

impl Sharing {
    pub fn name(self) -> &'static str {
        match self {
            Sharing::Hidden => "hidden",
            Sharing::See => "see",
            Sharing::Control => "control",
            Sharing::Full => "full",
        }
    }

    /// A stored level. Anything else is `None`.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "hidden" => Some(Sharing::Hidden),
            "see" => Some(Sharing::See),
            "control" => Some(Sharing::Control),
            "full" => Some(Sharing::Full),
            _ => None,
        }
    }

    /// What a device of this class is shared as until the owner chooses: what the
    /// family could always do with it.
    pub fn default_for(class: DeviceClass) -> Self {
        match class.default_audience() {
            Audience::Family => Sharing::Control,
            Audience::Owner => Sharing::Hidden,
        }
    }

    /// Who sees a device shared this far.
    pub fn audience(self) -> Audience {
        match self {
            Sharing::Hidden => Audience::Owner,
            Sharing::See | Sharing::Control | Sharing::Full => Audience::Family,
        }
    }
}

/// Every device the owner chose a level for, by target.
pub fn all(conn: &Connection) -> rusqlite::Result<BTreeMap<String, Sharing>> {
    let mut statement = conn.prepare("SELECT target, level FROM device_sharing ORDER BY target ASC")?;
    let rows = statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
    let mut out = BTreeMap::new();
    for row in rows {
        let (target, level) = row?;
        match Sharing::parse(&level) {
            Some(level) => {
                out.insert(target, level);
            }
            None => tracing::warn!(device = %target, %level, "a stored sharing level this build does not know"),
        }
    }
    Ok(out)
}

/// Shares a device this far, and says what is stored now. A level equal to the
/// class's `default`, or none, removes the owner's choice, so the device follows
/// the default again. Without a default (a target with no device yet, named in a
/// site file) the level is kept as it is given.
pub fn set(
    conn: &Connection,
    target: &str,
    level: Option<Sharing>,
    default: Option<Sharing>,
    now: i64,
    by: &str,
) -> rusqlite::Result<Option<Sharing>> {
    match level.filter(|level| Some(*level) != default) {
        None => {
            remove(conn, target)?;
            Ok(None)
        }
        Some(level) => {
            conn.execute(
                "INSERT INTO device_sharing (target, level, set_at, set_by) VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(target) DO UPDATE SET level = excluded.level, set_at = excluded.set_at,
                                                   set_by = excluded.set_by",
                params![target, level.name(), now, by],
            )?;
            Ok(Some(level))
        }
    }
}

/// Removes the owner's choice for a device, and says whether there was one.
pub fn remove(conn: &Connection, target: &str) -> rusqlite::Result<bool> {
    Ok(conn.execute("DELETE FROM device_sharing WHERE target = ?1", params![target])? == 1)
}

/// Every level the owner gave one person, by target and then person id: only for
/// people still in the house (a removed family member's or a revoked display's are
/// gone). A database from before version 9 has none.
pub fn people(conn: &Connection) -> rusqlite::Result<BTreeMap<String, BTreeMap<String, Sharing>>> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'person_sharing')",
        [],
        |row| row.get(0),
    )?;
    let mut out: BTreeMap<String, BTreeMap<String, Sharing>> = BTreeMap::new();
    if !exists {
        return Ok(out);
    }
    let mut statement = conn.prepare(
        "SELECT p.target, p.user_id, p.level FROM person_sharing p JOIN users u ON u.id = p.user_id
         WHERE u.removed_at IS NULL AND u.role = 'family' ORDER BY p.target ASC, p.user_id ASC",
    )?;
    let rows = statement
        .query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?, row.get::<_, String>(2)?)))?;
    for row in rows {
        let (target, person, level) = row?;
        match Sharing::parse(&level) {
            Some(level) => {
                out.entry(target).or_default().insert(person, level);
            }
            None => tracing::warn!(device = %target, %level, "a stored sharing level this build does not know"),
        }
    }
    Ok(out)
}

/// Gives one person a level of their own for a device, or with `None` takes it
/// away so they follow the device's level again ("same as everyone"). A level is
/// kept as given, even when it equals the device's today, so it still holds when
/// the device's level changes. Says what is stored now.
pub fn set_for_person(
    conn: &Connection,
    target: &str,
    person: &str,
    level: Option<Sharing>,
    now: i64,
    by: &str,
) -> rusqlite::Result<Option<Sharing>> {
    match level {
        None => {
            conn.execute("DELETE FROM person_sharing WHERE target = ?1 AND user_id = ?2", params![target, person])?;
            Ok(None)
        }
        Some(level) => {
            conn.execute(
                "INSERT INTO person_sharing (target, user_id, level, set_at, set_by) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(target, user_id) DO UPDATE SET level = excluded.level, set_at = excluded.set_at,
                                                            set_by = excluded.set_by",
                params![target, person, level.name(), now, by],
            )?;
            Ok(Some(level))
        }
    }
}

/// The plugin actions the owner lets run with a tap instead of the passkey, by
/// instance. A database from before version 10 has none.
pub fn taps_by_instance(conn: &Connection) -> rusqlite::Result<BTreeMap<String, Vec<String>>> {
    let exists: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_master WHERE type = 'table' AND name = 'action_taps')",
        [],
        |row| row.get(0),
    )?;
    let mut out: BTreeMap<String, Vec<String>> = BTreeMap::new();
    if !exists {
        return Ok(out);
    }
    let mut statement = conn.prepare("SELECT instance, action FROM action_taps ORDER BY instance, action")?;
    let rows = statement.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?;
    for row in rows {
        let (instance, action) = row?;
        out.entry(instance).or_default().push(action);
    }
    Ok(out)
}

/// Lets a plugin action run with a tap on an instance's devices (`true`), or asks for
/// the passkey again. Says whether anything changed.
pub fn set_tap(
    conn: &Connection,
    instance: &str,
    action: &str,
    tap: bool,
    now: i64,
    by: &str,
) -> rusqlite::Result<bool> {
    let changed = if tap {
        conn.execute(
            "INSERT OR IGNORE INTO action_taps (instance, action, set_at, set_by) VALUES (?1, ?2, ?3, ?4)",
            params![instance, action, now, by],
        )?
    } else {
        conn.execute("DELETE FROM action_taps WHERE instance = ?1 AND action = ?2", params![instance, action])?
    };
    Ok(changed == 1)
}

/// Forgets every level a person was given: they were removed, or the display was
/// revoked. Says how many there were.
pub fn forget_person(conn: &Connection, person: &str) -> rusqlite::Result<usize> {
    conn.execute("DELETE FROM person_sharing WHERE user_id = ?1", params![person])
}

/// Someone the owner can give a level of their own: a family member, or a wall
/// display's person.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, utoipa::ToSchema)]
pub struct SharedWith {
    /// The person id: a family member's, or the one a display acts as (its `user_id`
    /// in `GET /displays`).
    pub id: String,
    /// Their name, or the display's pairing name.
    pub name: String,
    pub kind: PersonKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, utoipa::ToSchema)]
#[serde(rename_all = "snake_case")]
pub enum PersonKind {
    Family,
    Display,
}

/// Everyone the owner can give a level now: family members who were not removed,
/// then displays that were not revoked, each in the order they joined.
pub fn shareable_people(conn: &Connection) -> rusqlite::Result<Vec<SharedWith>> {
    let mut statement = conn.prepare(
        "SELECT u.id, COALESCE(d.name, u.name), d.id IS NOT NULL
         FROM users u LEFT JOIN displays d ON d.user_id = u.id
         WHERE u.role = 'family' AND u.removed_at IS NULL AND d.revoked_at IS NULL
         ORDER BY d.id IS NOT NULL, u.created_at ASC, u.rowid ASC",
    )?;
    let rows = statement.query_map([], shared_with)?;
    rows.collect()
}

fn shared_with(row: &rusqlite::Row<'_>) -> rusqlite::Result<SharedWith> {
    let display: bool = row.get(2)?;
    Ok(SharedWith {
        id: row.get(0)?,
        name: row.get(1)?,
        kind: if display { PersonKind::Display } else { PersonKind::Family },
    })
}

/// The person with this id, if the owner can give them a level now: a family
/// member who was not removed, or a display that was not revoked. Never the owner.
pub fn shareable_person(conn: &Connection, id: &str) -> rusqlite::Result<Option<SharedWith>> {
    conn.query_row(
        "SELECT u.id, COALESCE(d.name, u.name), d.id IS NOT NULL
         FROM users u LEFT JOIN displays d ON d.user_id = u.id
         WHERE u.id = ?1 AND u.role = 'family' AND u.removed_at IS NULL AND d.revoked_at IS NULL",
        params![id],
        shared_with,
    )
    .optional()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::Store;

    #[test]
    fn the_defaults_are_what_the_family_always_had() {
        use DeviceClass::*;
        for class in [Light, Bridge, Speaker, Tv, Feeder, Litter, Camera] {
            assert_eq!(Sharing::default_for(class), Sharing::Control, "{class:?}");
        }
        for class in [Plug, Aircon, Printer, Vm, Host, Router, Service, Telemetry, Other] {
            assert_eq!(Sharing::default_for(class), Sharing::Hidden, "{class:?}");
        }
        assert_eq!(Sharing::Hidden.audience(), Audience::Owner);
        assert_eq!(Sharing::See.audience(), Audience::Family);
        assert_eq!(Sharing::Control.audience(), Audience::Family);
        assert!(Sharing::Hidden < Sharing::See && Sharing::See < Sharing::Control && Sharing::Control < Sharing::Full);
        assert_eq!(Sharing::Full.audience(), Audience::Family);
    }

    #[test]
    fn the_levels_read_back_as_they_are_written() {
        for level in [Sharing::Hidden, Sharing::See, Sharing::Control, Sharing::Full] {
            assert_eq!(Sharing::parse(level.name()), Some(level));
            assert_eq!(serde_json::to_value(level).unwrap(), serde_json::json!(level.name()));
        }
        assert_eq!(Sharing::parse("everyone"), None);
        assert_eq!(Sharing::parse("Control"), None);
    }

    #[test]
    fn only_a_level_that_differs_from_the_default_is_stored() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("home.db")).unwrap();
        store
            .with(|conn| -> rusqlite::Result<()> {
                let (hidden, control) = (Some(Sharing::Hidden), Some(Sharing::Control));
                assert_eq!(set(conn, "plug", control, hidden, 1, "owner")?, control);
                assert_eq!(set(conn, "aircon", Some(Sharing::See), hidden, 2, "owner")?, Some(Sharing::See));
                assert_eq!(set(conn, "aircon", control, hidden, 3, "owner")?, control);
                assert_eq!(set(conn, "tv", control, control, 4, "owner")?, None);
                assert_eq!(set(conn, "bulb1", hidden, control, 5, "owner")?, hidden);
                assert_eq!(set(conn, "later", control, None, 6, "site file")?, control, "no device to compare with");
                let stored = all(conn)?;
                assert_eq!(stored.len(), 4, "{stored:?}");
                assert_eq!(stored["aircon"], Sharing::Control, "the last choice wins");
                assert_eq!(stored["bulb1"], Sharing::Hidden);

                // Back to the default, by choosing it or by choosing nothing.
                assert_eq!(set(conn, "plug", Some(Sharing::Hidden), hidden, 6, "owner")?, None);
                assert_eq!(set(conn, "aircon", None, hidden, 7, "owner")?, None);
                assert!(remove(conn, "bulb1")?);
                assert!(!remove(conn, "bulb1")?);
                assert!(remove(conn, "later")?);
                assert!(all(conn)?.is_empty());
                Ok(())
            })
            .unwrap();
    }

    #[test]
    fn a_person_keeps_their_own_level_until_it_is_taken_back() {
        let dir = tempfile::tempdir().unwrap();
        let store = Store::open(&dir.path().join("home.db")).unwrap();
        store
            .with(|conn| -> rusqlite::Result<()> {
                conn.execute_batch(
                    "INSERT INTO users (id, handle, name, role, created_at) VALUES
                       ('owner', 'o', 'Owner', 'owner', 1), ('kid', 'k', 'Kid', 'family', 1),
                       ('hall', 'display-1', 'Wall display', 'family', 1), ('gone', 'g', 'Gone', 'family', 1);
                     INSERT INTO displays (id, name, token_hash, session_ref, user_id, created_by, created_at)
                       VALUES ('d1', 'Mosaico · Partner', 'h', 's', 'hall', 'owner', 1);",
                )?;
                assert!(people(conn)?.is_empty(), "nobody has a level of their own to begin with");
                let (see, control) = (Some(Sharing::See), Some(Sharing::Control));
                assert_eq!(set_for_person(conn, "plug", "hall", control, 1, "owner")?, control);
                assert_eq!(
                    set_for_person(conn, "plug", "kid", Some(Sharing::Hidden), 2, "owner")?,
                    Some(Sharing::Hidden)
                );
                assert_eq!(set_for_person(conn, "ac", "kid", see, 3, "owner")?, see);
                assert_eq!(set_for_person(conn, "ac", "kid", control, 4, "owner")?, control, "the last choice wins");
                assert_eq!(set_for_person(conn, "tv", "gone", see, 5, "owner")?, see);
                conn.execute("UPDATE users SET removed_at = 6 WHERE id = 'gone'", [])?;
                let stored = people(conn)?;
                assert_eq!(stored["plug"]["hall"], Sharing::Control);
                assert_eq!(stored["plug"]["kid"], Sharing::Hidden);
                assert_eq!(stored["ac"]["kid"], Sharing::Control);
                assert!(!stored.contains_key("tv"), "a removed person's levels count for nothing");

                assert_eq!(set_for_person(conn, "plug", "kid", None, 7, "owner")?, None, "same as everyone");
                assert!(!people(conn)?["plug"].contains_key("kid"));
                assert_eq!(forget_person(conn, "hall")?, 1);
                assert_eq!(forget_person(conn, "gone")?, 1);
                assert_eq!(people(conn)?.keys().collect::<Vec<_>>(), ["ac"]);

                // Who may be given a level: a family member and a display, never the
                // owner, a removed person or a revoked display.
                let kid = shareable_person(conn, "kid")?.unwrap();
                assert_eq!((kid.name.as_str(), kid.kind), ("Kid", PersonKind::Family));
                let hall = shareable_person(conn, "hall")?.unwrap();
                assert_eq!((hall.name.as_str(), hall.kind), ("Mosaico · Partner", PersonKind::Display));
                assert_eq!(shareable_person(conn, "owner")?, None);
                assert_eq!(shareable_person(conn, "gone")?, None);
                assert_eq!(shareable_person(conn, "nobody")?, None);
                let names: Vec<String> = shareable_people(conn)?.into_iter().map(|person| person.name).collect();
                assert_eq!(names, ["Kid", "Mosaico · Partner"], "family first, then displays");
                conn.execute("UPDATE displays SET revoked_at = 8 WHERE id = 'd1'", [])?;
                assert_eq!(shareable_person(conn, "hall")?, None);
                Ok(())
            })
            .unwrap();
    }
}
