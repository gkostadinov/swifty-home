//! The instance config: where the node is and which of its paths to use.
//!
//! The access token is not here. It lives in the secret slot `token`.

use serde::{Deserialize, Serialize};
use serde_json::Value;
use swifty_plugin_api::ConfigProblem;
use url::Url;

/// The longest path the config accepts.
pub const MAX_PATH: usize = 256;

/// One Glimdock node.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GlimdockConfig {
    /// The node's base URL: a scheme, a host and a port, nothing else.
    pub url: String,
    /// The path of the node's snapshot endpoint.
    pub snapshot_path: String,
    /// The path of the node's own agent pairing endpoint. Without it, pairing says so.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pairing_path: Option<String>,
    /// The machines this collector reports for, each shown as a device of its own.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub nodes: Vec<NodeRow>,
}

/// The most machines one collector's config may list.
pub const MAX_NODES: usize = 32;
/// The longest node id the config accepts.
pub const MAX_NODE_ID: usize = 96;

/// One machine the collector reports for, as `GET <snapshot_path>?node=<id>` reads it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct NodeRow {
    /// The collector's id of the machine, such as `remote:pve-a` or `agent:power`.
    pub id: String,
    /// The hub target of the Proxmox host this machine is, so the host's page shows this
    /// machine's readings and not the collector's own.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host: Option<String>,
}

impl NodeRow {
    /// The local id of the machine's device: `node-` and the part of its id after any `kind:`
    /// prefix, in lower case, with anything else than letters and digits made a dash.
    pub fn local_id(&self) -> String {
        let tail = self.id.rsplit(':').next().unwrap_or(&self.id);
        let mut out = String::from("node-");
        for c in tail.chars() {
            out.push(if c.is_ascii_alphanumeric() { c.to_ascii_lowercase() } else { '-' });
        }
        out
    }
}

/// A collector's node id: letters, digits and `:._-`, which never needs escaping in a query.
pub fn is_node_id(id: &str) -> bool {
    !id.is_empty()
        && id.len() <= MAX_NODE_ID
        && id.chars().any(|c| c.is_ascii_alphanumeric())
        && id.chars().all(|c| c.is_ascii_alphanumeric() || ":._-".contains(c))
}

/// A hub target: lower-case letters, digits, `_` and `-`.
fn is_target(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 64
        && text.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_' || c == '-')
}

impl GlimdockConfig {
    /// Parses and checks a config document.
    pub fn parse(config: &Value) -> Result<Self, ConfigProblem> {
        let parsed: Self = serde_json::from_value(config.clone()).map_err(problem)?;
        parsed.check()?;
        Ok(parsed)
    }

    /// The rules beyond the shape.
    pub fn check(&self) -> Result<(), ConfigProblem> {
        check_device_url("url", &self.url)?;
        if !is_plain_path(&self.snapshot_path) {
            return Err(invalid("snapshot_path", "must be a plain absolute path"));
        }
        if let Some(path) = &self.pairing_path {
            if !is_plain_path(path) {
                return Err(invalid("pairing_path", "must be a plain absolute path"));
            }
        }
        if self.nodes.len() > MAX_NODES {
            return Err(invalid("nodes", "lists too many machines"));
        }
        let mut seen = std::collections::BTreeSet::new();
        for node in &self.nodes {
            if !is_node_id(&node.id) {
                return Err(invalid("nodes", "a node id may only hold letters, digits and :._-"));
            }
            if node.host.as_deref().is_some_and(|host| !is_target(host)) {
                return Err(invalid("nodes", "a node's host must be a device target"));
            }
            if !seen.insert(node.local_id()) {
                return Err(invalid("nodes", "two nodes would get the same device"));
            }
        }
        Ok(())
    }

    /// The config as the hub stores it.
    pub fn to_value(&self) -> Value {
        serde_json::to_value(self).unwrap_or(Value::Null)
    }
}

fn invalid(field: &str, message: &str) -> ConfigProblem {
    ConfigProblem { field: field.to_string(), message: message.to_string() }
}

/// A serde error as a problem with the field it names, when it names one.
fn problem(error: serde_json::Error) -> ConfigProblem {
    let message = error.to_string();
    let named = message.starts_with("missing field") || message.starts_with("unknown field");
    let field = named.then(|| message.split('`').nth(1)).flatten().unwrap_or("config").to_string();
    ConfigProblem { field, message }
}

/// An absolute path on the node. A leading `//` is a scheme-relative URL: it
/// would name another host, and the node's token would go there.
pub fn is_plain_path(path: &str) -> bool {
    path.starts_with('/')
        && !path.starts_with("//")
        && !path.contains(['?', '#', '\\'])
        && !path.contains("..")
        && path.len() <= MAX_PATH
        && !path.chars().any(char::is_control)
}

