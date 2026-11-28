//! Sharing person by person: two wall displays paired from one board, one per
//! profile, get different levels for the same devices. Each sees, reads and runs
//! only what it is given, a house-wide action from each reaches only what each
//! controls, the owner sees every level, a family member can have one too, and a
//! level goes with the display when it is revoked.

mod common;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use common::*;
use serde_json::{json, Value};
use webauthn_authenticator_rs::softpasskey::SoftPasskey;

const SOCKET: &str = "plug-bf0123456789abcdef";
const AIRCON: &str = "ac-0a1b2c3d-1111-2222-3333-444455556666";

/// A paired display: its token and its person id.
struct Display {
    token: String,
    person: String,
}

/// The house with a socket and an air conditioner, and a signed-in owner.
async fn house() -> (Harness, SoftPasskey, String) {
    let rows = |rows: Value| json!({ "devices": rows });
    let harness = Harness::with_house(
        Vec::new(),
        |house| {
            for instance in &mut house.instances {
                match instance.id.as_str() {
                    "tuya" => {
                        instance.config =
                            rows(json!([{ "id": SOCKET, "class": "plug", "name": "Kettle", "target": SOCKET }]))
                    }
                    "toshiba" => {
                        instance.config = rows(
                            json!([{ "id": AIRCON, "class": "aircon", "name": "Air conditioner", "target": AIRCON }]),
                        )
                    }
                    _ => {}
                }
            }
        },
        |_| {},
    );
    let (owner, cookie) = harness.sign_in().await;
    (harness, owner, cookie)
}

