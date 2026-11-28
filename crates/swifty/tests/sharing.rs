//! Sharing devices with family members and wall displays: a paired display sees and
//! controls a socket and an air conditioner the owner shares, and is refused one the
//! owner does not; what is only seen runs nothing; a hidden light drops out of the
//! house-wide actions too; and only the owner chooses.

mod common;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use common::*;
use serde_json::{json, Value};
use webauthn_authenticator_rs::softpasskey::SoftPasskey;

const SOCKET: &str = "plug-bf0123456789abcdef";
const OTHER_SOCKET: &str = "plug-bf0123456789abcdef-usb";
const AIRCON: &str = "ac-0a1b2c3d-1111-2222-3333-444455556666";

/// The house with two sockets and an air conditioner in their instances' configs,
/// a signed-in owner and a paired display: the harness, the owner's passkey and
/// cookie, and the display's token.
async fn house_with_a_display() -> (Harness, SoftPasskey, String, String) {
    let rows = |rows: Value| json!({ "devices": rows });
    let harness = Harness::with_house(
        Vec::new(),
        |house| {
            for instance in &mut house.instances {
                match instance.id.as_str() {
                    "tuya" => {
                        instance.config = rows(json!([
                            { "id": SOCKET, "class": "plug", "name": "Kettle", "target": SOCKET },
                            { "id": OTHER_SOCKET, "class": "plug", "name": "Heater", "target": OTHER_SOCKET },
                        ]))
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
    let (mut owner, cookie) = harness.sign_in().await;
    let done = harness.critical(&cookie, &mut owner, "display.pair", "new", json!({ "name": "Hall display" })).await;
    done.assert_ok();
    let code = done.body["display_pairing"]["code"].as_str().unwrap().to_string();
    let exchanged =
        harness.send(Method::POST, "/api/v1/auth/display/exchange", None, None, Some(json!({ "code": code }))).await;
    exchanged.assert_ok();
    let token = exchanged.body["token"].as_str().unwrap().to_string();
    (harness, owner, cookie, token)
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

async fn display_run(harness: &Harness, token: &str, action: &str, target: &str, params: Value) -> Resp {
    let body = json!({ "action": action, "target": target, "params": params });
    bearer(harness, Method::POST, "/api/v1/actions/execute", token, Some(body)).await
}

async fn share(harness: &Harness, cookie: &str, target: &str, sharing: Value) -> Resp {
    let path = format!("/api/v1/devices/{target}/sharing");
    harness.send(Method::PUT, &path, Some(cookie), Some(ORIGIN), Some(json!({ "sharing": sharing }))).await
}

fn targets(listing: &Resp) -> Vec<String> {
    listing.body["devices"].as_array().unwrap().iter().map(|d| d["target"].as_str().unwrap().to_string()).collect()
}

/// The targets the catalog lists for an action, or `None` when it is not listed.
fn catalog_targets(catalog: &Resp, action: &str) -> Option<Vec<String>> {
    catalog.body["actions"].as_array().unwrap().iter().find(|entry| entry["id"] == json!(action)).map(|entry| {
        entry["targets"].as_array().unwrap().iter().map(|target| target.as_str().unwrap().to_string()).collect()
    })
}

#[tokio::test]
async fn a_display_controls_the_socket_and_air_conditioner_the_owner_shares_and_nothing_else() {
    let (harness, _owner, cookie, token) = house_with_a_display().await;

    // Nothing shared yet: the display neither lists nor runs them, as before.
    let devices = bearer(&harness, Method::GET, "/api/v1/devices", &token, None).await;
    devices.assert_ok();
    for target in [SOCKET, OTHER_SOCKET, AIRCON] {
        assert!(!targets(&devices).contains(&target.to_string()), "{target}: {}", devices.text);
    }
    let catalog = bearer(&harness, Method::GET, "/api/v1/catalog", &token, None).await;
    assert_eq!(catalog_targets(&catalog, "plug.power"), None);
    assert_eq!(catalog_targets(&catalog, "ac.temperature"), None);
    display_run(&harness, &token, "plug.power", SOCKET, json!({ "on": true }))
        .await
        .assert_refused(StatusCode::FORBIDDEN, "owner_only");
    display_run(&harness, &token, "ac.power", AIRCON, json!({ "on": true }))
        .await
        .assert_refused(StatusCode::FORBIDDEN, "owner_only");
    let state = bearer(&harness, Method::GET, &format!("/api/v1/state/{AIRCON}"), &token, None).await;
    state.assert_refused(StatusCode::FORBIDDEN, "owner_only");

    // The owner shares one socket and the air conditioner.
    let shared = share(&harness, &cookie, SOCKET, json!("control")).await;
    shared.assert_ok();
    assert_eq!(
        shared.body,
        json!({ "target": SOCKET, "sharing": "control", "sharing_default": "hidden", "chosen": true })
    );
    share(&harness, &cookie, AIRCON, json!("control")).await.assert_ok();

    let devices = bearer(&harness, Method::GET, "/api/v1/devices", &token, None).await;
    let listed = targets(&devices);
    assert!(listed.contains(&SOCKET.to_string()) && listed.contains(&AIRCON.to_string()), "{}", devices.text);
    assert!(!listed.contains(&OTHER_SOCKET.to_string()), "the other socket stays the owner's");
    assert!(!devices.text.contains("sharing"), "a display is not told how things are shared: {}", devices.text);
    let state = bearer(&harness, Method::GET, "/api/v1/state", &token, None).await;
    assert!(state.body["devices"][SOCKET].is_object() && state.body["devices"][AIRCON].is_object(), "{}", state.text);
    assert!(state.body["devices"].get(OTHER_SOCKET).is_none());
    let catalog = bearer(&harness, Method::GET, "/api/v1/catalog", &token, None).await;
    assert_eq!(catalog_targets(&catalog, "plug.power"), Some(vec![SOCKET.to_string()]));
    for action in ["ac.power", "ac.mode", "ac.temperature", "ac.fan"] {
        assert_eq!(catalog_targets(&catalog, action), Some(vec![AIRCON.to_string()]), "{action}");
    }

    // It runs every control the display draws for them.
    for (action, target, params) in [
        ("plug.power", SOCKET, json!({ "on": true })),
        ("ac.power", AIRCON, json!({ "on": true })),
        ("ac.mode", AIRCON, json!({ "mode": "cool" })),
        ("ac.temperature", AIRCON, json!({ "celsius": 22 })),
        ("ac.fan", AIRCON, json!({ "fan": "auto" })),
    ] {
        let done = display_run(&harness, &token, action, target, params).await;
        done.assert_ok();
        assert_eq!(done.phase(), "confirmed", "{action}: {}", done.text);
    }
    assert_eq!(harness.devices.command_count(SOCKET), 1);
    assert_eq!(harness.devices.command_count(AIRCON), 4);

    // The socket it was not given is refused, and nothing reaches it.
    display_run(&harness, &token, "plug.power", OTHER_SOCKET, json!({ "on": true }))
        .await
        .assert_refused(StatusCode::FORBIDDEN, "owner_only");
    assert_eq!(harness.devices.command_count(OTHER_SOCKET), 0);

    // Seen only: listed and read, and nothing runs.
    share(&harness, &cookie, SOCKET, json!("see")).await.assert_ok();
    let devices = bearer(&harness, Method::GET, "/api/v1/devices", &token, None).await;
    assert!(targets(&devices).contains(&SOCKET.to_string()));
    bearer(&harness, Method::GET, &format!("/api/v1/state/{SOCKET}"), &token, None).await.assert_ok();
    display_run(&harness, &token, "plug.power", SOCKET, json!({ "on": false }))
        .await
        .assert_refused(StatusCode::FORBIDDEN, "owner_only");
    let catalog = bearer(&harness, Method::GET, "/api/v1/catalog", &token, None).await;
    assert_eq!(catalog_targets(&catalog, "plug.power"), None);
    assert_eq!(harness.devices.command_count(SOCKET), 1);

    // Every row names the display, and every change the owner.
    let report = harness.app.store.with(|conn| harness.app.verify_audit(conn)).unwrap();
    assert!(report.ok, "{report:?}");
    assert!(harness.audit_count("refused: owner_only") >= 4);
}

#[tokio::test]
async fn a_family_member_gets_the_same_sharing_as_a_display() {
    let (harness, mut owner, cookie, _token) = house_with_a_display().await;
    let (_family, family, _) = harness.add_family(&cookie, &mut owner, "Bob").await;
    harness
        .execute(&family, "ac.temperature", AIRCON, json!({ "celsius": 21 }))
        .await
        .assert_refused(StatusCode::FORBIDDEN, "owner_only");
    share(&harness, &cookie, AIRCON, json!("control")).await.assert_ok();
    let done = harness.execute(&family, "ac.temperature", AIRCON, json!({ "celsius": 21 })).await;
    assert_eq!(done.phase(), "confirmed", "{}", done.text);
    assert!(targets(&harness.get("/api/v1/devices", &family).await).contains(&AIRCON.to_string()));
}

#[tokio::test]
async fn the_owner_sees_each_level_and_goes_back_to_the_default() {
    let (harness, _owner, cookie, _token) = house_with_a_display().await;
    let devices = harness.get("/api/v1/devices", &cookie).await;
    let find = |devices: &Resp, target: &str| {
        devices.body["devices"].as_array().unwrap().iter().find(|d| d["target"] == json!(target)).cloned().unwrap()
    };
    let socket = find(&devices, SOCKET);
    assert_eq!((socket["sharing"].clone(), socket["sharing_default"].clone()), (json!("hidden"), json!("hidden")));
    assert_eq!(socket["audience"], json!("owner"));
    let bulb = find(&devices, "bulb1");
    assert_eq!((bulb["sharing"].clone(), bulb["sharing_default"].clone()), (json!("control"), json!("control")));

    share(&harness, &cookie, SOCKET, json!("control")).await.assert_ok();
    let socket = find(&harness.get("/api/v1/devices", &cookie).await, SOCKET);
    assert_eq!((socket["sharing"].clone(), socket["audience"].clone()), (json!("control"), json!("family")));

    // Choosing the default, or nothing, stores nothing.
    let back = share(&harness, &cookie, SOCKET, json!("hidden")).await;
    assert_eq!((back.body["sharing"].clone(), back.body["chosen"].clone()), (json!("hidden"), json!(false)));
    share(&harness, &cookie, AIRCON, json!("see")).await.assert_ok();
    let back = share(&harness, &cookie, AIRCON, Value::Null).await;
    assert_eq!((back.body["sharing"].clone(), back.body["chosen"].clone()), (json!("hidden"), json!(false)));
    let rows: i64 = harness
        .app
        .store
        .with(|conn| conn.query_row("SELECT COUNT(*) FROM device_sharing", [], |row| row.get(0)))
        .unwrap();
    assert_eq!(rows, 0);

    // Audited as an arrangement, with the level.
    let audited: Vec<String> = harness
        .app
        .store
        .with(|conn| {
            let mut statement =
                conn.prepare("SELECT params FROM audit_log WHERE action = 'device.sharing' ORDER BY seq")?;
            let rows = statement.query_map([], |row| row.get(0))?;
            rows.collect::<rusqlite::Result<Vec<String>>>()
        })
        .unwrap();
    assert_eq!(audited.len(), 4, "{audited:?}");
    assert!(audited[0].contains("\"control\""), "{audited:?}");
}

#[tokio::test]
async fn only_the_owner_shares() {
    let (harness, mut owner, cookie, token) = house_with_a_display().await;
    let (_family, family, _) = harness.add_family(&cookie, &mut owner, "Bob").await;
    share(&harness, &family, SOCKET, json!("control")).await.assert_refused(StatusCode::FORBIDDEN, "owner_only");
    let path = format!("/api/v1/devices/{SOCKET}/sharing");
    let from_display = bearer(&harness, Method::PUT, &path, &token, Some(json!({ "sharing": "control" }))).await;
    // Refused before it gets that far: a display only writes through the action routes.
    assert_eq!(from_display.status, StatusCode::FORBIDDEN, "{}", from_display.text);
    share(&harness, &cookie, "ghost", json!("control")).await.assert_refused(StatusCode::NOT_FOUND, "unknown_device");
    let odd = share(&harness, &cookie, SOCKET, json!("everyone")).await;
    assert!(odd.status.is_client_error(), "{}", odd.text);
    let rows: i64 = harness
        .app
        .store
        .with(|conn| conn.query_row("SELECT COUNT(*) FROM device_sharing", [], |row| row.get(0)))
        .unwrap();
    assert_eq!(rows, 0, "nothing was stored");
    display_run(&harness, &token, "plug.power", SOCKET, json!({ "on": true }))
        .await
        .assert_refused(StatusCode::FORBIDDEN, "owner_only");
}

#[tokio::test]
async fn a_light_the_owner_hides_drops_out_of_every_light_and_room() {
    let (harness, _owner, cookie, token) = house_with_a_display().await;
    share(&harness, &cookie, "bulb1", json!("hidden")).await.assert_ok();

    let devices = bearer(&harness, Method::GET, "/api/v1/devices", &token, None).await;
    assert!(!targets(&devices).contains(&"bulb1".to_string()) && targets(&devices).contains(&"bulb2".to_string()));
    display_run(&harness, &token, "light.power", "bulb1", json!({ "on": false }))
        .await
        .assert_refused(StatusCode::FORBIDDEN, "owner_only");

    // "All lights off" from the display leaves the hidden light alone.
    let done = display_run(&harness, &token, "lights.power", "all_bulbs", json!({ "on": false })).await;
    done.assert_ok();
    assert_eq!(harness.devices.command_count("bulb1"), 0, "{}", done.text);
    assert!(harness.devices.command_count("bulb2") > 0);

    // The owner's reaches it as always.
    let done = harness.execute(&cookie, "lights.power", "all_bulbs", json!({ "on": false })).await;
    done.assert_ok();
    assert_eq!(harness.devices.command_count("bulb1"), 1);
}

#[tokio::test]
async fn the_printers_emergency_stop_stays_the_owners_until_it_is_shared() {
    let (harness, _owner, cookie, token) = house_with_a_display().await;
    display_run(&harness, &token, "print.estop", "printer", json!({}))
        .await
        .assert_refused(StatusCode::FORBIDDEN, "owner_only");
    share(&harness, &cookie, "printer", json!("control")).await.assert_ok();
    let done = display_run(&harness, &token, "print.estop", "printer", json!({})).await;
    done.assert_ok();
    // Sharing never lends a display the passkey a critical action needs.
    share(&harness, &cookie, "vm100", json!("control")).await.assert_ok();
    display_run(&harness, &token, "vm.stop", "vm100", json!({}))
        .await
        .assert_refused(StatusCode::FORBIDDEN, "display_not_allowed");
    assert_eq!(harness.devices.command_count("vm100"), 0);
}
