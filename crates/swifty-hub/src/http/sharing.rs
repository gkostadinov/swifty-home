//! What the owner shares of each device with family members and wall displays, for
//! the owner only: `PUT /api/v1/devices/{target}/sharing` for everyone, and
//! `PUT /api/v1/devices/{target}/sharing/{person}` for one family member or one
//! display, with `GET /api/v1/sharing/people` listing who can be given a level.
//!
//! A device is hidden, seen only, or controlled; see [`crate::sharing`]. The owner's
//! `GET /devices` lists each device's level, its class's default and the levels
//! single people have. A change is audited as `device.sharing` and rebuilds the
//! device index, which publishes a `devices` event, so open pages and displays fetch
//! again and see what they may.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::guards::{Body, Owner};
use super::{audit_arrangement, RouterState};
use crate::app::App;
use crate::error::ApiError;
use crate::sharing::{self, SharedWith, Sharing};

pub(crate) fn routes() -> OpenApiRouter<RouterState> {
    OpenApiRouter::new().routes(routes!(sharing_set)).routes(routes!(person_sharing_set)).routes(routes!(people_list))
}

/// How far to share a device. `null` (or leaving it out) goes back to its class's
/// default.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct SharingBody {
    #[serde(default)]
    sharing: Option<Sharing>,
}

/// How far a device is shared now.
#[derive(Debug, Serialize, ToSchema)]
pub struct Shared {
    pub target: String,
    /// How far family members and wall displays may use it now.
    pub sharing: Sharing,
    /// What its class shares by default: lights, music, TV, pets and the camera are
    /// controlled, everything else hidden.
    pub sharing_default: Sharing,
    /// Whether the owner chose a level other than the default.
    pub chosen: bool,
}

/// Shares a device with family members and wall displays, or stops sharing it.
///
/// `hidden`: they neither see nor use it. `see`: they see it and its state, and run
/// nothing on it. `control`: they also run its actions, except one that needs a
/// passkey step-up (which a display never runs) and one a plugin added; a tier 2
/// action still needs its confirmation. Audited as `device.sharing`.
#[utoipa::path(
    put,
    path = "/devices/{target}/sharing",
    tag = "devices",
    security(("session" = ["owner"])),
    params(("target" = String, Path, description = "The device's target.")),
    request_body = SharingBody,
    responses((status = 200, body = Shared))
)]
async fn sharing_set(
    State(app): State<App>,
    Owner(session): Owner,
    Path(target): Path<String>,
    Body(body): Body<SharingBody>,
) -> Result<Json<Shared>, ApiError> {
    let Some(class) = app.registry.index().get(&target).filter(|device| !device.pending).map(|device| device.class)
    else {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "unknown_device", "No such device."));
    };
    if body.sharing == Some(Sharing::Full) {
        return Err(super::unprocessable(
            "invalid_sharing",
            "Full is given person by person: PUT /devices/{target}/sharing/{person}.",
        ));
    }
    let default = Sharing::default_for(class);
    let now = app.now();
    let stored = app.store.tx(|tx| -> Result<Option<Sharing>, ApiError> {
        let stored = sharing::set(tx, &target, body.sharing, Some(default), now, &session.person.user_id)?;
        let level = stored.unwrap_or(default);
        let params = json!({ "sharing": level.name(), "default": stored.is_none() });
        audit_arrangement(&app, tx, &session, "device.sharing", &target, params)?;
        Ok(stored)
    })?;
    // The index carries the level, and everything that decides who sees or runs
    // what reads it there.
    app.sync_directory()?;
    let sharing = app.registry.index().sharing(&target);
    Ok(Json(Shared { target, sharing, sharing_default: default, chosen: stored.is_some() }))
}

/// How far one person gets a device: a family member, or a display.
#[derive(Debug, Serialize, ToSchema)]
pub struct PersonShared {
    pub target: String,
    /// The person id.
    pub person: String,
    /// Their name, or the display's pairing name.
    pub name: String,
    /// How far this person may use it now: their own level, else everyone's.
    pub sharing: Sharing,
    /// Whether they have a level of their own. `false` means "same as everyone".
    pub chosen: bool,
    /// How far everyone without a level of their own may use it.
    pub everyone: Sharing,
}