/// A device's base URL: the scheme and authority, and nothing else.
pub fn check_device_url(field: &str, text: &str) -> Result<Url, ConfigProblem> {
    let url = Url::parse(text).map_err(|e| invalid(field, &e.to_string()))?;
    if !["http", "https"].contains(&url.scheme()) {
        return Err(invalid(field, "the scheme must be http or https"));
    }
    if url.host_str().is_none()
        || url.authority().contains('@')
        || url.query().is_some()
        || url.fragment().is_some()
        || url.path() != "/"
    {
        return Err(invalid(field, "must be only a scheme, host and port"));
    }
    Ok(url)
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    fn config(path: &str) -> Result<GlimdockConfig, ConfigProblem> {
        GlimdockConfig::parse(&json!({ "url": "http://c", "snapshot_path": path }))
    }

    #[test]
    fn a_scheme_relative_snapshot_path_is_refused() {
        assert!(config("/api/snapshot").is_ok());
        assert!(config("//127.0.0.1:52409/stolen").is_err());
        assert!(config("//evil.example/stolen").is_err());
    }

    #[test]
    fn collector_and_tv_settings_are_checked() {
        assert!(config("/snapshot").is_ok());
        assert!(config("snapshot").is_err());
        assert!(config("/a?x=1").is_err());
        assert!(config("/a/../b").is_err());
    }

    #[test]
    fn discovery_and_pairing_settings_are_checked() {
        let pairing = |path: &str| {
            GlimdockConfig::parse(&json!({ "url": "http://c", "snapshot_path": "/s", "pairing_path": path }))
        };
        assert!(pairing("/pair").is_ok());
        assert!(pairing("//evil.example/pair").is_err());
    }

    #[test]
    fn the_token_cannot_be_inline() {
        let inline = json!({ "url": "http://c", "snapshot_path": "/s", "token": "inline" });
        let refused = GlimdockConfig::parse(&inline).unwrap_err();
        assert_eq!(refused.field, "token");
        assert!(!refused.to_string().contains("inline"));
    }

    #[test]
    fn the_url_is_only_a_scheme_host_and_port() {
        for good in ["http://192.0.2.10", "https://node.example.org:8443", "http://192.0.2.10:8080/"] {
            assert!(check_device_url("url", good).is_ok(), "{good}");
        }
        for bad in [
            "ftp://192.0.2.10",
            "http://192.0.2.10/api",
            "http://user@192.0.2.10",
            "http://192.0.2.10/?x=1",
            "http://192.0.2.10/#x",
            "not a url",
        ] {
            assert_eq!(check_device_url("url", bad).unwrap_err().field, "url", "{bad}");
        }
    }

    #[test]
    fn a_missing_or_unknown_field_is_named() {
        assert_eq!(GlimdockConfig::parse(&json!({ "snapshot_path": "/s" })).unwrap_err().field, "url");
        let unknown = json!({ "url": "http://c", "snapshot_path": "/s", "extra": 1 });
        assert_eq!(GlimdockConfig::parse(&unknown).unwrap_err().field, "extra");
        let wrong_type = json!({ "url": 5, "snapshot_path": "/s" });
        assert_eq!(GlimdockConfig::parse(&wrong_type).unwrap_err().field, "config");
    }

    #[test]
    fn nodes_are_checked_and_get_a_device_each() {
        let with =
            |nodes: Value| GlimdockConfig::parse(&json!({ "url": "http://c", "snapshot_path": "/s", "nodes": nodes }));
        let ok = with(json!([{ "id": "remote:pve-a" }, { "id": "agent:power", "host": "host" }])).unwrap();
        let ids: Vec<String> = ok.nodes.iter().map(NodeRow::local_id).collect();
        assert_eq!(ids, ["node-pve-a", "node-power"]);
        assert_eq!(ok.nodes[1].host.as_deref(), Some("host"));
        for bad in [
            json!([{ "id": "a b" }]),
            json!([{ "id": "x&y" }]),
            json!([{ "id": "::" }]),
            json!([{ "id": "agent:power" }, { "id": "remote:power" }]),
            json!([{ "id": "n", "host": "Host" }]),
            json!([{ "id": "n", "extra": 1 }]),
        ] {
            assert!(with(bad.clone()).is_err(), "{bad}");
        }
        assert_eq!(GlimdockConfig::parse(&ok.to_value()).unwrap(), ok);
    }

    #[test]
    fn the_stored_form_leaves_out_an_absent_pairing_path() {
        let config = config("/s").unwrap();
        assert_eq!(config.to_value(), json!({ "url": "http://c", "snapshot_path": "/s" }));
        assert_eq!(GlimdockConfig::parse(&config.to_value()).unwrap(), config);
    }
}
