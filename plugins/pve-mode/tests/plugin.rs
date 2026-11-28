//! The plugin against a mock mode adapter: the switch, the token, and a setup run
//! again on an instance that has its own address.

use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::time::Duration;

use serde_json::{json, Value};
use swifty_plugin_api::net::{LiveGrant, Timeouts};
use swifty_plugin_api::{
    DeviceError, DeviceRecord, Directory, Driver, LiveContext, Op, Plugin, Scalar, Secrets, SetupContext, SetupInput,
    SetupStep, State,
};
use swifty_plugin_pve_mode::PLUGIN;
use swifty_plugin_testkit::devices::{MockPveMode, PVE_MODE_TOKEN};

struct NoDevices;

impl Directory for NoDevices {
    fn get(&self, _local_id: &str) -> Option<DeviceRecord> {
        None
    }

    fn all(&self) -> Vec<DeviceRecord> {
        Vec::new()
    }
}

/// Generous: no test here waits on a silent adapter, and a first loopback request on
/// macOS can take longer than the 300 ms the silence tests of other plugins use.
fn timeouts() -> Timeouts {
    Timeouts { connect: Duration::from_secs(2), read: Duration::from_secs(2) }
}

fn connect(url: &str, token: &str) -> Arc<dyn Driver> {
    let ctx = LiveContext {
        instance_id: "pve-mode".to_string(),
        config: json!({ "url": url }),
        secrets: Secrets::of([("token", token)]),
        grant: LiveGrant::when_live(true).unwrap(),
        timeouts: timeouts(),
        directory: Arc::new(NoDevices),
    };
    PLUGIN.connect(ctx).map_err(|error| error.to_string()).unwrap()
}

fn switch(mode: &str) -> Op {
    Op::Custom {
        action: "pve-mode.switch".to_string(),
        args: [("mode".to_string(), Scalar::Text(mode.to_string()))].into_iter().collect(),
    }
}

fn mode_of(state: &State) -> Option<&Scalar> {
    match state {
        State::Custom { fields } => fields.get("mode"),
        _ => None,
    }
}

#[tokio::test]
async fn a_switch_is_one_post_with_the_token_and_the_mode_reads_back() {
    let adapter = MockPveMode::start().await;
    let driver = connect(&adapter.http.url, PVE_MODE_TOKEN);
    assert_eq!(mode_of(&driver.read_state("pve-mode").await.unwrap()), Some(&Scalar::Text("default".into())));

    driver.command("pve-mode", &switch("ai")).await.unwrap();
    let posts = adapter.http.posts();
    assert_eq!(posts.len(), 1);
    assert_eq!(posts[0].path, "/switch/ai");
    assert_eq!(posts[0].header("authorization"), format!("Bearer {PVE_MODE_TOKEN}"));
    assert_eq!(mode_of(&driver.read_state("pve-mode").await.unwrap()), Some(&Scalar::Text("ai".into())));
}

#[tokio::test]
async fn a_token_the_adapter_refuses_is_an_error_that_does_not_show_it() {
    let adapter = MockPveMode::start().await;
    let wrong = "f".repeat(64);
    let driver = connect(&adapter.http.url, &wrong);
    match driver.read_state("pve-mode").await {
        Err(DeviceError::Rejected(text)) => assert!(!text.contains(&wrong), "{text}"),
        other => panic!("{other:?}"),
    }
    assert!(matches!(driver.command("pve-mode", &switch("ai")).await, Err(DeviceError::Rejected(_))));
    assert_eq!(adapter.mode.lock().unwrap().as_str(), "default");
}

#[tokio::test]
async fn setup_again_keeps_the_address_and_contacts_nothing() {
    let adapter = MockPveMode::start().await;
    let existing: Value = json!({ "url": adapter.http.url });
    let ctx = SetupContext {
        instance_id: "pve-mode".to_string(),
        grant: None,
        timeouts: timeouts(),
        secrets_present: BTreeSet::from(["token".to_string()]),
    };
    let mut flow = PLUGIN.setup().unwrap();
    assert!(matches!(flow.begin(&ctx, Some(&existing)).await, SetupStep::Form { .. }));
    let short: BTreeMap<String, Scalar> = [("token".to_string(), Scalar::Text("abc".into()))].into();
    assert!(matches!(flow.advance(&ctx, SetupInput::Values { values: short }).await, SetupStep::Failed { .. }));
    match flow.advance(&ctx, SetupInput::Values { values: BTreeMap::new() }).await {
        SetupStep::Done(result) => {
            assert_eq!(result.config, existing);
            assert!(result.secrets.is_empty(), "the stored token is kept");
            PLUGIN.validate(&result.config).unwrap();
        }
        other => panic!("{other:?}"),
    }
    assert_eq!(adapter.traffic(), 0);
}
