//! Wall displays: pairing with a single-use code, the bearer token, what it may
//! reach, the origin exemption, revoking, and the audit rows it leaves.

mod common;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use common::*;
use serde_json::{json, Value};
use swifty_hub::displays::{EXCHANGES_PER_MINUTE, PAIRING_TTL_MS};
use swifty_hub::http::guards::DISPLAY_ROUTES;
use swifty_hub::http::openapi::document;
use webauthn_authenticator_rs::softpasskey::SoftPasskey;

const EXCHANGE: &str = "/api/v1/auth/display/exchange";

/// The owner pairs a display through the full critical flow and gets the code.
async fn pair(harness: &Harness, cookie: &str, owner: &mut SoftPasskey, name: Option<&str>) -> String {
    let params = name.map_or(json!({}), |name| json!({ "name": name }));
    let done = harness.critical(cookie, owner, "display.pair", "new", params).await;
    done.assert_ok();
    assert_eq!(done.phase(), "confirmed", "{}", done.text);
    let pairing = &done.body["display_pairing"];
    assert_eq!(pairing["exchange"], json!(EXCHANGE));
    assert!(pairing["expires_at"].as_i64().unwrap() > harness.now());
    pairing["code"].as_str().unwrap().to_string()
}

/// What a display sends: no cookie and no `Origin`.
async fn exchange(harness: &Harness, code: &str, name: Option<&str>) -> Resp {
    let mut body = json!({ "code": code });
    if let Some(name) = name {
        body["name"] = json!(name);
    }
    harness.send(Method::POST, EXCHANGE, None, None, Some(body)).await
}

/// A request with a bearer token, and a cookie or `Origin` when given.
async fn with_bearer(
    harness: &Harness,
    method: Method,
    path: &str,
    token: &str,
    cookie: Option<&str>,
    origin: Option<&str>,
    body: Option<Value>,
) -> Resp {
    let mut request =
        Request::builder().method(method).uri(path).header(header::AUTHORIZATION, format!("Bearer {token}"));
    if let Some(cookie) = cookie {
        request = request.header(header::COOKIE, cookie);
    }
    if let Some(origin) = origin {
        request = request.header(header::ORIGIN, origin);
    }
    let body = match body {
        Some(value) => {
            request = request.header(header::CONTENT_TYPE, "application/json");
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };
    harness.dispatch(request.body(body).unwrap()).await
}

async fn display_get(harness: &Harness, path: &str, token: &str) -> Resp {
    with_bearer(harness, Method::GET, path, token, None, None, None).await
}

async fn display_post(harness: &Harness, path: &str, token: &str, body: Value) -> Resp {
    with_bearer(harness, Method::POST, path, token, None, None, Some(body)).await
}

/// A signed-in owner with one paired display: the harness, the owner's passkey and
/// cookie, the display's token and its id.
async fn paired(name: &str) -> (Harness, SoftPasskey, String, String, String) {
    let (harness, mut owner, cookie) = Harness::signed_in().await;
    let code = pair(&harness, &cookie, &mut owner, Some(name)).await;
    let done = exchange(&harness, &code, None).await;
    done.assert_ok();
    let token = done.body["token"].as_str().unwrap().to_string();
    let id = done.body["display"]["id"].as_str().unwrap().to_string();
    (harness, owner, cookie, token, id)
}

/// The audit rows of this action: target, device and result.
fn audit_rows(harness: &Harness, action: &str) -> Vec<(String, String, String)> {
    harness
        .app
        .store
        .with(|conn| {
            let mut statement =
                conn.prepare("SELECT target, device, result FROM audit_log WHERE action = ?1 ORDER BY seq")?;
            let rows = statement.query_map([action], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))?;
            rows.collect::<rusqlite::Result<Vec<_>>>()
        })
        .unwrap()
}