/// Pairs a display the way a board pairs one profile: the owner makes a code with
/// no name, and the board sends its own name with the code.
async fn pair(harness: &Harness, cookie: &str, owner: &mut SoftPasskey, name: &str) -> Display {
    let done = harness.critical(cookie, owner, "display.pair", "new", json!({})).await;
    done.assert_ok();
    let code = done.body["display_pairing"]["code"].as_str().unwrap().to_string();
    let body = json!({ "code": code, "name": name });
    let exchanged = harness.send(Method::POST, "/api/v1/auth/display/exchange", None, None, Some(body)).await;
    exchanged.assert_ok();
    assert_eq!(exchanged.body["display"]["name"], json!(name));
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

async fn run(harness: &Harness, display: &Display, action: &str, target: &str, params: Value) -> Resp {
    let body = json!({ "action": action, "target": target, "params": params });
    bearer(harness, Method::POST, "/api/v1/actions/execute", &display.token, Some(body)).await
}

async fn give(harness: &Harness, cookie: &str, target: &str, person: &str, sharing: Value) -> Resp {
    let path = format!("/api/v1/devices/{target}/sharing/{person}");
    harness.send(Method::PUT, &path, Some(cookie), Some(ORIGIN), Some(json!({ "sharing": sharing }))).await
}

async fn listed(harness: &Harness, display: &Display) -> Vec<String> {
    let devices = bearer(harness, Method::GET, "/api/v1/devices", &display.token, None).await;
    devices.assert_ok();
    devices.body["devices"].as_array().unwrap().iter().map(|d| d["target"].as_str().unwrap().to_string()).collect()
}

/// The targets the catalog lists for an action, or `None` when it is not listed.
async fn offered(harness: &Harness, display: &Display, action: &str) -> Option<Vec<String>> {
    let catalog = bearer(harness, Method::GET, "/api/v1/catalog", &display.token, None).await;
    catalog.body["actions"].as_array().unwrap().iter().find(|entry| entry["id"] == json!(action)).map(|entry| {
        entry["targets"].as_array().unwrap().iter().map(|target| target.as_str().unwrap().to_string()).collect()
    })
}

#[tokio::test]
async fn two_displays_from_one_board_get_different_levels() {
    let (harness, mut owner, cookie) = house().await;
    let partner = pair(&harness, &cookie, &mut owner, "Mosaico · Partner").await;
    let guest = pair(&harness, &cookie, &mut owner, "Mosaico · Guest").await;

    // Both are listed for the owner by their pairing names.
    let people = harness.get("/api/v1/sharing/people", &cookie).await;
    people.assert_ok();
    assert_eq!(
        people.body["people"],
        json!([
            { "id": partner.person, "name": "Mosaico · Partner", "kind": "display" },
            { "id": guest.person, "name": "Mosaico · Guest", "kind": "display" },
        ])
    );

    // Before any level of their own, both have exactly what everyone has.
    for display in [&partner, &guest] {
        let seen = listed(&harness, display).await;
        assert!(seen.contains(&"bulb1".to_string()) && !seen.contains(&SOCKET.to_string()), "{seen:?}");
        assert_eq!(offered(&harness, display, "plug.power").await, None);
    }

    // The partner's display gets the kettle and the air conditioner; the guest's
    // loses a light and only sees the air conditioner.
    let given = give(&harness, &cookie, SOCKET, &partner.person, json!("control")).await;
    given.assert_ok();
    assert_eq!(
        given.body,
        json!({
            "target": SOCKET,
            "person": partner.person,
            "name": "Mosaico · Partner",
            "sharing": "control",
            "chosen": true,
            "everyone": "hidden",
        })
    );
    give(&harness, &cookie, AIRCON, &partner.person, json!("control")).await.assert_ok();
    give(&harness, &cookie, "bulb1", &guest.person, json!("hidden")).await.assert_ok();
    give(&harness, &cookie, AIRCON, &guest.person, json!("see")).await.assert_ok();

    // Listed, offered and run: the partner's display.
    let seen = listed(&harness, &partner).await;
    for target in [SOCKET, AIRCON, "bulb1"] {
        assert!(seen.contains(&target.to_string()), "{target}: {seen:?}");
    }
    assert_eq!(offered(&harness, &partner, "plug.power").await, Some(vec![SOCKET.to_string()]));
    run(&harness, &partner, "plug.power", SOCKET, json!({ "on": true })).await.assert_ok();
    run(&harness, &partner, "ac.temperature", AIRCON, json!({ "celsius": 22 })).await.assert_ok();
    run(&harness, &partner, "light.power", "bulb1", json!({ "on": true })).await.assert_ok();

    // The guest's display: no kettle, no first light, the air conditioner to look at.
    let seen = listed(&harness, &guest).await;
    assert!(!seen.contains(&SOCKET.to_string()) && !seen.contains(&"bulb1".to_string()), "{seen:?}");
    assert!(seen.contains(&AIRCON.to_string()) && seen.contains(&"bulb2".to_string()), "{seen:?}");
    assert_eq!(offered(&harness, &guest, "plug.power").await, None);
    assert_eq!(offered(&harness, &guest, "ac.temperature").await, None, "seen only: offered nothing to run");
    let light = offered(&harness, &guest, "light.power").await.unwrap();
    assert!(!light.contains(&"bulb1".to_string()) && light.contains(&"bulb2".to_string()), "{light:?}");
    run(&harness, &guest, "plug.power", SOCKET, json!({ "on": false }))
        .await
        .assert_refused(StatusCode::FORBIDDEN, "owner_only");
    run(&harness, &guest, "ac.temperature", AIRCON, json!({ "celsius": 18 }))
        .await
        .assert_refused(StatusCode::FORBIDDEN, "owner_only");
    run(&harness, &guest, "light.power", "bulb1", json!({ "on": false }))
        .await
        .assert_refused(StatusCode::FORBIDDEN, "owner_only");
    let state = bearer(&harness, Method::GET, "/api/v1/state/bulb1", &guest.token, None).await;
    state.assert_refused(StatusCode::FORBIDDEN, "owner_only");
    bearer(&harness, Method::GET, &format!("/api/v1/state/{AIRCON}"), &guest.token, None).await.assert_ok();

    // "All lights off" from the guest's display leaves its hidden light alone; from
    // the partner's it reaches every light.
    let before = harness.devices.command_count("bulb1");
    run(&harness, &guest, "lights.power", "all_bulbs", json!({ "on": false })).await.assert_ok();
    assert_eq!(harness.devices.command_count("bulb1"), before, "the guest's hidden light");
    run(&harness, &partner, "lights.power", "all_bulbs", json!({ "on": false })).await.assert_ok();
    assert_eq!(harness.devices.command_count("bulb1"), before + 1);

    // The owner sees every level, by person.
    let devices = harness.get("/api/v1/devices", &cookie).await;
    let device = |target: &str| {
        devices.body["devices"].as_array().unwrap().iter().find(|d| d["target"] == json!(target)).unwrap().clone()
    };
    assert_eq!(device(SOCKET)["sharing"], json!("hidden"));
    assert_eq!(device(SOCKET)["sharing_by_person"], json!({ partner.person.clone(): "control" }));
    assert_eq!(
        device(AIRCON)["sharing_by_person"],
        json!({ partner.person.clone(): "control", guest.person.clone(): "see" })
    );
    assert_eq!(device("bulb2")["sharing_by_person"], json!({}));
    let shown = bearer(&harness, Method::GET, "/api/v1/devices", &partner.token, None).await;
    assert!(shown.body["devices"][0].get("sharing_by_person").is_none(), "a display is not told anyone's levels");

    // Back to the same as everyone: the kettle leaves the partner's display.
    let back = give(&harness, &cookie, SOCKET, &partner.person, Value::Null).await;
    back.assert_ok();
    assert_eq!((back.body["sharing"].clone(), back.body["chosen"].clone()), (json!("hidden"), json!(false)));
    assert!(!listed(&harness, &partner).await.contains(&SOCKET.to_string()));
    run(&harness, &partner, "plug.power", SOCKET, json!({ "on": false }))
        .await
        .assert_refused(StatusCode::FORBIDDEN, "owner_only");

    // Every change is audited with the person, and the chain still verifies.
    let audited: Vec<String> = harness
        .app
        .store
        .with(|conn| -> rusqlite::Result<Vec<String>> {
            let mut statement =
                conn.prepare("SELECT params FROM audit_log WHERE action = 'device.sharing' ORDER BY seq")?;
            let rows = statement.query_map([], |row| row.get(0))?;
            rows.collect()
        })
        .unwrap();
    assert_eq!(audited.len(), 5, "{audited:?}");
    assert!(audited[0].contains(&partner.person) && audited[0].contains("\"control\""), "{audited:?}");
    assert!(audited[4].contains("\"sharing\":null"), "{audited:?}");
    let report = harness.app.store.with(|conn| harness.app.verify_audit(conn)).unwrap();
    assert!(report.ok, "{report:?}");

    // Revoking the guest's display takes its levels with it.
    let displays = harness.get("/api/v1/displays", &cookie).await;
    let id =
        displays.body["displays"].as_array().unwrap().iter().find(|d| d["user_id"] == json!(guest.person)).unwrap()
            ["id"]
            .as_str()
            .unwrap()
            .to_string();
    let path = format!("/api/v1/displays/{id}");
    harness.send(Method::DELETE, &path, Some(&cookie), Some(ORIGIN), None).await.assert_ok();
    let left: i64 = harness
        .app
        .store
        .with(|conn| {
            conn.query_row("SELECT COUNT(*) FROM person_sharing WHERE user_id = ?1", [&guest.person], |row| row.get(0))
        })
        .unwrap();
    assert_eq!(left, 0);
    let people = harness.get("/api/v1/sharing/people", &cookie).await;
    assert_eq!(people.body["people"].as_array().unwrap().len(), 1);
    give(&harness, &cookie, "bulb2", &guest.person, json!("hidden"))
        .await
        .assert_refused(StatusCode::NOT_FOUND, "unknown_person");
}

#[tokio::test]
async fn a_family_member_can_have_a_level_of_their_own_and_only_the_owner_gives_one() {
    let (harness, mut owner, cookie) = house().await;
    let (_bob, bob, bob_id) = harness.add_family(&cookie, &mut owner, "Bob").await;
    let display = pair(&harness, &cookie, &mut owner, "Mosaico · Owner").await;

    let people = harness.get("/api/v1/sharing/people", &cookie).await;
    assert_eq!(
        people.body["people"],
        json!([
            { "id": bob_id, "name": "Bob", "kind": "family" },
            { "id": display.person, "name": "Mosaico · Owner", "kind": "display" },
        ]),
        "family first, then displays"
    );

    give(&harness, &cookie, AIRCON, &bob_id, json!("control")).await.assert_ok();
    harness.execute(&bob, "ac.power", AIRCON, json!({ "on": true })).await.assert_ok();
    run(&harness, &display, "ac.power", AIRCON, json!({ "on": false }))
        .await
        .assert_refused(StatusCode::FORBIDDEN, "owner_only");

    // A level of their own outlasts a change of everyone's.
    let path = format!("/api/v1/devices/{AIRCON}/sharing");
    let hidden = json!({ "sharing": "hidden" });
    harness.send(Method::PUT, &path, Some(&cookie), Some(ORIGIN), Some(hidden)).await.assert_ok();
    harness.execute(&bob, "ac.power", AIRCON, json!({ "on": false })).await.assert_ok();

    // Only the owner gives levels, never to the owner, and only for a known device.
    give(&harness, &bob, AIRCON, &bob_id, json!("control")).await.assert_refused(StatusCode::FORBIDDEN, "owner_only");
    let owner_id = harness.get("/api/v1/me", &cookie).await.body["session"]["user_id"].as_str().unwrap().to_string();
    give(&harness, &cookie, AIRCON, &owner_id, json!("hidden"))
        .await
        .assert_refused(StatusCode::NOT_FOUND, "unknown_person");
    give(&harness, &cookie, "no-such-device", &bob_id, json!("see"))
        .await
        .assert_refused(StatusCode::NOT_FOUND, "unknown_device");
    let odd = give(&harness, &cookie, AIRCON, &bob_id, json!("everything")).await;
    assert_eq!(odd.status, StatusCode::UNPROCESSABLE_ENTITY, "{}", odd.text);
    let listing = bearer(&harness, Method::GET, "/api/v1/sharing/people", &display.token, None).await;
    assert_eq!(listing.status, StatusCode::FORBIDDEN, "{}", listing.text);

    // Removing Bob takes his levels with him.
    harness.critical(&cookie, &mut owner, "user.remove", &bob_id, json!({})).await.assert_ok();
    let left: i64 = harness
        .app
        .store
        .with(|conn| {
            conn.query_row("SELECT COUNT(*) FROM person_sharing WHERE user_id = ?1", [&bob_id], |row| row.get(0))
        })
        .unwrap();
    assert_eq!(left, 0);
}
