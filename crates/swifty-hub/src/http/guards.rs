//! What stands in front of every handler: the origin check, the hardening
//! headers, the request body reader, and the extractors that say who is asking.
//!
//! The extractors here are the only code that reads the session cookie or a
//! display's bearer token. A handler gets a [`Principal`]: the person, the session
//! they act through, and how the request showed it ([`Via`]). It never sees the
//! cookie or the token.
//!
//! A wall display (see `displays.rs`) sends `Authorization: Bearer <token>`. Such a
//! request reaches only [`DISPLAY_ROUTES`]; a request with both the session cookie
//! and a bearer token is refused; and a bearer-only request to one of those routes
//! skips the `Origin` check, which is a browser defence that a display cannot meet.
//! A browser cannot send that header to another origin without a CORS preflight,
//! and the hub grants none.

use std::ops::Deref;

use axum::extract::rejection::JsonRejection;
use axum::extract::{FromRequest, FromRequestParts, MatchedPath, OriginalUri, Request, State};
use axum::http::request::Parts;
use axum::http::{header, HeaderValue, Method, StatusCode};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::de::DeserializeOwned;

use super::{plain_event, RouterState, API_HEADER, API_MAJOR, API_PREFIX};
use crate::app::App;
use crate::displays;
use crate::error::ApiError;
use crate::policy::Role;
use crate::sessions::{self, Lookup, Person, Session};

/// Every route a display's bearer token reaches, as the router's table names it:
/// method, then path. Reading the house and running actions in the direct and
/// confirm flows; nothing that changes people, credentials or settings, and no event
/// stream. The document lists the same operations with the `display` scheme.
pub const DISPLAY_ROUTES: &[(&str, &str)] = &[
    ("GET", "/api/v1/me"),
    ("GET", "/api/v1/state"),
    ("GET", "/api/v1/state/{target}"),
    ("GET", "/api/v1/devices"),
    ("GET", "/api/v1/rooms"),
    ("GET", "/api/v1/scenes"),
    ("GET", "/api/v1/catalog"),
    ("GET", "/api/v1/actions/runs/{run_id}"),
    ("POST", "/api/v1/actions/execute"),
    ("POST", "/api/v1/actions/prepare"),
    ("POST", "/api/v1/actions/confirm"),
];

/// Where a display trades its pairing code for a token. It has no `Origin` to send.
pub const DISPLAY_EXCHANGE_ROUTE: &str = "/api/v1/auth/display/exchange";

/// The route the router matched, from its own table, or `-`.
fn route_of(extensions: &axum::http::Extensions) -> &str {
    extensions.get::<MatchedPath>().map_or("-", MatchedPath::as_str)
}

/// Whether a display's token reaches this route.
pub fn display_may_use(method: &Method, route: &str) -> bool {
    DISPLAY_ROUTES.iter().any(|(m, path)| *m == method.as_str() && *path == route)
}

/// Anything that is not a plain read must come from the configured origin, with
/// two exceptions that no browser can be made to send to another origin: a request
/// that carries a display's bearer token and no session cookie, to a route a display
/// may use; and a pairing-code exchange that carries no `Origin` at all.
pub(super) async fn origin_guard(State(app): State<App>, request: Request, next: Next) -> Response {
    let safe = matches!(*request.method(), Method::GET | Method::HEAD);
    if !safe {
        let origin = request.headers().get(header::ORIGIN).and_then(|v| v.to_str().ok());
        if origin != Some(app.config.webauthn.origin.as_str()) && !origin_exempt(&request, origin) {
            tracing::warn!(path = %request.uri().path(), "refused a request with the wrong origin");
            return ApiError::new(StatusCode::FORBIDDEN, "bad_origin", "Wrong origin.").into_response();
        }
    }
    next.run(request).await
}

fn origin_exempt(request: &Request, origin: Option<&str>) -> bool {
    let route = route_of(request.extensions());
    let headers = request.headers();
    let bearer_only = matches!(bearer_token(headers), Some(Ok(_))) && sessions::token_from_headers(headers).is_none();
    (bearer_only && display_may_use(request.method(), route)) || (origin.is_none() && route == DISPLAY_EXCHANGE_ROUTE)
}

/// On every response, the page's files and every error included.
pub(super) async fn security_headers(request: Request, next: Next) -> Response {
    let mut response = next.run(request).await;
    let headers = response.headers_mut();
    headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    headers.insert(header::REFERRER_POLICY, HeaderValue::from_static("no-referrer"));
    headers.insert(header::X_FRAME_OPTIONS, HeaderValue::from_static("DENY"));
    // Nothing is kept unless its handler says how: the page's own files are
    // `no-cache`, so the browser asks again each time with their `ETag`.
    if !headers.contains_key(header::CACHE_CONTROL) {
        headers.insert(header::CACHE_CONTROL, HeaderValue::from_static("no-store"));
    }
    headers.insert(header::STRICT_TRANSPORT_SECURITY, HeaderValue::from_static("max-age=31536000"));
    headers.insert(
        "permissions-policy",
        HeaderValue::from_static(
            "microphone=(self), publickey-credentials-get=(self), publickey-credentials-create=(self), camera=(), geolocation=()",
        ),
    );
    headers.insert(API_HEADER, HeaderValue::from(API_MAJOR));
    response
}

