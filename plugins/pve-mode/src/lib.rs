//! Owner-only mode changes of a Proxmox host, through a local mode adapter.
//!
//! The adapter runs beside the hub and answers `GET /status`, `POST /switch/ai` and
//! `POST /switch/default` with a bearer token. Default runs the host's usual VMs; AI stops
//! them and starts the host's AI runtime. It listens on `http://127.0.0.1:8795` unless the
//! instance's `url` names another loopback address: the token never leaves this machine.

#![forbid(unsafe_code)]

use std::sync::Arc;

use async_trait::async_trait;
use http::header::{HeaderValue, AUTHORIZATION};
use serde::Deserialize;
use serde_json::{json, Value};
use swifty_net::{device_text, Http};
use swifty_plugin_api::{
    Capability, CommandAck, ConfigField, ConfigProblem, CustomAction, DeviceClass, DeviceDecl, DeviceError, Driver,
    Expect, Field, FieldKind, FieldType, InstanceView, LiveContext, Manifest, NetUse, Op, ParamDef, ParamKind, Plugin,
    PluginError, Reach, Readiness, Scalar, SecretSlot, SetupContext, SetupFlow, SetupInput, SetupResult, SetupStep,
    State, Tier, API_VERSION,
};
use url::{Host, Url};

const DEVICE: &str = "pve-mode";
const SWITCH: &str = "pve-mode.switch";
const TOKEN: &str = "token";
const URL_KEY: &str = "url";

/// Where the mode adapter listens when the config names no other address.
pub const DEFAULT_URL: &str = "http://127.0.0.1:8795";

pub struct PveMode;
pub static PLUGIN: PveMode = PveMode;

static MANIFEST: Manifest = Manifest {
    id: DEVICE,
    name: "Proxmox mode",
    version: env!("CARGO_PKG_VERSION"),
    api: API_VERSION,
    summary: "Read a Proxmox host's mode and switch it between AI and Default.",
    reach: Reach::Local,
    network: &[NetUse::Http { port: 8795 }],
    classes: &[DeviceClass::Other],
    config_version: 1,
    config: &[ConfigField {
        key: URL_KEY,
        label: "Mode adapter address",
        help: "http://, a loopback address and the adapter's port, and nothing after it. The adapter runs beside the \
               hub.",
        kind: FieldKind::Url { schemes: &["http"] },
        required: false,
        default: Some(DEFAULT_URL),
    }],
    secrets: &[SecretSlot {
        slot: TOKEN,
        label: "Mode adapter token",
        help: "The token stored by the local mode adapter.",
        required: true,
    }],
    actions: &[CustomAction {
        id: SWITCH,
        label: "Switch host mode",
        description: "Choose AI mode or restore Default mode.",
        consequences: &[
            "AI mode shuts down the applicable running VMs and starts the host's AI runtime.",
            "Default mode stops the AI container and starts the VMs that were running before AI mode.",
            "Swifty Home may briefly disconnect while the controller changes resources.",
        ],
        class: DeviceClass::Other,
        tier: Tier::Critical,
        params: &[ParamDef {
            name: "mode",
            kind: ParamKind::Enum(&["default", "ai"]),
            required: true,
            help: "The mode the host should switch to: default or ai.",
        }],
        idempotent: false,
        confirm_timeout_ms: 180_000,
        expect: Expect::FieldEqualsArg { field: "mode", arg: "mode" },
    }],
    vocabulary: &[],
    nouns: &[],
    multi_instance: false,
};

