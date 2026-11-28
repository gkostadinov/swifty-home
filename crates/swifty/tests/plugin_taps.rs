//! A plugin's own action with a tap: the owner lets the Proxmox host's mode switch
//! (which its plugin asks the passkey for) run with a tap to confirm on that
//! integration, and gives one wall display the host's mode in full. That display then
//! sees the switch in its catalog with its tier 2 flow, reads the mode, and switches it
//! with prepare and confirm; another display, or the same one before the owner chose a
//! tap, cannot. The choice itself needs the owner's passkey, and goes back as easily.

mod common;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use common::devices::*;
use common::*;
use serde_json::{json, Value};
use webauthn_authenticator_rs::softpasskey::SoftPasskey;

const MODE: &str = "pve-mode";
const SWITCH: &str = "pve-mode.switch";
const INSTANCE: &str = "pvemode";

struct Display {
    token: String,
    person: String,
}

/// A live hub with the Proxmox mode integration pointed at its mock adapter, a
/// signed-in owner, and the adapter (in Default mode).
async fn house() -> (Harness, SoftPasskey, String, MockPveMode) {
    let adapter = MockPveMode::start().await;
    let url = adapter.http.url.clone();
    let harness = Harness::with_site(|site| {
        site.live = true;
        site.timing.poll_ms = 5;
        site.add(INSTANCE, "pve-mode", json!({ "url": url }));
        site.secret(INSTANCE, "token", PVE_MODE_TOKEN);
    });
    let (owner, cookie) = harness.sign_in().await;
    (harness, owner, cookie, adapter)
}

async fn pair(harness: &Harness, cookie: &str, owner: &mut SoftPasskey, name: &str) -> Display {
    let done = harness.critical(cookie, owner, "display.pair", "new", json!({})).await;
    done.assert_ok();
    let code = done.body["display_pairing"]["code"].as_str().unwrap().to_string();
    let body = json!({ "code": code, "name": name });
    let exchanged = harness.send(Method::POST, "/api/v1/auth/display/exchange", None, None, Some(body)).await;
    exchanged.assert_ok();
    Display {
        token: exchanged.body["token"].as_str().unwrap().to_string(),
        person: exchanged.body["display"]["user_id"].as_str().unwrap().to_string(),
    }
}

async fn bearer(harness: &Harness, method: Method, path: &str, token: &str, body: Option<Value>) -> Resp {
    let mut request =
        Request::builder().method(method).uri(path).header(header::AUTHORIZATION, format!("Bearer {token}"));
    let body = match body {
        Some(value) => {
            request = request.header(header::CONTENT_TYPE, "application/json");
            Body::from(value.to_string())
        }
        None => Body::empty(),
    };
    harness.dispatch(request.body(body).unwrap()).await
}

fn switch_to(mode: &str) -> Value {
    json!({ "action": SWITCH, "target": MODE, "params": { "mode": mode } })
}

async fn display_prepare(harness: &Harness, display: &Display, mode: &str) -> Resp {
    bearer(harness, Method::POST, "/api/v1/actions/prepare", &display.token, Some(switch_to(mode))).await
}

async fn display_confirm(harness: &Harness, display: &Display, prepared: &Resp) -> Resp {
    let body = &prepared.body;
    let confirm = json!({
        "prepared_id": body["prepared_id"],
        "action": body["action"],
        "target": body["target"],
        "params": body["params"],
        "confirmation": body["confirmation"],
    });
    bearer(harness, Method::POST, "/api/v1/actions/confirm", &display.token, Some(confirm)).await
}

/// The catalog entry of the switch for whoever holds this token, if it is listed.
async fn switch_entry(harness: &Harness, token: &str) -> Option<Value> {
    let catalog = bearer(harness, Method::GET, "/api/v1/catalog", token, None).await;
    catalog.assert_ok();
    catalog.body["actions"].as_array().unwrap().iter().find(|entry| entry["id"] == json!(SWITCH)).cloned()
}

async fn give(harness: &Harness, cookie: &str, person: &str, sharing: &str) -> Resp {
    let path = format!("/api/v1/devices/{MODE}/sharing/{person}");
    harness.send(Method::PUT, &path, Some(cookie), Some(ORIGIN), Some(json!({ "sharing": sharing }))).await
}

async fn choose(harness: &Harness, cookie: &str, owner: &mut SoftPasskey, confirm: &str) -> Resp {
    let params = json!({ "action": SWITCH, "confirm": confirm });
    harness.critical(cookie, owner, "plugin.action_confirm", INSTANCE, params).await
}