/// JSON body extraction that answers in this API's error shape.
pub(crate) struct Body<T>(pub(crate) T);

impl<S, T> FromRequest<S> for Body<T>
where
    S: Send + Sync,
    T: DeserializeOwned,
    Json<T>: FromRequest<S, Rejection = JsonRejection>,
{
    type Rejection = ApiError;

    async fn from_request(request: Request, state: &S) -> Result<Self, ApiError> {
        match Json::<T>::from_request(request, state).await {
            Ok(Json(value)) => Ok(Body(value)),
            Err(rejection) => {
                Err(ApiError::new(rejection.status(), "invalid_body", "The request body could not be read."))
            }
        }
    }
}

/// True for reads a page polls on a timer. They must not count as activity, or
/// an unattended open tab would never reach the idle limit.
fn is_passive(parts: &Parts) -> bool {
    // Inside the API's routes the URI has lost its prefix; the original still has it.
    let path = parts.extensions.get::<OriginalUri>().map_or(parts.uri.path(), |original| original.path());
    let Some(path) = path.strip_prefix(API_PREFIX) else {
        return false;
    };
    parts.method == Method::GET
        && (path == "/session"
            || path == "/health"
            || path.starts_with("/state")
            || path.starts_with("/actions/runs")
            || path.starts_with("/assistant/jobs/")
            || path.starts_with("/history/"))
}

/// How a request showed who it comes from.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Via {
    /// The session cookie a passkey sign-in set.
    Cookie,
    /// A paired display's bearer token.
    Display,
}

impl Via {
    pub fn name(self) -> &'static str {
        match self {
            Via::Cookie => "cookie",
            Via::Display => "display",
        }
    }
}

/// Who is asking: the person, the session they act through, and how the request
/// showed it. It reads as its session, so a handler writes `session.session_ref`.
#[derive(Debug, Clone)]
pub struct Principal {
    /// The same person as the session's.
    pub person: Person,
    pub session: Session,
    pub via: Via,
}

impl Principal {
    fn from_cookie(session: Session) -> Self {
        Self { person: session.person.clone(), session, via: Via::Cookie }
    }

    fn from_display(session: Session) -> Self {
        Self { person: session.person.clone(), session, via: Via::Display }
    }
}

impl Deref for Principal {
    type Target = Session;

    fn deref(&self) -> &Session {
        &self.session
    }
}

/// The bearer token in `Authorization`, if there is that header: `Err` when it is
/// not one `Bearer` token.
fn bearer_token(headers: &axum::http::HeaderMap) -> Option<Result<String, ()>> {
    let mut values = headers.get_all(header::AUTHORIZATION).iter();
    let first = values.next()?;
    if values.next().is_some() {
        return Some(Err(()));
    }
    let parsed = first.to_str().ok().and_then(|text| {
        let (scheme, token) = text.split_once(' ')?;
        let token = token.trim();
        (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty() && !token.contains(' ')).then(|| token.to_string())
    });
    Some(parsed.ok_or(()))
}

/// What the request shows: the session cookie, a display's token, or nothing.
enum Shown {
    Cookie(String),
    Bearer(String),
    Nothing,
}

fn shown(parts: &Parts) -> Result<Shown, ApiError> {
    let cookie = sessions::token_from_headers(&parts.headers);
    let bearer = match bearer_token(&parts.headers) {
        None => None,
        Some(Ok(token)) => Some(token),
        Some(Err(())) => {
            return Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                "invalid_token",
                "The Authorization header must be one bearer token.",
            ))
        }
    };
    match (cookie, bearer) {
        (Some(_), Some(_)) => Err(ApiError::new(
            StatusCode::BAD_REQUEST,
            "two_credentials",
            "Send the session cookie or a bearer token, not both.",
        )),
        (Some(cookie), None) => Ok(Shown::Cookie(cookie)),
        (None, Some(token)) => Ok(Shown::Bearer(token)),
        (None, None) => Ok(Shown::Nothing),
    }
}

/// What the request's cookie names. `touch` says whether the request counts as activity.
fn lookup_cookie(app: &App, token: &str, touch: bool) -> Result<Lookup, ApiError> {
    Ok(app.store.with(|conn| sessions::lookup(conn, app.now(), app.limits(), token, touch))?)
}

fn unauthenticated(reason: &'static str) -> ApiError {
    ApiError::new(StatusCode::UNAUTHORIZED, reason, "Sign in with a passkey.")
}

