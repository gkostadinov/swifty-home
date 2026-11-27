//! Owner-only mode changes of a Proxmox host, through a local mode adapter.
//!
//! The adapter runs beside the hub and answers `GET /status`, `POST /switch/ai` and
//! `POST /switch/default` with a bearer token. Default runs the host's usual VMs; AI stops
//! them and starts the host's AI runtime.

#![forbid(unsafe_code)]

use std::sync::Arc;

use async_trait::async_trait;
use http::header::{HeaderValue, AUTHORIZATION};
use serde::Deserialize;
use serde_json::{json, Value};
use swifty_net::Http;
use swifty_plugin_api::{
    Capability, CommandAck, ConfigProblem, CustomAction, DeviceClass, DeviceDecl, DeviceError, Driver, Expect, Field,
    FieldType, InstanceView, LiveContext, Manifest, NetUse, Op, ParamDef, ParamKind, Plugin, PluginError, Reach,
    Readiness, Scalar, SecretSlot, SetupContext, SetupFlow, SetupInput, SetupResult, SetupStep, State, Tier,
    API_VERSION,
};

const DEVICE: &str = "pve-mode";
const SWITCH: &str = "pve-mode.switch";
const TOKEN: &str = "token";
const BRIDGE: &str = "http://127.0.0.1:8795";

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
    config: &[],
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
            kind: ParamKind::Enum(&["Default", "AI"]),
            required: true,
            help: "The mode the host should switch to.",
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
        if config.as_object().is_some_and(|value| value.is_empty()) {
            Ok(())
        } else {
            Err(ConfigProblem { field: "config".into(), message: "Proxmox mode uses the fixed local adapter.".into() })
        }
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
        (device != DEVICE || endpoint(op).is_none()).then(|| "Choose AI or Default for the host.".into())
    }

    fn connect(&self, ctx: LiveContext) -> Result<Arc<dyn Driver>, PluginError> {
        let token = ctx.secrets.require(TOKEN)?;
        let mut authorization = HeaderValue::from_str(&format!("Bearer {}", token.expose()))
            .map_err(|_| PluginError("Invalid mode adapter token.".into()))?;
        authorization.set_sensitive(true);
        let http = Http::new(ctx.grant, BRIDGE, ctx.timeouts, None).map_err(PluginError)?.with_max_body(8192);
        Ok(Arc::new(ModeDriver { http, authorization }))
    }

    fn setup(&self) -> Option<Box<dyn SetupFlow>> {
        Some(Box::new(Setup))
    }
}

fn endpoint(op: &Op) -> Option<&'static str> {
    let Op::Custom { action, args } = op else { return None };
    if action != SWITCH || args.len() != 1 {
        return None;
    }
    match args.get("mode") {
        Some(Scalar::Text(mode)) if mode == "AI" => Some("/switch/ai"),
        Some(Scalar::Text(mode)) if mode == "Default" => Some("/switch/default"),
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
        let mode = match status.mode.as_str() {
            "ai" => "AI",
            "default" => "Default",
            _ => "Incomplete",
        };
        Ok(State::Custom {
            fields: [
                ("mode".into(), Scalar::Text(mode.into())),
                ("phase".into(), Scalar::Text(status.phase.replace('-', " "))),
                ("runtime_ready".into(), Scalar::Bool(status.runtime_ready)),
            ]
            .into_iter()
            .collect(),
        })
    }
}

struct Setup;

#[async_trait]
impl SetupFlow for Setup {
    async fn begin(&mut self, ctx: &SetupContext, _existing: Option<&Value>) -> SetupStep {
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
        let SetupInput::Values { values } = input else { return self.begin(ctx, None).await };
        let secrets = match values.get(TOKEN) {
            Some(Scalar::Text(token)) if token.len() == 64 && token.bytes().all(|byte| byte.is_ascii_hexdigit()) => {
                [(TOKEN.into(), token.clone().into())].into_iter().collect()
            }
            None if ctx.secrets_present.contains(TOKEN) => Default::default(),
            _ => return SetupStep::Failed { reason: "Enter the 64-character adapter token.".into(), retry: true },
        };
        SetupStep::Done(SetupResult {
            config: json!({}),
            secrets,
            adopt: vec![],
            summary: "Proxmox mode is configured.".into(),
        })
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
        assert_eq!(endpoint(&set_mode("AI")), Some("/switch/ai"));
        assert_eq!(endpoint(&set_mode("Default")), Some("/switch/default"));
        assert_eq!(endpoint(&set_mode("reboot")), None);
        assert_eq!(endpoint(&set_mode("../status")), None);
    }

    #[test]
    fn confirmation_checks_the_actual_mode() {
        let state = State::Custom { fields: [("mode".into(), Scalar::Text("Default".into()))].into_iter().collect() };
        let expect = MANIFEST.actions[0].expect;
        let args = |mode: &str| [("mode".into(), Scalar::Text(mode.into()))].into_iter().collect();
        assert!(expect.is_met(&args("Default"), &state, None));
        assert!(!expect.is_met(&args("AI"), &state, None));
    }
}
