//! Wall displays: trading a pairing code for a token, and the owner's list of
//! displays with revoking. Pairing itself is the critical action `display.pair`.
//! See `displays.rs` for the credential and `guards.rs` for what a token reaches.

use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::json;
use utoipa::ToSchema;
use utoipa_axum::router::OpenApiRouter;
use utoipa_axum::routes;

use super::guards::{Body, Owner};
use super::{plain_event, unprocessable, RouterState};
use crate::app::App;
use crate::catalog::validate_label;
use crate::displays::{self, DisplayView};
use crate::error::ApiError;

pub(crate) fn routes() -> OpenApiRouter<RouterState> {
    OpenApiRouter::new().routes(routes!(exchange)).routes(routes!(displays_list)).routes(routes!(display_revoke))
}

/// What `display.pair` gives back in its run, as `display_pairing`.
#[derive(Serialize, ToSchema)]
pub struct DisplayPairing {
    /// Eight characters as `ABCD-EFGH`. Case, the dash and spaces do not matter.
    pub code: String,
    /// The name the owner gave, if any.
    pub name: Option<String>,
    /// When the code stops working, ten minutes after it was made.
    pub expires_at: i64,
    /// Where the display sends it: `/api/v1/auth/display/exchange`.
    pub exchange: String,
}

/// A pairing code, and a name the display gives itself.
#[derive(Deserialize, ToSchema)]
#[serde(deny_unknown_fields)]
struct ExchangeBody {
    code: String,
    /// Used only when the owner gave none when pairing. 1 to 64 characters, one line.
    #[serde(default)]
    name: Option<String>,
}

/// A display that was just paired, and its token. The token is shown only here.
#[derive(Serialize, ToSchema)]
pub struct DisplayPaired {
    /// Send it as `Authorization: Bearer <token>`. It starts with `swd_`.
    pub token: String,
    /// Always `Bearer`.
    pub token_type: &'static str,
    pub display: DisplayView,
}

/// Every display, revoked ones included.
#[derive(Serialize, ToSchema)]
pub struct DisplayList {
    pub displays: Vec<DisplayView>,
}

/// `{"revoked": true}`.
#[derive(Serialize, ToSchema)]
pub struct DisplayRevoked {
    pub revoked: bool,
}

fn too_many_attempts() -> ApiError {
    ApiError::new(StatusCode::TOO_MANY_REQUESTS, "too_many_attempts", "Too many pairing attempts. Wait a minute.")
}

/// Trades a pairing code for a display's token, once.
///
/// Open to anyone who holds a code that `display.pair` made in the last ten minutes.
/// A display sends no `Origin`, and none is needed here; a browser on another
/// origin is refused. The hub answers at most ten of these a minute, right or wrong
/// (`429 too_many_attempts`). A refusal and the pairing are audited.
#[utoipa::path(
    post,
    path = "/auth/display/exchange",
    tag = "auth",
    request_body = ExchangeBody,
    responses(
        (status = 200, body = DisplayPaired),
        (status = 403, description = "`invalid_code`: no such code, or it was used or has expired.", body = super::openapi::ErrorEnvelope),
        (status = 429, description = "`too_many_attempts`: more than ten exchanges in the last minute.", body = super::openapi::ErrorEnvelope),
    )
)]
async fn exchange(State(app): State<App>, Body(body): Body<ExchangeBody>) -> Result<Json<DisplayPaired>, ApiError> {
    let now = app.now();
    let refuse = |error: ApiError| -> Result<Json<DisplayPaired>, ApiError> {
        let event = plain_event(&app, "display.exchange", "new", None, &format!("refused: {}", error.code));
        app.audit_anonymous_refusal(event)?;
        Err(error)
    };
    if !app.display_exchanges.admit(now) {
        return refuse(too_many_attempts());
    }
    if let Some(name) = &body.name {
        if let Err(invalid) = validate_label("name", name, 64) {
            return refuse(unprocessable("invalid_name", invalid.0));
        }
    }
    let paired = app.store.tx(|tx| -> Result<_, ApiError> {
        let (token, display) = displays::exchange(tx, now, &body.code, body.name.as_deref())?;
        let session = display.session();
        app.append_audit(tx, &plain_event(&app, "display.exchange", &display.id, Some(&session), "paired"))?;
        Ok((token, display))
    });
    let (token, display) = match paired {
        Ok(done) => done,
        Err(error) if error.status.is_client_error() => return refuse(error),
        Err(error) => return Err(error),
    };
    let view = app
        .store
        .with(displays::list)?
        .into_iter()
        .find(|row| row.id == display.id)
        .ok_or_else(|| ApiError::internal("a paired display vanished"))?;
    Ok(Json(DisplayPaired { token, token_type: "Bearer", display: view }))
}

/// Every paired display, revoked ones included. Never a token.
#[utoipa::path(
    get,
    path = "/displays",
    tag = "displays",
    security(("session" = ["owner"])),
    responses((status = 200, body = DisplayList))
)]
async fn displays_list(State(app): State<App>, Owner(_owner): Owner) -> Result<Json<DisplayList>, ApiError> {
    Ok(Json(DisplayList { displays: app.store.with(displays::list)? }))
}

/// Revokes a display: its token stops working at once.
///
/// Revoking only takes access away, so it needs the owner's session and no passkey,
/// as ending a session does. Audited with the display's name.
#[utoipa::path(
    delete,
    path = "/displays/{id}",
    tag = "displays",
    security(("session" = ["owner"])),
    params(("id" = String, Path, description = "The display's id.")),
    responses(
        (status = 200, body = DisplayRevoked),
        (status = 404, description = "`unknown_display`: no such display that is not already revoked.", body = super::openapi::ErrorEnvelope),
    )
)]
async fn display_revoke(
    State(app): State<App>,
    Owner(owner): Owner,
    Path(id): Path<String>,
) -> Result<Json<DisplayRevoked>, ApiError> {
    let now = app.now();
    let revoked = app.store.tx(|tx| -> Result<bool, ApiError> {
        let Some((name, session_ref, user_id)) = displays::revoke(tx, now, &id)? else {
            return Ok(false);
        };
        let mut event = plain_event(&app, "display.revoke", &id, Some(&owner), "revoked");
        event.params = json!({ "name": name, "session_ref": session_ref, "user_ref": user_id });
        app.append_audit(tx, &event)?;
        Ok(true)
    })?;
    if !revoked {
        return Err(ApiError::new(StatusCode::NOT_FOUND, "unknown_display", "No such display."));
    }
    Ok(Json(DisplayRevoked { revoked: true }))
}
