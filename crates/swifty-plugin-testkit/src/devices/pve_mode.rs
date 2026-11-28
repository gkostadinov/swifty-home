//! A Proxmox mode adapter: the host's mode, and the switch to AI or Default.

use std::sync::{Arc, Mutex};

use serde_json::json;

use super::http::MockHttp;

/// The adapter's token: 64 hexadecimal characters, the shape the plugin's setup takes.
pub const PVE_MODE_TOKEN: &str = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef";

pub struct MockPveMode {
    pub http: MockHttp,
    /// The mode the adapter reports: `default` or `ai`.
    pub mode: Arc<Mutex<String>>,
}

impl MockPveMode {
    /// An adapter whose host is in Default mode. A switch takes effect at once, and
    /// the phase it reports is the conformance suite's text when it asks for one.
    pub async fn start() -> Self {
        let mode = Arc::new(Mutex::new("default".to_string()));
        let shared = mode.clone();
        let http = MockHttp::start_rigged(move |seen, switches| {
            if seen.header("authorization") != format!("Bearer {PVE_MODE_TOKEN}") {
                return (401, json!({ "error": "unauthorized" }).to_string());
            }
            let mut mode = shared.lock().unwrap();
            let switched = |mode: &str| (202, json!({ "accepted": true, "mode": mode }).to_string());
            match (seen.method.as_str(), seen.path.as_str()) {
                ("GET", "/status") => {
                    let body = json!({
                        "mode": mode.as_str(),
                        "phase": switches.device_text("ready"),
                        "runtime_ready": mode.as_str() == "ai",
                    });
                    (200, body.to_string())
                }
                ("POST", "/switch/ai") => {
                    *mode = "ai".to_string();
                    switched("ai")
                }
                ("POST", "/switch/default") => {
                    *mode = "default".to_string();
                    switched("default")
                }
                _ => (404, json!({ "error": "not found" }).to_string()),
            }
        })
        .await;
        Self { http, mode }
    }

    /// Every connection that has reached it.
    pub fn traffic(&self) -> usize {
        self.http.traffic()
    }
}