/// How the instance says its switch is confirmed now.
async fn confirm_of(harness: &Harness, cookie: &str) -> Value {
    let plugins = harness.get("/api/v1/plugins", cookie).await;
    plugins.assert_ok();
    let instance = plugins.body["instances"].as_array().unwrap().iter().find(|i| i["id"] == json!(INSTANCE)).unwrap();
    let action = instance["actions"].as_array().unwrap().iter().find(|a| a["id"] == json!(SWITCH)).unwrap();
    assert_eq!(action["can_tap"], json!(true));
    action["confirm"].clone()
}

#[tokio::test]
async fn a_display_given_the_mode_in_full_switches_it_with_a_tap_once_the_owner_allows_it() {
    let (harness, mut owner, cookie, adapter) = house().await;
    let partner = pair(&harness, &cookie, &mut owner, "Mosaico · Partner").await;
    let guest = pair(&harness, &cookie, &mut owner, "Mosaico · Guest").await;

    // As shipped: the switch needs the passkey, and no display has the host's mode.
    assert_eq!(confirm_of(&harness, &cookie).await, json!("passkey"));
    assert_eq!(switch_entry(&harness, &partner.token).await, None);

    // In full, still with the passkey: the display reads the mode and cannot switch it.
    give(&harness, &cookie, &partner.person, "full").await.assert_ok();
    give(&harness, &cookie, &guest.person, "see").await.assert_ok();
    let state = bearer(&harness, Method::GET, &format!("/api/v1/state/{MODE}"), &partner.token, None).await;
    state.assert_ok();
    assert_eq!(state.body["state"]["kind"], json!("custom"), "{}", state.text);
    assert_eq!(state.body["state"]["fields"]["mode"], json!("default"), "{}", state.text);
    assert_eq!(switch_entry(&harness, &partner.token).await, None, "a passkey action stays the owner's");
    display_prepare(&harness, &partner, "ai").await.assert_refused(StatusCode::FORBIDDEN, "display_not_allowed");

    // A display cannot make the choice: it needs the owner's passkey.
    let body = json!({ "action": "plugin.action_confirm", "target": INSTANCE, "params": { "action": SWITCH, "confirm": "tap" } });
    let refused = bearer(&harness, Method::POST, "/api/v1/actions/prepare", &partner.token, Some(body)).await;
    assert_eq!(refused.status, StatusCode::FORBIDDEN, "{}", refused.text);

    // The owner lets it run with a tap, with the passkey.
    let chosen = choose(&harness, &cookie, &mut owner, "tap").await;
    chosen.assert_ok();
    assert_eq!(chosen.phase(), "confirmed", "{}", chosen.text);
    assert_eq!(confirm_of(&harness, &cookie).await, json!("tap"));

    // The partner's display: listed with its target, its parameter and the tap flow.
    let entry = switch_entry(&harness, &partner.token).await.expect("listed for the display given it in full");
    assert_eq!(entry["targets"], json!([MODE]));
    assert_eq!(entry["flow"], json!("prepare_confirm"));
    assert_eq!(entry["tier"], json!(2));
    assert_eq!(entry["params"][0]["name"], json!("mode"));
    assert_eq!(entry["params"][0]["required"], json!(true));
    assert_eq!(entry["params"][0]["schema"], json!({ "type": "enum", "values": ["default", "ai"] }));
    assert_eq!(entry["tier_name"], json!("consequential"));
    assert_eq!(
        (entry["target_kind"].clone(), entry["class"].clone(), entry["requires"].clone()),
        (json!("capable"), json!("other"), json!("custom"))
    );
    assert_eq!(entry["idempotent"], json!(false));
    assert_eq!(entry["label"], json!("Switch host mode"));
    // Run directly, it asks for its confirmation; prepared and confirmed, it switches.
    let direct = bearer(&harness, Method::POST, "/api/v1/actions/execute", &partner.token, Some(switch_to("ai"))).await;
    direct.assert_refused(StatusCode::FORBIDDEN, "confirmation_required");
    let prepared = display_prepare(&harness, &partner, "ai").await;
    prepared.assert_ok();
    assert_eq!(prepared.body["needs"], json!("tap"), "{}", prepared.text);
    let done = display_confirm(&harness, &partner, &prepared).await;
    done.assert_ok();
    assert_eq!(done.phase(), "confirmed", "{}", done.text);
    assert_eq!(adapter.mode.lock().unwrap().as_str(), "ai");
    let state = bearer(&harness, Method::GET, &format!("/api/v1/state/{MODE}"), &partner.token, None).await;
    assert_eq!(state.body["state"]["fields"]["mode"], json!("ai"));

    // The guest's display sees the mode and does not get the switch.
    assert_eq!(switch_entry(&harness, &guest.token).await, None);
    display_prepare(&harness, &guest, "default").await.assert_refused(StatusCode::FORBIDDEN, "owner_only");
    let state = bearer(&harness, Method::GET, &format!("/api/v1/state/{MODE}"), &guest.token, None).await;
    state.assert_ok();
    // Control is not enough for an action a plugin added.
    give(&harness, &cookie, &guest.person, "control").await.assert_ok();
    display_prepare(&harness, &guest, "default").await.assert_refused(StatusCode::FORBIDDEN, "owner_only");

    // The owner switches with a tap too now.
    let owner_entry = switch_entry_for_owner(&harness, &cookie).await;
    assert_eq!(owner_entry["flow"], json!("prepare_confirm"));

    // Back to the passkey: a tap prepared before stops working, and the display is
    // refused again. (Past the window in which a repeat counts as a duplicate.)
    harness.advance(10_001);
    let early = display_prepare(&harness, &partner, "default").await;
    early.assert_ok();
    choose(&harness, &cookie, &mut owner, "passkey").await.assert_ok();
    assert_eq!(confirm_of(&harness, &cookie).await, json!("passkey"));
    let late = display_confirm(&harness, &partner, &early).await;
    assert!(!late.status.is_success(), "{}", late.text);
    assert_eq!(adapter.mode.lock().unwrap().as_str(), "ai", "nothing switched");
    display_prepare(&harness, &partner, "default").await.assert_refused(StatusCode::FORBIDDEN, "display_not_allowed");
    assert_eq!(switch_entry(&harness, &partner.token).await, None);
}

