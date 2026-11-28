//! What the owner shares of each device with everyone else in the house.
//!
//! A family member and a wall display get the same setting: a display acts as a
//! family member everywhere else, and whatever it can do, anyone standing in front
//! of it can do. One level per device keeps what the owner sees and what the hub
//! enforces the same thing.
//!
//! Each device is [`Sharing::Hidden`], [`Sharing::See`] or [`Sharing::Control`].
//! Without a choice of the owner's, a device keeps its class's default: lights,
//! music, TV, pets and the camera are controlled, everything else hidden, exactly
//! as before there was a setting. Only a level that differs from that default is
//! stored, in `device_sharing`, by target, like names and notes, so it survives
//! the device being removed and found again.
//!
//! The device index carries the level and `policy` reads it there, so the device
//! list, the state, the catalog, events and every action route agree.

use std::collections::BTreeMap;

use rusqlite::{params, Connection};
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
}

impl Sharing {
    pub fn name(self) -> &'static str {
        match self {
            Sharing::Hidden => "hidden",
            Sharing::See => "see",
            Sharing::Control => "control",
        }
    }

    /// A stored level. Anything else is `None`.
    pub fn parse(text: &str) -> Option<Self> {
        match text {
            "hidden" => Some(Sharing::Hidden),
            "see" => Some(Sharing::See),
            "control" => Some(Sharing::Control),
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
            Sharing::See | Sharing::Control => Audience::Family,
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
        assert!(Sharing::Hidden < Sharing::See && Sharing::See < Sharing::Control);
    }

    #[test]
    fn the_levels_read_back_as_they_are_written() {
        for level in [Sharing::Hidden, Sharing::See, Sharing::Control] {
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
}