impl Plugin for PveMode {
    fn manifest(&self) -> &'static Manifest {
        &MANIFEST
    }

    fn validate(&self, config: &Value) -> Result<(), ConfigProblem> {
        adapter_url(config).map(|_| ())
    }

    fn readiness(&self, instance: &InstanceView<'_>) -> Readiness {
        if let Err(problem) = self.validate(instance.config) {
            return Readiness::Disabled(problem.to_string());
        }
        if instance.secrets_present.contains(TOKEN) {
            Readiness::Ready
        } else {
            Readiness::NeedsSetup("The mode adapter token is required.".into())
        }
    }

    fn devices(&self, _instance: &InstanceView<'_>) -> Vec<DeviceDecl> {
        vec![DeviceDecl {
            local_id: DEVICE.into(),
            target_hint: Some(DEVICE.into()),
            class: DeviceClass::Other,
            name: "Host mode".into(),
            capabilities: vec![Capability::Custom { action: SWITCH.into() }],
            attrs: json!({}),
        }]
    }

    fn refusal(&self, _instance: &InstanceView<'_>, device: &str, op: &Op) -> Option<String> {
        (device != DEVICE || endpoint(op).is_none()).then(|| "Choose ai or default for the host.".into())
    }

    fn connect(&self, ctx: LiveContext) -> Result<Arc<dyn Driver>, PluginError> {
        let base = adapter_url(&ctx.config).map_err(|problem| PluginError(problem.to_string()))?;
        let token = ctx.secrets.require(TOKEN)?;
        let mut authorization = HeaderValue::from_str(&format!("Bearer {}", token.expose()))
            .map_err(|_| PluginError("Invalid mode adapter token.".into()))?;
        authorization.set_sensitive(true);
        let http = Http::new(ctx.grant, base.as_str(), ctx.timeouts, None).map_err(PluginError)?.with_max_body(8192);
        Ok(Arc::new(ModeDriver { http, authorization }))
    }

    fn setup(&self) -> Option<Box<dyn SetupFlow>> {
        Some(Box::new(Setup::default()))
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ModeConfig {
    #[serde(default)]
    url: Option<String>,
}

/// The adapter's base URL: [`DEFAULT_URL`], or the config's `url`, which must be
/// `http://`, a loopback address and a port, so that the token stays on this machine.
fn adapter_url(config: &Value) -> Result<Url, ConfigProblem> {
    if !config.is_object() {
        return Err(ConfigProblem { field: "config".into(), message: "the config must be an object".into() });
    }
    let parsed: ModeConfig = serde_json::from_value(config.clone()).map_err(|error| {
        let message = error.to_string();
        let field = message.split('`').nth(1).unwrap_or("config").to_string();
        ConfigProblem { field, message }
    })?;
    let problem = |message: String| ConfigProblem { field: URL_KEY.into(), message };
    let url = Url::parse(parsed.url.as_deref().unwrap_or(DEFAULT_URL)).map_err(|error| problem(error.to_string()))?;
    if url.scheme() != "http" {
        return Err(problem("the scheme must be http".into()));
    }
    if url.authority().contains('@') || url.query().is_some() || url.fragment().is_some() || url.path() != "/" {
        return Err(problem("must be only http://, an address and a port".into()));
    }
    let loopback = match url.host() {
        Some(Host::Ipv4(address)) => address.is_loopback(),
        Some(Host::Ipv6(address)) => address.is_loopback(),
        _ => false,
    };
    if !loopback {
        return Err(problem("the adapter runs beside the hub: use a loopback address such as 127.0.0.1".into()));
    }
    Ok(url)
}

fn endpoint(op: &Op) -> Option<&'static str> {
    let Op::Custom { action, args } = op else { return None };
    if action != SWITCH || args.len() != 1 {
        return None;
    }
    match args.get("mode") {
        Some(Scalar::Text(mode)) if mode == "ai" => Some("/switch/ai"),
        Some(Scalar::Text(mode)) if mode == "default" => Some("/switch/default"),
        _ => None,
    }
}

struct ModeDriver {
    http: Http,
    authorization: HeaderValue,
}

#[derive(Deserialize)]
struct ModeStatus {
    mode: String,
    phase: String,
    runtime_ready: bool,
}

#[async_trait]
impl Driver for ModeDriver {
    async fn command(&self, device: &str, op: &Op) -> Result<CommandAck, DeviceError> {
        let path = endpoint(op).filter(|_| device == DEVICE).ok_or_else(DeviceError::unsupported)?;
        let headers = self.authorization.clone();
        let reply = self.http.send(self.http.post(self.http.url(path)?).header(AUTHORIZATION, headers)).await?;
        if reply.status.as_u16() != 202 {
            return Err(DeviceError::Rejected(format!(
                "The host refused the switch (HTTP {}).",
                reply.status.as_u16()
            )));
        }
        Ok(CommandAck)
    }

    async fn read_state(&self, device: &str) -> Result<State, DeviceError> {
        if device != DEVICE {
            return Err(DeviceError::unsupported());
        }
        let headers = self.authorization.clone();
        let reply = self.http.send(self.http.get(self.http.url("/status")?).header(AUTHORIZATION, headers)).await?;
        if !reply.status.is_success() {
            return Err(DeviceError::Rejected(format!("The mode adapter returned HTTP {}.", reply.status.as_u16())));
        }
        let status: ModeStatus = serde_json::from_slice(&reply.body)
            .map_err(|_| DeviceError::Rejected("The mode adapter returned an invalid status.".into()))?;
        // The switch's own words, so that a confirmation compares like with like.
        let mode = match status.mode.as_str() {
            "ai" => "ai",
            "default" => "default",
            _ => "incomplete",
        };
        Ok(State::Custom {
            fields: [
                ("mode".into(), Scalar::Text(mode.into())),
                ("phase".into(), Scalar::Text(device_text(&status.phase.replace('-', " ")))),
                ("runtime_ready".into(), Scalar::Bool(status.runtime_ready)),
            ]
            .into_iter()
            .collect(),
        })
    }
}