async fn switch_entry_for_owner(harness: &Harness, cookie: &str) -> Value {
    let catalog = harness.get("/api/v1/catalog", cookie).await;
    catalog.body["actions"].as_array().unwrap().iter().find(|entry| entry["id"] == json!(SWITCH)).cloned().unwrap()
}

#[tokio::test]
async fn full_is_only_for_one_person_and_a_device_with_its_own_actions() {
    let (harness, mut owner, cookie, _adapter) = house().await;
    let display = pair(&harness, &cookie, &mut owner, "Mosaico · Owner").await;

    // Not for everyone at once.
    let path = format!("/api/v1/devices/{MODE}/sharing");
    let everyone =
        harness.send(Method::PUT, &path, Some(&cookie), Some(ORIGIN), Some(json!({ "sharing": "full" }))).await;
    assert_eq!(everyone.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", everyone.text);
    // Not for a device whose integration added nothing.
    let light = harness
        .send(
            Method::PUT,
            &format!("/api/v1/devices/bulb1/sharing/{}", display.person),
            Some(&cookie),
            Some(ORIGIN),
            Some(json!({ "sharing": "full" })),
        )
        .await;
    assert!(
        light.status == StatusCode::UNPROCESSABLE_ENTITY || light.status == StatusCode::NOT_FOUND,
        "{}",
        light.text
    );

    // Only an action of this integration's own, and one the hub lets run with a tap.
    let prepared = harness
        .prepare(&cookie, "plugin.action_confirm", INSTANCE, json!({ "action": "light.power", "confirm": "tap" }))
        .await;
    assert_eq!(prepared.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", prepared.text);
    let unknown = harness
        .prepare(&cookie, "plugin.action_confirm", "nosuch", json!({ "action": SWITCH, "confirm": "tap" }))
        .await;
    assert!(!unknown.status.is_success(), "{}", unknown.text);

    // The choice is audited as the owner's run, and a person's level of their own too.
    choose(&harness, &cookie, &mut owner, "tap").await.assert_ok();
    give(&harness, &cookie, &display.person, "full").await.assert_ok();
    let devices = harness.get("/api/v1/devices", &cookie).await;
    let mode = devices.body["devices"].as_array().unwrap().iter().find(|d| d["target"] == json!(MODE)).unwrap().clone();
    assert_eq!(mode["sharing"], json!("hidden"));
    assert_eq!(mode["sharing_by_person"], json!({ display.person.clone(): "full" }));
    assert!(harness.audit_has("confirmed"));
    let report = harness.app.store.with(|conn| harness.app.verify_audit(conn)).unwrap();
    assert!(report.ok, "{report:?}");
}