#[tokio::test]
async fn a_pairing_code_is_exchanged_once_for_a_token_that_reads_the_house() {
    let (harness, mut owner, cookie) = Harness::signed_in().await;
    let code = pair(&harness, &cookie, &mut owner, Some("Hall display")).await;
    assert_eq!(code.len(), 9, "{code}");

    // Typed in lower case, as a person might: the owner's name wins over the display's.
    let done = exchange(&harness, &code.to_lowercase(), Some("esp-panel")).await;
    done.assert_ok();
    let token = done.body["token"].as_str().unwrap().to_string();
    assert!(token.starts_with("swd_") && token.len() > 40, "{token}");
    assert_eq!(done.body["token_type"], json!("Bearer"));
    assert_eq!(done.body["display"]["name"], json!("Hall display"));
    assert!(done.body["display"]["revoked_at"].is_null());

    // Once only.
    exchange(&harness, &code, None).await.assert_refused(StatusCode::FORBIDDEN, "invalid_code");

    let me = display_get(&harness, "/api/v1/me", &token).await;
    me.assert_ok();
    assert_eq!(me.body["via"], json!("display"));
    assert_eq!(me.body["session"]["role"], json!("family"));
    assert_eq!(me.body["session"]["user_name"], json!("Hall display"));
    assert_eq!(me.body["session"]["expires_at"], json!(0), "a display does not expire on its own");
    let owner_me = harness.get("/api/v1/me", &cookie).await;
    assert_eq!(owner_me.body["via"], json!("cookie"));

    let state = display_get(&harness, "/api/v1/state", &token).await;
    state.assert_ok();
    assert!(state.body["devices"]["bulb1"].is_object(), "{}", state.text);
    assert!(state.body["devices"].get("vm100").is_none(), "a display sees what family sees");
    for path in ["/api/v1/devices", "/api/v1/rooms", "/api/v1/scenes", "/api/v1/catalog", "/api/v1/state/bulb1"] {
        display_get(&harness, path, &token).await.assert_ok();
    }
    // Long after a passkey session would have ended, the display still reads.
    harness.advance(10 * HOUR_MS);
    display_get(&harness, "/api/v1/state", &token).await.assert_ok();
    let cookie = harness.login(&mut owner).await;

    // The owner sees it among the displays, not among the people, and never its token.
    let list = harness.get("/api/v1/displays", &cookie).await;
    list.assert_ok();
    assert_eq!(list.body["displays"].as_array().unwrap().len(), 1);
    assert_eq!(list.body["displays"][0]["name"], json!("Hall display"));
    assert!(list.body["displays"][0]["last_used_at"].as_i64().unwrap() >= harness.now() - 60_000);
    assert!(!list.text.contains(&token));
    let people = harness.get("/api/v1/users", &cookie).await;
    assert_eq!(people.body["users"].as_array().unwrap().len(), 1, "{}", people.text);

    // Neither the code nor the token is stored.
    for table in ["displays", "display_pairings", "audit_log"] {
        let dump = harness.dump(table);
        assert!(!dump.contains(&token[4..]), "{table} holds the token");
        assert!(!dump.contains(&code) && !dump.contains(&code.replace('-', "")), "{table} holds the code");
    }
    let exchanged = audit_rows(&harness, "display.exchange");
    let results: Vec<(&str, &str)> =
        exchanged.iter().map(|(_, device, result)| (device.as_str(), result.as_str())).collect();
    assert_eq!(results, [("Hall display", "paired"), ("-", "refused: invalid_code")]);
    assert_eq!(audit_rows(&harness, "display.pair").last().unwrap().2, "confirmed");
}

#[tokio::test]
async fn a_pairing_code_expires() {
    let (harness, mut owner, cookie) = Harness::signed_in().await;
    let code = pair(&harness, &cookie, &mut owner, None).await;
    harness.advance(PAIRING_TTL_MS);
    exchange(&harness, &code, Some("Kitchen")).await.assert_refused(StatusCode::FORBIDDEN, "invalid_code");
    assert!(harness.audit_has("refused: invalid_code"));

    // Without a name from the owner, the display's own is used.
    let code = pair(&harness, &cookie, &mut owner, None).await;
    harness.advance(PAIRING_TTL_MS - 1);
    let done = exchange(&harness, &code, Some("Kitchen")).await;
    done.assert_ok();
    assert_eq!(done.body["display"]["name"], json!("Kitchen"));
}

