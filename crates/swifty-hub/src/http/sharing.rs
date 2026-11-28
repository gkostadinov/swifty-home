//! What the owner shares of each device with family members and wall displays:
//! `PUT /api/v1/devices/{target}/sharing`, for the owner only.
//!
//! A device is hidden, seen only, or controlled; see [`crate::sharing`]. The owner's
//! `GET /devices` lists each device's level and its class's default. A change is
//! audited as `device.sharing` and rebuilds the device index, which publishes a
//! `devices` event, so open pages and displays fetch again and see what they may.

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
use crate::sharing::{self, Sharing};

pub(crate) fn routes() -> OpenApiRouter<RouterState> {
    OpenApiRouter::new().routes(routes!(sharing_set))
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