/// Gives one family member or one wall display a level of their own for a device,
/// or (`null`, or leaving it out) puts them back to the same as everyone.
///
/// `full` is control and also the actions its integration's plugin added, each as it
/// is confirmed on that integration (a tap, when the owner chose that with
/// `plugin.action_confirm`); one that needs the passkey still stays the owner's. It is
/// only for a device that has such an action.
///
/// `person` is a person id: a family member's id from `GET /users`, or the
/// `user_id` of a display from `GET /displays` (each paired display is a person of
/// its own, so two displays can differ). `GET /sharing/people` lists both, with
/// names. The level wins over the device's own for that person only, wider or
/// narrower, and keeps holding when the device's level changes. `control` still
/// never reaches an action that needs a passkey step-up, or one a plugin added.
/// The owner cannot be given a level: the owner has everything. Audited as
/// `device.sharing` with the person.
#[utoipa::path(
    put,
    path = "/devices/{target}/sharing/{person}",
    tag = "devices",
    security(("session" = ["owner"])),
    params(
        ("target" = String, Path, description = "The device's target."),
        ("person" = String, Path, description = "A family member's id, or a display's `user_id`.")
    ),
    request_body = SharingBody,
    responses((status = 200, body = PersonShared))
)]
async fn person_sharing_set(
    State(app): State<App>,
    Owner(session): Owner,
    Path((target, person)): Path<(String, String)>,
    Body(body): Body<SharingBody>,
) -> Result<Json<PersonShared>, ApiError> {
    let Some(own_actions) = app
        .registry
        .index()
        .get(&target)
        .filter(|device| !device.pending)
        .map(|device| device.has(swifty_plugin_api::CapKind::Custom))
    else {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "unknown_device", "No such device."));
    };
    if body.sharing == Some(Sharing::Full) && !own_actions {
        return Err(super::unprocessable(
            "invalid_sharing",
            "Full adds the actions a device's integration added, and this device has none. Control is all it takes.",
        ));
    }
    let now = app.now();
    let (who, stored) = app.store.tx(|tx| -> Result<(SharedWith, Option<Sharing>), ApiError> {
        let Some(who) = sharing::shareable_person(tx, &person)? else {
            return Err(ApiError::new(
                StatusCode::NOT_FOUND,
                "unknown_person",
                "No such family member or display. The owner always has everything.",
            ));
        };
        let stored = sharing::set_for_person(tx, &target, &who.id, body.sharing, now, &session.person.user_id)?;
        let params = json!({
            "person": who.id,
            "name": who.name,
            "kind": who.kind,
            "sharing": stored.map(Sharing::name),
        });
        audit_arrangement(&app, tx, &session, "device.sharing", &target, params)?;
        Ok((who, stored))
    })?;
    app.sync_directory()?;
    let index = app.registry.index();
    Ok(Json(PersonShared {
        sharing: index.sharing_for(&target, &who.id),
        everyone: index.sharing(&target),
        chosen: stored.is_some(),
        target,
        person: who.id,
        name: who.name,
    }))
}

/// Everyone the owner can give a level of their own.
#[derive(Debug, Serialize, ToSchema)]
pub struct SharingPeople {
    /// Family members first, then displays, each in the order they joined.
    pub people: Vec<SharedWith>,
}

/// The family members and paired displays a device can be shared with one by one:
/// each with the person id `PUT /devices/{target}/sharing/{person}` takes, and the
/// name to show (a display's pairing name).
#[utoipa::path(
    get,
    path = "/sharing/people",
    tag = "devices",
    security(("session" = ["owner"])),
    responses((status = 200, body = SharingPeople))
)]
async fn people_list(State(app): State<App>, Owner(_session): Owner) -> Result<Json<SharingPeople>, ApiError> {
    let people = app.store.with(sharing::shareable_people)?;
    Ok(Json(SharingPeople { people }))
}