#[tokio::test]
async fn a_revoked_display_is_refused_at_once() {
    let (harness, _owner, cookie, token, id) = paired("Hall display").await;
    display_get(&harness, "/api/v1/state", &token).await.assert_ok();

    let revoked =
        harness.send(Method::DELETE, &format!("/api/v1/displays/{id}"), Some(&cookie), Some(ORIGIN), None).await;
    revoked.assert_ok();
    assert_eq!(revoked.body["revoked"], json!(true));
    display_get(&harness, "/api/v1/state", &token).await.assert_refused(StatusCode::UNAUTHORIZED, "display_revoked");
    display_post(
        &harness,
        "/api/v1/actions/execute",
        &token,
        json!({ "action": "light.power", "target": "bulb1", "params": { "on": false } }),
    )
    .await
    .assert_refused(StatusCode::UNAUTHORIZED, "display_revoked");
    let again =
        harness.send(Method::DELETE, &format!("/api/v1/displays/{id}"), Some(&cookie), Some(ORIGIN), None).await;
    again.assert_refused(StatusCode::NOT_FOUND, "unknown_display");

    let rows = audit_rows(&harness, "display.revoke");
    assert_eq!(rows, [(id.clone(), "iPhone".to_string(), "revoked".to_string())], "the owner's session revoked it");
    let list = harness.get("/api/v1/displays", &cookie).await;
    assert!(list.body["displays"][0]["revoked_at"].is_i64());

    // A token that was never issued, and one that is not a display's at all.
    display_get(&harness, "/api/v1/state", "swd_not-a-real-token")
        .await
        .assert_refused(StatusCode::UNAUTHORIZED, "invalid_token");
    let bare = harness.send(Method::GET, "/api/v1/state", None, None, None).await;
    bare.assert_refused(StatusCode::UNAUTHORIZED, "not_signed_in");
}

#[tokio::test]
async fn a_request_with_both_the_cookie_and_a_bearer_token_is_refused() {
    let (harness, _owner, cookie, token, _id) = paired("Hall display").await;
    let read = with_bearer(&harness, Method::GET, "/api/v1/state", &token, Some(&cookie), None, None).await;
    read.assert_refused(StatusCode::BAD_REQUEST, "two_credentials");
    let body = json!({ "action": "light.power", "target": "bulb1", "params": { "on": false } });
    let write =
        with_bearer(&harness, Method::POST, "/api/v1/actions/execute", &token, Some(&cookie), Some(ORIGIN), Some(body))
            .await;
    write.assert_refused(StatusCode::BAD_REQUEST, "two_credentials");
    // Nor can a bearer token ride along with the cookie on an owner route.
    let owner = with_bearer(&harness, Method::GET, "/api/v1/audit", &token, Some(&cookie), None, None).await;
    owner.assert_refused(StatusCode::BAD_REQUEST, "two_credentials");
    assert_eq!(harness.devices.command_count("bulb1"), 0);
}

#[tokio::test]
async fn a_display_never_runs_a_critical_action() {
    let (harness, _owner, _cookie, token, _id) = paired("Hall display").await;
    for (action, target, params) in [
        ("vm.stop", "vm100", json!({})),
        ("display.pair", "new", json!({})),
        ("passkey.register", "new", json!({ "name": "Mine" })),
    ] {
        let body = json!({ "action": action, "target": target, "params": params });
        let prepared = display_post(&harness, "/api/v1/actions/prepare", &token, body.clone()).await;
        prepared.assert_refused(StatusCode::FORBIDDEN, "display_not_allowed");
        let direct = display_post(&harness, "/api/v1/actions/execute", &token, body).await;
        direct.assert_refused(StatusCode::FORBIDDEN, "display_not_allowed");
    }
    // The step-up route is not one a display reaches at all.
    let step_up = display_post(
        &harness,
        "/api/v1/auth/step-up/start",
        &token,
        json!({ "prepared_id": "x", "action": "vm.stop", "target": "vm100", "params": {} }),
    )
    .await;
    assert_eq!(step_up.status, StatusCode::FORBIDDEN, "{}", step_up.text);
    assert!(harness.audit_count("refused: display_not_allowed") >= 6);
    assert_eq!(harness.devices.command_count("vm100"), 0);
}

