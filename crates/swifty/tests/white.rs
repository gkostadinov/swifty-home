//! White lights: `light.white` puts a light back to white, a white scene undoes any
//! colour, a brightness with a colour temperature does too, and a wall display may
//! use all of it on the lights it is given.

mod common;

use axum::body::Body;
use axum::http::{header, Method, Request, StatusCode};
use common::*;
use serde_json::{json, Value};
use swifty_plugin_api::State;

fn colour_of(harness: &Harness, target: &str) -> (bool, bool) {
    match harness.devices.state(target) {
        Some(State::Light { on, color, .. }) => (on, color),
        other => panic!("{target} is {other:?}"),
    }
}

async fn display_token(
    harness: &Harness,
    cookie: &str,
    owner: &mut webauthn_authenticator_rs::softpasskey::SoftPasskey,
) -> String {
    let done = harness.critical(cookie, owner, "display.pair", "new", json!({ "name": "Hall display" })).await;
    done.assert_ok();
    let code = done.body["display_pairing"]["code"].as_str().unwrap().to_string();
    let exchanged =
        harness.send(Method::POST, "/api/v1/auth/display/exchange", None, None, Some(json!({ "code": code }))).await;
    exchanged.assert_ok();
    exchanged.body["token"].as_str().unwrap().to_string()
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

#[tokio::test]
async fn a_light_goes_back_to_white() {
    let (harness, _owner, cookie) = Harness::signed_in().await;
    let coloured = harness.execute(&cookie, "light.hue", "bulb1", json!({ "hue": 120 })).await;
    assert_eq!(coloured.phase(), "confirmed", "{}", coloured.text);
    assert_eq!(colour_of(&harness, "bulb1"), (true, true));

    let white = harness.execute(&cookie, "light.white", "bulb1", json!({ "kelvin": 2700 })).await;
    assert_eq!(white.phase(), "confirmed", "{}", white.text);
    assert_eq!(colour_of(&harness, "bulb1"), (true, false));

    // Neutral white without a colour temperature, and nothing outside the range.
    harness.execute(&cookie, "light.hue", "bulb1", json!({ "hue": 0 })).await.assert_ok();
    let neutral = harness.execute(&cookie, "light.white", "bulb1", json!({})).await;
    assert_eq!(neutral.phase(), "confirmed", "{}", neutral.text);
    assert_eq!(colour_of(&harness, "bulb1"), (true, false));
    for kelvin in [2199, 6501] {
        let refused = harness.execute(&cookie, "light.white", "bulb1", json!({ "kelvin": kelvin })).await;
        assert_eq!(refused.status, StatusCode::UNPROCESSABLE_ENTITY, "{kelvin}: {}", refused.text);
    }
    // Only a light that shows colour is a target, as for light.hue.
    let catalog = harness.get("/api/v1/catalog", &cookie).await;
    let entry = catalog.body["actions"].as_array().unwrap().iter().find(|a| a["id"] == json!("light.white")).unwrap();
    let hue = catalog.body["actions"].as_array().unwrap().iter().find(|a| a["id"] == json!("light.hue")).unwrap();
    assert_eq!(entry["targets"], hue["targets"]);
    assert_eq!(entry["params"][0]["name"], json!("kelvin"));
    assert_eq!(entry["params"][0]["required"], json!(false));
}

#[tokio::test]
async fn a_white_scene_and_a_white_brightness_undo_a_colour() {
    let (harness, _owner, cookie) = Harness::signed_in().await;
    for light in ["bulb1", "bulb2"] {
        harness.execute(&cookie, "light.hue", light, json!({ "hue": 270 })).await.assert_ok();
        assert_eq!(colour_of(&harness, light), (true, true));
    }

    // The test house's Evening is a colour scene; the owner makes it white.
    let evening = harness.get("/api/v1/scenes", &cookie).await.body["scenes"][0].clone();
    assert_eq!(evening["id"], json!("evening"));
    let mut body = json!({
        "name": evening["name"],
        "percent": evening["percent"],
        "hue": evening["hue"],
        "overrides": evening["overrides"],
        "kelvin": 2700,
    });
    let saved =
        harness.send(Method::PUT, "/api/v1/scenes/evening", Some(&cookie), Some(ORIGIN), Some(body.clone())).await;
    saved.assert_ok();
    assert_eq!(saved.body["scene"]["kelvin"], json!(2700));
    let applied = harness.execute(&cookie, "scene.apply", "evening", json!({})).await;
    applied.assert_ok();
    assert_eq!(colour_of(&harness, "bulb1"), (true, false), "{}", applied.text);
    assert_eq!(colour_of(&harness, "bulb2"), (true, false), "a light with a level of its own is white too");

    // Colour again, then every light at a brightness with a colour temperature.
    harness.execute(&cookie, "light.hue", "bulb1", json!({ "hue": 30 })).await.assert_ok();
    assert_eq!(colour_of(&harness, "bulb1"), (true, true));
    let bright =
        harness.execute(&cookie, "lights.brightness", "all_bulbs", json!({ "percent": 100, "kelvin": 4000 })).await;
    bright.assert_ok();
    assert_eq!(colour_of(&harness, "bulb1"), (true, false));

    // A brightness alone keeps a colour.
    harness.execute(&cookie, "light.hue", "bulb1", json!({ "hue": 30 })).await.assert_ok();
    harness.execute(&cookie, "lights.brightness", "all_bulbs", json!({ "percent": 60 })).await.assert_ok();
    assert_eq!(colour_of(&harness, "bulb1"), (true, true));

    // And null makes Evening a colour scene again.
    body["kelvin"] = Value::Null;
    let colour = harness.send(Method::PUT, "/api/v1/scenes/evening", Some(&cookie), Some(ORIGIN), Some(body)).await;
    colour.assert_ok();
    assert!(colour.body["scene"].get("kelvin").is_none(), "{}", colour.text);
}

#[tokio::test]
async fn a_display_whitens_the_lights_it_is_given() {
    let (harness, mut owner, cookie) = Harness::signed_in().await;
    let token = display_token(&harness, &cookie, &mut owner).await;
    let catalog = bearer(&harness, Method::GET, "/api/v1/catalog", &token, None).await;
    let entry = catalog.body["actions"].as_array().unwrap().iter().find(|a| a["id"] == json!("light.white")).cloned();
    let targets = entry.expect("a display is offered light.white")["targets"].clone();
    assert!(targets.as_array().unwrap().contains(&json!("bulb1")), "{targets}");

    harness.execute(&cookie, "light.hue", "bulb1", json!({ "hue": 120 })).await.assert_ok();
    let body = json!({ "action": "light.white", "target": "bulb1", "params": { "kelvin": 6500 } });
    let done = bearer(&harness, Method::POST, "/api/v1/actions/execute", &token, Some(body)).await;
    done.assert_ok();
    assert_eq!(done.phase(), "confirmed", "{}", done.text);
    assert_eq!(colour_of(&harness, "bulb1"), (true, false));

    // A light the owner hid is out of reach: neither light.white nor a brightness with a
    // colour temperature for every light changes it.
    let path = "/api/v1/devices/bulb2/sharing";
    harness
        .send(Method::PUT, path, Some(&cookie), Some(ORIGIN), Some(json!({ "sharing": "hidden" })))
        .await
        .assert_ok();
    harness.execute(&cookie, "light.hue", "bulb2", json!({ "hue": 120 })).await.assert_ok();
    let refused = bearer(
        &harness,
        Method::POST,
        "/api/v1/actions/execute",
        &token,
        Some(json!({ "action": "light.white", "target": "bulb2", "params": {} })),
    )
    .await;
    refused.assert_refused(StatusCode::FORBIDDEN, "owner_only");
    let all =
        json!({ "action": "lights.brightness", "target": "all_bulbs", "params": { "percent": 80, "kelvin": 2700 } });
    bearer(&harness, Method::POST, "/api/v1/actions/execute", &token, Some(all)).await.assert_ok();
    assert_eq!(colour_of(&harness, "bulb2"), (true, true), "the hidden light keeps its colour");
    assert_eq!(colour_of(&harness, "bulb1"), (true, false));
}