/// An unlocked session, or the refusal that says why there is none.
fn unlocked(found: Lookup) -> Result<Principal, ApiError> {
    match found {
        Lookup::Active(session) => Ok(Principal::from_cookie(session)),
        Lookup::Locked(_) => Err(ApiError::new(
            StatusCode::LOCKED,
            "session_locked",
            "This session is locked. Sign in with a passkey to unlock it.",
        )),
        Lookup::Absent(reason) => Err(unauthenticated(reason)),
    }
}

/// The display a bearer token names, on a route a display may use. A display that
/// reaches for any other route is refused, and the refusal is recorded with its
/// name; the audit row names the route from the router's own table.
fn display(app: &App, parts: &Parts, token: &str) -> Result<Principal, ApiError> {
    let found = app.store.with(|conn| displays::lookup(conn, app.now(), token))?;
    let display = match found {
        displays::Lookup::Active(display) => display,
        displays::Lookup::Absent(reason) => {
            return Err(ApiError::new(
                StatusCode::UNAUTHORIZED,
                reason,
                "This display is not paired, or it was revoked. Pair it again.",
            ))
        }
    };
    let session = display.session();
    let route = route_of(&parts.extensions);
    if !display_may_use(&parts.method, route) {
        let event = plain_event(app, "access.display", route, Some(&session), "refused: display_not_allowed");
        app.audit(event)?;
        return Err(ApiError::new(StatusCode::FORBIDDEN, "display_not_allowed", "A display cannot do this."));
    }
    Ok(Principal::from_display(session))
}

/// The principal a session lookup or a display's token gives, for the extractors
/// that accept either. `active` turns a cookie's lookup into the extractor's answer.
fn principal(
    state: &RouterState,
    parts: &Parts,
    touch: bool,
    active: impl FnOnce(Lookup) -> Result<Principal, ApiError>,
) -> Result<Principal, ApiError> {
    match shown(parts)? {
        Shown::Cookie(token) => active(lookup_cookie(&state.app, &token, touch)?),
        Shown::Bearer(token) => display(&state.app, parts, &token),
        Shown::Nothing => Err(unauthenticated("not_signed_in")),
    }
}

/// A signed-in, unlocked session.
pub(crate) struct Authed(pub(crate) Principal);

impl FromRequestParts<RouterState> for Authed {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &RouterState) -> Result<Self, ApiError> {
        principal(state, parts, !is_passive(parts), unlocked).map(Authed)
    }
}

/// A signed-in, unlocked session, looked up without counting as activity: for a
/// stream a page holds open, which must not keep an unattended session alive.
pub(crate) struct Passive(pub(crate) Principal);

impl FromRequestParts<RouterState> for Passive {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &RouterState) -> Result<Self, ApiError> {
        principal(state, parts, false, unlocked).map(Passive)
    }
}

/// A signed-in, unlocked session belonging to the owner. A refusal is recorded,
/// and the audit row names the route from the router's own table, so nothing a
/// client typed reaches the log.
pub(crate) struct Owner(pub(crate) Principal);

impl FromRequestParts<RouterState> for Owner {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &RouterState) -> Result<Self, ApiError> {
        let Authed(principal) = Authed::from_request_parts(parts, state).await?;
        if principal.person.role == Role::Owner {
            return Ok(Owner(principal));
        }
        Err(refuse_owner_only(&state.app, route_of(&parts.extensions), &principal))
    }
}

/// Records that someone reached for what only the owner may have, and hands back
/// the refusal. `route` comes from the router's table.
pub(crate) fn refuse_owner_only(app: &App, route: &str, session: &Session) -> ApiError {
    match app.audit(plain_event(app, "access.owner_only", route, Some(session), "refused: owner_only")) {
        Ok(()) => ApiError::new(StatusCode::FORBIDDEN, "owner_only", "Only the owner can do this."),
        Err(error) => error,
    }
}

/// A signed-in session that may be locked.
pub(crate) struct AnySession(pub(crate) Principal);

impl FromRequestParts<RouterState> for AnySession {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &RouterState) -> Result<Self, ApiError> {
        principal(state, parts, !is_passive(parts), |found| match found {
            Lookup::Active(session) | Lookup::Locked(session) => Ok(Principal::from_cookie(session)),
            Lookup::Absent(reason) => Err(unauthenticated(reason)),
        })
        .map(AnySession)
    }
}

/// The session this browser already holds, active or locked, if it holds one.
/// Signing in ends it and starts another. Looking it up is not activity. A bearer
/// token is not a session: a request that sends one with the cookie is refused, and
/// one sent alone is ignored here.
pub(crate) struct PriorSession(pub(crate) Option<Session>);

impl FromRequestParts<RouterState> for PriorSession {
    type Rejection = ApiError;

    async fn from_request_parts(parts: &mut Parts, state: &RouterState) -> Result<Self, ApiError> {
        let Shown::Cookie(token) = shown(parts)? else {
            return Ok(PriorSession(None));
        };
        match lookup_cookie(&state.app, &token, false)? {
            Lookup::Active(session) | Lookup::Locked(session) => Ok(PriorSession(Some(session))),
            Lookup::Absent(_) => Ok(PriorSession(None)),
        }
    }
}