#[tokio::test]
async fn a_display_runs_tier_one_directly_and_confirms_tier_two() {
    let (harness, mut owner, cookie, token, _id) = paired("Hall display").await;

    let done = display_post(
        &harness,
        "/api/v1/actions/execute",
        &token,
        json!({ "action": "light.power", "target": "bulb1", "params": { "on": false } }),
    )
    .await;
    done.assert_ok();
    assert_eq!(done.phase(), "confirmed", "{}", done.text);

    // Tier 2 needs prepare and confirm, both with the token.
    let fed = json!({ "action": "pets.feed", "target": "feeder", "params": { "grams": 10 } });
    display_post(&harness, "/api/v1/actions/execute", &token, fed.clone())
        .await
        .assert_refused(StatusCode::FORBIDDEN, "confirmation_required");
    let prepared = display_post(&harness, "/api/v1/actions/prepare", &token, fed.clone()).await;
    prepared.assert_ok();
    assert_eq!(prepared.body["needs"], json!("tap"));
    let body = &prepared.body;
    let confirm = json!({
        "prepared_id": body["prepared_id"],
        "action": body["action"],
        "target": body["target"],
        "params": body["params"],
        "confirmation": body["confirmation"],
    });

    // Someone else's session cannot confirm what the display prepared.
    let (_family, family_cookie, _) = harness.add_family(&cookie, &mut owner, "Bob").await;
    harness
        .post("/api/v1/actions/confirm", &family_cookie, confirm.clone())
        .await
        .assert_refused(StatusCode::FORBIDDEN, "wrong_session");

    let prepared = display_post(&harness, "/api/v1/actions/prepare", &token, fed).await;
    let body = &prepared.body;
    let confirm = json!({
        "prepared_id": body["prepared_id"],
        "action": body["action"],
        "target": body["target"],
        "params": body["params"],
        "confirmation": body["confirmation"],
    });
    let confirmed = display_post(&harness, "/api/v1/actions/confirm", &token, confirm).await;
    confirmed.assert_ok();
    assert_eq!(confirmed.phase(), "confirmed", "{}", confirmed.text);
    let run_id = confirmed.body["run_id"].as_str().unwrap();

    // The display follows its own run, and the family member cannot.
    let run = display_get(&harness, &format!("/api/v1/actions/runs/{run_id}"), &token).await;
    run.assert_ok();
    assert_eq!(run.body["action"], json!("pets.feed"));
    let theirs = harness.get(&format!("/api/v1/actions/runs/{run_id}"), &family_cookie).await;
    assert_eq!(theirs.status, StatusCode::NOT_FOUND, "{}", theirs.text);

    // Every row it caused names the display.
    let fed = audit_rows(&harness, "pets.feed");
    assert!(fed.iter().any(|(_, device, result)| device == "Hall display" && result == "confirmed"), "{fed:?}");
    assert!(audit_rows(&harness, "light.power").iter().all(|(_, device, _)| device == "Hall display"));
    let user_refs: Vec<String> = harness
        .app
        .store
        .with(|conn| {
            let mut statement = conn.prepare("SELECT DISTINCT user_ref FROM audit_log WHERE action = 'pets.feed'")?;
            let rows = statement.query_map([], |row| row.get(0))?;
            rows.collect::<rusqlite::Result<Vec<String>>>()
        })
        .unwrap();
    assert!(user_refs.iter().all(|user| user != "-"), "{user_refs:?}");
    let report = harness.app.store.with(|conn| harness.app.verify_audit(conn)).unwrap();
    assert!(report.ok, "{report:?}");
}

#[tokio::test]
async fn only_a_bearer_only_request_skips_the_origin_check() {
    let (harness, _owner, cookie, token, _id) = paired("Hall display").await;
    let off = json!({ "action": "light.power", "target": "bulb1", "params": { "on": false } });

    // A display sends no Origin.
    display_post(&harness, "/api/v1/actions/execute", &token, off.clone()).await.assert_ok();
    // A browser session still must.
    let no_origin = harness.send(Method::POST, "/api/v1/actions/execute", Some(&cookie), None, Some(off.clone())).await;
    no_origin.assert_refused(StatusCode::FORBIDDEN, "bad_origin");
    let evil = harness
        .send(Method::POST, "/api/v1/actions/execute", Some(&cookie), Some(EVIL_ORIGIN), Some(off.clone()))
        .await;
    evil.assert_refused(StatusCode::FORBIDDEN, "bad_origin");
    // Cookie and bearer together get no exemption either.
    let both =
        with_bearer(&harness, Method::POST, "/api/v1/actions/execute", &token, Some(&cookie), None, Some(off)).await;
    both.assert_refused(StatusCode::FORBIDDEN, "bad_origin");
    // Nor does a bearer token on a route a display does not reach.
    for path in ["/api/v1/auth/logout", "/api/v1/memory", "/api/v1/auth/login/finish", "/api/v1/session/lock"] {
        let refused = display_post(&harness, path, &token, json!({})).await;
        refused.assert_refused(StatusCode::FORBIDDEN, "bad_origin");
    }
    // A malformed Authorization header is no bearer token.
    let mut request = Request::builder()
        .method(Method::POST)
        .uri("/api/v1/actions/execute")
        .header(header::AUTHORIZATION, format!("Basic {token}"))
        .header(header::CONTENT_TYPE, "application/json")
        .body(Body::from(json!({ "action": "light.power", "target": "bulb1", "params": { "on": true } }).to_string()))
        .unwrap();
    harness.dispatch(request).await.assert_refused(StatusCode::FORBIDDEN, "bad_origin");
    request = Request::builder()
        .method(Method::GET)
        .uri("/api/v1/state")
        .header(header::AUTHORIZATION, format!("Basic {token}"))
        .body(Body::empty())
        .unwrap();
    harness.dispatch(request).await.assert_refused(StatusCode::UNAUTHORIZED, "invalid_token");

    // The exchange needs no Origin, but a browser on another origin is refused.
    let evil_exchange =
        harness.send(Method::POST, EXCHANGE, None, Some(EVIL_ORIGIN), Some(json!({ "code": "ABCD-EFGH" }))).await;
    evil_exchange.assert_refused(StatusCode::FORBIDDEN, "bad_origin");
    exchange(&harness, "ABCD-EFGH", None).await.assert_refused(StatusCode::FORBIDDEN, "invalid_code");
}