/// The guided setup: the token. An address the instance already has is kept.
#[derive(Default)]
struct Setup {
    url: Option<String>,
}

#[async_trait]
impl SetupFlow for Setup {
    async fn begin(&mut self, ctx: &SetupContext, existing: Option<&Value>) -> SetupStep {
        if let Some(existing) = existing.filter(|config| adapter_url(config).is_ok()) {
            self.url = existing.get(URL_KEY).and_then(Value::as_str).map(str::to_string);
        }
        SetupStep::Form {
            title: "Connect Proxmox mode".into(),
            text: "Enter the token of the local mode adapter.".into(),
            fields: vec![Field {
                key: TOKEN.into(),
                label: "Mode adapter token".into(),
                help: "Generated on the controller.".into(),
                kind: FieldType::Secret,
                required: !ctx.secrets_present.contains(TOKEN),
                value: None,
            }],
        }
    }

    async fn advance(&mut self, ctx: &SetupContext, input: SetupInput) -> SetupStep {
        let SetupInput::Values { values } = input else {
            return self.begin(ctx, None).await;
        };
        let secrets = match values.get(TOKEN) {
            Some(Scalar::Text(token)) if token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit()) => {
                [(TOKEN.into(), token.clone().into())].into_iter().collect()
            }
            None if ctx.secrets_present.contains(TOKEN) => Default::default(),
            _ => return SetupStep::Failed { reason: "Enter the 64-character adapter token.".into(), retry: true },
        };
        let config = match &self.url {
            Some(url) => json!({ "url": url }),
            None => json!({}),
        };
        SetupStep::Done(SetupResult { config, secrets, adopt: vec![], summary: "Proxmox mode is configured.".into() })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn set_mode(mode: &str) -> Op {
        Op::Custom { action: SWITCH.into(), args: [("mode".into(), Scalar::Text(mode.into()))].into_iter().collect() }
    }

    #[test]
    fn switch_requires_a_passkey_and_only_exposes_two_paths() {
        assert_eq!(MANIFEST.actions[0].tier, Tier::Critical);
        assert_eq!(endpoint(&set_mode("ai")), Some("/switch/ai"));
        assert_eq!(endpoint(&set_mode("default")), Some("/switch/default"));
        assert_eq!(endpoint(&set_mode("AI")), None, "the catalog's words only");
        assert_eq!(endpoint(&set_mode("reboot")), None);
        assert_eq!(endpoint(&set_mode("../status")), None);
    }

    #[test]
    fn the_adapter_is_on_this_machine() {
        assert_eq!(adapter_url(&json!({})).unwrap().as_str(), "http://127.0.0.1:8795/");
        assert_eq!(adapter_url(&json!({ "url": null })).unwrap().as_str(), "http://127.0.0.1:8795/");
        assert_eq!(adapter_url(&json!({ "url": "http://127.0.0.2:9000" })).unwrap().as_str(), "http://127.0.0.2:9000/");
        assert_eq!(adapter_url(&json!({ "url": "http://[::1]:8795" })).unwrap().as_str(), "http://[::1]:8795/");
        for bad in [
            "http://192.0.2.10:8795",
            "http://localhost:8795",
            "https://127.0.0.1:8795",
            "http://u@127.0.0.1:8795",
            "http://127.0.0.1:8795/status",
            "http://127.0.0.1:8795?a=1",
            "x",
        ] {
            assert_eq!(adapter_url(&json!({ "url": bad })).unwrap_err().field, "url", "{bad}");
        }
        assert_eq!(adapter_url(&json!({ "url": "http://127.0.0.1", "host": "x" })).unwrap_err().field, "host");
        assert_eq!(adapter_url(&json!([])).unwrap_err().field, "config");
    }

    #[test]
    fn confirmation_checks_the_actual_mode() {
        let state = State::Custom { fields: [("mode".into(), Scalar::Text("default".into()))].into_iter().collect() };
        let expect = MANIFEST.actions[0].expect;
        let args = |mode: &str| [("mode".into(), Scalar::Text(mode.into()))].into_iter().collect();
        assert!(expect.is_met(&args("default"), &state, None));
        assert!(!expect.is_met(&args("ai"), &state, None));
    }
}
