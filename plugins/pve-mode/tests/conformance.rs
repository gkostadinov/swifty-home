//! The conformance suite every plugin runs, against a mock mode adapter.

use std::collections::BTreeMap;

use serde_json::json;
use swifty_plugin_api::{Op, Scalar, SetupInput};
use swifty_plugin_pve_mode::PLUGIN;
use swifty_plugin_testkit::conformance::{run_every_check, Fixture};
use swifty_plugin_testkit::devices::{MockPveMode, PVE_MODE_TOKEN};

fn switch(mode: &str) -> Op {
    Op::Custom {
        action: "pve-mode.switch".to_string(),
        args: [("mode".to_string(), Scalar::Text(mode.to_string()))].into_iter().collect(),
    }
}

#[tokio::test]
async fn conformance() {
    let adapter = MockPveMode::start().await;
    let values: BTreeMap<String, Scalar> = [("token".to_string(), Scalar::Text(PVE_MODE_TOKEN.to_string()))].into();
    let fixture = Fixture {
        config: json!({ "url": adapter.http.url }),
        secrets: vec![("token".to_string(), PVE_MODE_TOKEN.to_string())],
        ops: vec![("pve-mode".to_string(), switch("ai")), ("pve-mode".to_string(), switch("default"))],
        setup: vec![SetupInput::Values { values }],
        device: Box::new(adapter),
        ..Fixture::empty()
    };
    run_every_check(&PLUGIN, fixture).await;
}
