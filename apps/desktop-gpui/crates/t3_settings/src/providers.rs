//! Provider instances ("subscriptions") as the server reports them in `ServerConfig.providers`
//! (`packages/contracts/src/server.ts` `ServerProvider`), joined with the stored instance config.

use serde_json::{Value, json};

/// Drivers that can host the orchestrator (`apps/server/src/orchestrator/GlobalOrchestratorService.ts`).
pub const HOST_DRIVERS: [&str; 2] = ["claudeAgent", "codex"];

#[derive(Clone, Debug, PartialEq)]
pub struct Model {
    pub slug: String,
    pub name: String,
    pub is_default: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Provider {
    pub instance_id: String,
    pub driver: String,
    pub display_name: String,
    /// `ready`, `warning`, `error` or `disabled`.
    pub status: String,
    pub message: Option<String>,
    /// `authenticated`, `unauthenticated` or `unknown`.
    pub auth_status: String,
    pub account_email: Option<String>,
    pub account_label: Option<String>,
    pub account_type: Option<String>,
    pub enabled: bool,
    pub installed: bool,
    pub version: Option<String>,
    pub models: Vec<Model>,
    pub documentation_url: Option<String>,
}

fn text(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

impl Provider {
    pub fn from_json(row: &Value) -> Option<Self> {
        let instance_id = text(row, "instanceId")?;
        let auth = row.get("auth").cloned().unwrap_or(Value::Null);
        Some(Self {
            display_name: text(row, "displayName").unwrap_or_else(|| instance_id.clone()),
            driver: text(row, "driver").unwrap_or_default(),
            status: text(row, "status").unwrap_or_else(|| "warning".into()),
            message: text(row, "message").or_else(|| text(row, "unavailableReason")),
            auth_status: text(&auth, "status").unwrap_or_else(|| "unknown".into()),
            account_email: text(&auth, "email"),
            account_label: text(&auth, "label"),
            account_type: text(&auth, "type"),
            enabled: row.get("enabled").and_then(Value::as_bool).unwrap_or(false),
            installed: row
                .get("installed")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            version: text(row, "version"),
            models: row
                .get("models")
                .and_then(Value::as_array)
                .into_iter()
                .flatten()
                .filter_map(|m| {
                    Some(Model {
                        name: text(m, "name").or_else(|| text(m, "slug"))?,
                        slug: text(m, "slug")?,
                        is_default: m.get("isDefault") == Some(&Value::Bool(true)),
                    })
                })
                .collect(),
            documentation_url: row
                .get("setup")
                .and_then(|setup| text(setup, "documentationUrl")),
            instance_id,
        })
    }

    /// The account line: email, else label, plus the account type when known.
    pub fn account(&self) -> Option<String> {
        let who = self.account_email.clone().or(self.account_label.clone());
        match (who, self.account_type.as_deref().map(humanize).as_ref()) {
            (Some(who), Some(kind)) => Some(format!("{who} · {kind}")),
            (Some(who), None) => Some(who),
            (None, Some(kind)) => Some(kind.clone()),
            (None, None) => None,
        }
    }

    pub fn can_host_orchestrator(&self) -> bool {
        self.enabled && HOST_DRIVERS.contains(&self.driver.as_str())
    }

    /// The configured default when it is this instance's, else the model the provider marks
    /// default, else its first.
    pub fn default_model(&self, settings: &Value) -> Option<&Model> {
        let configured = settings
            .get("defaultModelSelection")
            .filter(|s| s.get("instanceId").and_then(Value::as_str) == Some(&self.instance_id))
            .and_then(|s| s.get("model"))
            .and_then(Value::as_str);
        configured
            .and_then(|slug| self.models.iter().find(|m| m.slug == slug))
            .or_else(|| self.models.iter().find(|m| m.is_default))
            .or(self.models.first())
    }
}

/// `customEndpoint` / `oauth-personal` become "Custom endpoint" / "Oauth personal".
fn humanize(raw: &str) -> String {
    let mut out = String::new();
    for (i, c) in raw.chars().enumerate() {
        match c {
            '-' | '_' => out.push(' '),
            c if c.is_uppercase() && i > 0 => {
                out.push(' ');
                out.extend(c.to_lowercase());
            }
            c if i == 0 => out.extend(c.to_uppercase()),
            c => out.push(c),
        }
    }
    out
}

pub fn parse(config: &Value) -> Vec<Provider> {
    config
        .get("providers")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(Provider::from_json)
        .collect()
}

/// The `providerInstanceMutation` that flips an instance's `enabled` flag, keeping the rest of
/// its stored config (a built-in instance with no stored entry starts from its driver).
pub fn set_enabled_mutation(settings: &Value, provider: &Provider, enabled: bool) -> Value {
    let mut instance = settings
        .get("providerInstances")
        .and_then(|all| all.get(&provider.instance_id))
        .filter(|instance| instance.is_object())
        .cloned()
        .unwrap_or_else(|| json!({"driver": provider.driver}));
    instance["enabled"] = Value::Bool(enabled);
    json!({"operation": "upsert", "instanceId": provider.instance_id, "instance": instance})
}

#[cfg(test)]
mod tests {
    use super::*;

    fn claude() -> Value {
        json!({
            "instanceId": "claude", "driver": "claudeAgent", "displayName": "Claude",
            "enabled": true, "installed": true, "version": "2.1.0", "status": "ready",
            "auth": {"status": "authenticated", "email": "me@example.com", "type": "Max"},
            "models": [
                {"slug": "opus", "name": "Opus"},
                {"slug": "sonnet", "name": "Sonnet", "isDefault": true},
            ],
        })
    }

    #[test]
    fn parses_identity_and_models() {
        let providers = parse(&json!({"providers": [claude(), {"driver": "x"}]}));
        assert_eq!(providers.len(), 1);
        let p = &providers[0];
        assert_eq!(p.account().as_deref(), Some("me@example.com · Max"));
        assert_eq!(humanize("customEndpoint"), "Custom endpoint");
        assert_eq!(humanize("oauth-personal"), "Oauth personal");
        assert!(p.can_host_orchestrator());
        assert_eq!(p.default_model(&json!({})).unwrap().slug, "sonnet");
        let settings = json!({"defaultModelSelection": {"instanceId": "claude", "model": "opus"}});
        assert_eq!(p.default_model(&settings).unwrap().slug, "opus");
    }

    #[test]
    fn enable_mutation_keeps_stored_config() {
        let p = Provider::from_json(&claude()).unwrap();
        let stored = json!({"providerInstances": {"claude": {"driver": "claudeAgent", "displayName": "Work"}}});
        assert_eq!(
            set_enabled_mutation(&stored, &p, false),
            json!({"operation": "upsert", "instanceId": "claude",
                "instance": {"driver": "claudeAgent", "displayName": "Work", "enabled": false}})
        );
        assert_eq!(
            set_enabled_mutation(&json!({}), &p, true)["instance"],
            json!({"driver": "claudeAgent", "enabled": true})
        );
    }
}