#[tokio::test]
async fn a_display_reaches_only_its_routes() {
    let (harness, _owner, _cookie, token, _id) = paired("Hall display").await;
    for path in [
        "/api/v1/audit",
        "/api/v1/displays",
        "/api/v1/passkeys",
        "/api/v1/sessions",
        "/api/v1/events",
        "/api/v1/users",
        "/api/v1/memory",
        "/api/v1/session",
    ] {
        display_get(&harness, path, &token).await.assert_refused(StatusCode::FORBIDDEN, "display_not_allowed");
    }
    let refused = harness.audit_count("refused: display_not_allowed");
    assert_eq!(refused, 8, "each refusal is audited");
    let routes: Vec<String> = audit_rows(&harness, "access.display").into_iter().map(|(route, _, _)| route).collect();
    assert!(routes.contains(&"/api/v1/audit".to_string()), "{routes:?}");
}

#[tokio::test]
async fn the_exchange_answers_a_few_attempts_a_minute() {
    let (harness, mut owner, cookie) = Harness::signed_in().await;
    for _ in 0..EXCHANGES_PER_MINUTE {
        exchange(&harness, "ABCD-EFGH", None).await.assert_refused(StatusCode::FORBIDDEN, "invalid_code");
    }
    let code = pair(&harness, &cookie, &mut owner, None).await;
    // Even the right code waits now.
    exchange(&harness, &code, None).await.assert_refused(StatusCode::TOO_MANY_REQUESTS, "too_many_attempts");
    harness.advance(MINUTE_MS);
    exchange(&harness, &code, None).await.assert_ok();
}

#[tokio::test]
async fn only_the_owner_pairs_and_revokes() {
    let (harness, mut owner, cookie, _token, id) = paired("Hall display").await;
    let (_family, family_cookie, _) = harness.add_family(&cookie, &mut owner, "Bob").await;
    harness
        .prepare(&family_cookie, "display.pair", "new", json!({}))
        .await
        .assert_refused(StatusCode::FORBIDDEN, "owner_only");
    let revoked =
        harness.send(Method::DELETE, &format!("/api/v1/displays/{id}"), Some(&family_cookie), Some(ORIGIN), None).await;
    revoked.assert_refused(StatusCode::FORBIDDEN, "owner_only");
    // A display's own person cannot be removed as a family member either.
    let user =
        harness.get("/api/v1/displays", &cookie).await.body["displays"][0]["user_id"].as_str().unwrap().to_string();
    harness
        .prepare(&cookie, "user.remove", &user, json!({}))
        .await
        .assert_refused(StatusCode::UNPROCESSABLE_ENTITY, "invalid_target");
}

#[test]
fn the_document_lists_the_display_scheme_on_exactly_the_routes_a_display_reaches() {
    let mut listed = Vec::new();
    for (path, item) in document()["paths"].as_object().unwrap() {
        for (method, operation) in item.as_object().unwrap() {
            let display = operation["security"].as_array().is_some_and(|requirements| {
                requirements.iter().any(|requirement| requirement.get("display").is_some())
            });
            if display {
                listed.push((method.to_uppercase(), path.clone()));
            }
        }
    }
    listed.sort();
    let mut expected: Vec<(String, String)> =
        DISPLAY_ROUTES.iter().map(|(method, path)| (method.to_string(), path.to_string())).collect();
    expected.sort();
    assert_eq!(listed, expected);
    assert_eq!(document()["components"]["securitySchemes"]["display"]["scheme"], json!("bearer"));
}
