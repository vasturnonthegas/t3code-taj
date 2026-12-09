//! What the pickers offer, read from the server config: provider instances, their models, each
//! model's option descriptors, and the runtime and interaction modes. Pure.

use serde_json::{Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeMode {
    ApprovalRequired,
    AutoAcceptEdits,
    Auto,
    FullAccess,
}

impl RuntimeMode {
    pub const ALL: [Self; 4] = [
        Self::ApprovalRequired,
        Self::AutoAcceptEdits,
        Self::Auto,
        Self::FullAccess,
    ];

    pub fn wire(self) -> &'static str {
        match self {
            Self::ApprovalRequired => "approval-required",
            Self::AutoAcceptEdits => "auto-accept-edits",
            Self::Auto => "auto",
            Self::FullAccess => "full-access",
        }
    }

    pub fn parse(wire: &str) -> Option<Self> {
        Self::ALL.into_iter().find(|mode| mode.wire() == wire)
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::ApprovalRequired => "Supervised",
            Self::AutoAcceptEdits => "Auto-accept edits",
            Self::Auto => "Auto",
            Self::FullAccess => "Full access",
        }
    }

    pub fn description(self) -> &'static str {
        match self {
            Self::ApprovalRequired => "Ask before commands and file changes.",
            Self::AutoAcceptEdits => "Auto-approve edits, ask before other actions.",
            Self::Auto => "Supported providers approve routine actions; others still ask.",
            Self::FullAccess => "Allow commands and edits without prompts.",
        }
    }
}

/// The modes a provider supports (all when it reports none), and the mode a thread really runs in.
pub fn compatible_runtime_mode(
    mode: RuntimeMode,
    supported: &[RuntimeMode],
) -> (Vec<RuntimeMode>, RuntimeMode) {
    let modes: Vec<_> = if supported.is_empty() {
        RuntimeMode::ALL.to_vec()
    } else {
        RuntimeMode::ALL
            .into_iter()
            .filter(|m| supported.contains(m))
            .collect()
    };
    let effective = if modes.contains(&mode) {
        mode
    } else {
        modes.first().copied().unwrap_or(mode)
    };
    (modes, effective)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum InteractionMode {
    #[default]
    Default,
    Plan,
}

impl InteractionMode {
    pub fn wire(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Plan => "plan",
        }
    }

    pub fn parse(wire: &str) -> Option<Self> {
        match wire {
            "default" => Some(Self::Default),
            "plan" => Some(Self::Plan),
            _ => None,
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            Self::Default => "Build",
            Self::Plan => "Plan",
        }
    }

    pub fn toggled(self) -> Self {
        match self {
            Self::Default => Self::Plan,
            Self::Plan => Self::Default,
        }
    }
}

/// `{instanceId, model, options?}` on the wire (`packages/contracts/src/modelSelection.ts`).
#[derive(Clone, Debug, PartialEq)]
pub struct ModelSelection {
    pub instance_id: String,
    pub model: String,
    /// `(descriptor id, value)`; value is a string (select) or a bool.
    pub options: Vec<(String, Value)>,
}

impl ModelSelection {
    pub fn to_json(&self) -> Value {
        let mut value = json!({"instanceId": self.instance_id, "model": self.model});
        if !self.options.is_empty() {
            value["options"] = self
                .options
                .iter()
                .map(|(id, value)| json!({"id": id, "value": value}))
                .collect();
        }
        value
    }

    /// Reads the wire shape, including the legacy `provider` key and object-map options.
    pub fn from_json(value: &Value) -> Option<Self> {
        let instance_id = value
            .get("instanceId")
            .or_else(|| value.get("provider"))
            .and_then(Value::as_str)?;
        let model = value.get("model").and_then(Value::as_str)?;
        let options = match value.get("options") {
            Some(Value::Array(items)) => items
                .iter()
                .filter_map(|item| {
                    Some((
                        item.get("id")?.as_str()?.to_owned(),
                        item.get("value")?.clone(),
                    ))
                })
                .collect(),
            Some(Value::Object(map)) => map.iter().map(|(k, v)| (k.clone(), v.clone())).collect(),
            _ => Vec::new(),
        };
        Some(Self {
            instance_id: instance_id.into(),
            model: model.into(),
            options,
        })
    }

    pub fn option(&self, id: &str) -> Option<&Value> {
        self.options
            .iter()
            .find(|(key, _)| key == id)
            .map(|(_, v)| v)
    }

    pub fn set_option(&mut self, id: &str, value: Value) {
        match self.options.iter_mut().find(|(key, _)| key == id) {
            Some(entry) => entry.1 = value,
            None => self.options.push((id.into(), value)),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct OptionChoice {
    pub id: String,
    pub label: String,
    pub is_default: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum OptionKind {
    Select(Vec<OptionChoice>),
    Boolean,
}

/// One model option (`ProviderOptionDescriptor`), such as reasoning effort or fast mode.
#[derive(Clone, Debug, PartialEq)]
pub struct OptionDescriptor {
    pub id: String,
    pub label: String,
    pub kind: OptionKind,
    pub current: Option<Value>,
}

impl OptionDescriptor {
    /// The value a selection without this option runs with.
    pub fn default_value(&self) -> Value {
        if let Some(current) = &self.current {
            return current.clone();
        }
        match &self.kind {
            OptionKind::Boolean => Value::Bool(false),
            OptionKind::Select(choices) => choices
                .iter()
                .find(|c| c.is_default)
                .or(choices.first())
                .map_or(Value::Null, |c| Value::String(c.id.clone())),
        }
    }

    pub fn value_label(&self, value: &Value) -> String {
        match (&self.kind, value) {
            (OptionKind::Boolean, Value::Bool(on)) => if *on { "On" } else { "Off" }.into(),
            (OptionKind::Select(choices), Value::String(id)) => choices
                .iter()
                .find(|c| &c.id == id)
                .map_or_else(|| id.clone(), |c| c.label.clone()),
            _ => String::new(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct ModelEntry {
    pub slug: String,
    pub name: String,
    pub is_default: bool,
    pub options: Vec<OptionDescriptor>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ProviderEntry {
    pub instance_id: String,
    pub display_name: String,
    /// Which account or subscription the instance runs on, when the server knows it.
    pub account: Option<String>,
    pub ready: bool,
    pub models: Vec<ModelEntry>,
    pub runtime_modes: Vec<RuntimeMode>,
    pub interaction_toggle: bool,
}

impl ProviderEntry {
    pub fn model(&self, slug: &str) -> Option<&ModelEntry> {
        self.models.iter().find(|m| m.slug == slug)
    }

    pub fn default_model(&self) -> Option<&ModelEntry> {
        self.models
            .iter()
            .find(|m| m.is_default)
            .or(self.models.first())
    }
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Catalog {
    /// Enabled instances with at least one model, in server order.
    pub providers: Vec<ProviderEntry>,
    pub default_selection: Option<ModelSelection>,
    pub default_runtime_mode: Option<RuntimeMode>,
}

fn text(value: &Value, key: &str) -> Option<String> {
    value.get(key).and_then(Value::as_str).map(str::to_owned)
}

fn descriptor(value: &Value, profiles: Option<&Value>) -> Vec<OptionDescriptor> {
    let capabilities = value.get("capabilities");
    let list = capabilities
        .and_then(|c| c.get("optionDescriptors"))
        .or_else(|| {
            let profile = capabilities?.get("optionProfileId")?.as_str()?;
            profiles?.get(profile)
        });
    list.and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(|d| {
            let kind = match d.get("type")?.as_str()? {
                "select" => OptionKind::Select(
                    d.get("options")?
                        .as_array()?
                        .iter()
                        .filter_map(|c| {
                            Some(OptionChoice {
                                id: text(c, "id")?,
                                label: text(c, "label")?,
                                is_default: c.get("isDefault") == Some(&Value::Bool(true)),
                            })
                        })
                        .collect(),
                ),
                "boolean" => OptionKind::Boolean,
                _ => return None,
            };
            Some(OptionDescriptor {
                id: text(d, "id")?,
                label: text(d, "label")?,
                kind,
                current: d.get("currentValue").cloned(),
            })
        })
        .collect()
}

impl Catalog {
    /// Reads `subscribeServerConfig`'s `config`.
    pub fn from_config(config: &Value) -> Self {
        let profiles = config.get("modelCapabilityProfiles");
        let providers = config
            .get("providers")
            .and_then(Value::as_array)
            .into_iter()
            .flatten()
            .filter(|p| p.get("enabled") == Some(&Value::Bool(true)))
            .filter_map(|p| {
                let instance_id = text(p, "instanceId")?;
                let auth = p.get("auth");
                let account = auth
                    .and_then(|a| text(a, "email").or_else(|| text(a, "label")))
                    .or_else(|| text(p, "badgeLabel"));
                let models: Vec<_> = p
                    .get("models")?
                    .as_array()?
                    .iter()
                    .filter_map(|m| {
                        Some(ModelEntry {
                            slug: text(m, "slug")?,
                            name: text(m, "name")?,
                            is_default: m.get("isDefault") == Some(&Value::Bool(true)),
                            options: descriptor(m, profiles),
                        })
                    })
                    .collect();
                if models.is_empty() {
                    return None;
                }
                Some(ProviderEntry {
                    display_name: text(p, "displayName").unwrap_or_else(|| instance_id.clone()),
                    instance_id,
                    account,
                    ready: p.get("status").and_then(Value::as_str) == Some("ready"),
                    models,
                    runtime_modes: p
                        .get("supportedRuntimeModes")
                        .and_then(Value::as_array)
                        .into_iter()
                        .flatten()
                        .filter_map(|m| RuntimeMode::parse(m.as_str()?))
                        .collect(),
                    interaction_toggle: p.get("showInteractionModeToggle")
                        != Some(&Value::Bool(false)),
                })
            })
            .collect();
        let settings = config.get("settings");
        Self {
            providers,
            default_selection: settings
                .and_then(|s| s.get("defaultModelSelection"))
                .and_then(ModelSelection::from_json),
            default_runtime_mode: settings
                .and_then(|s| text(s, "defaultRuntimeMode"))
                .and_then(|m| RuntimeMode::parse(&m)),
        }
    }

    pub fn provider(&self, instance_id: &str) -> Option<&ProviderEntry> {
        self.providers.iter().find(|p| p.instance_id == instance_id)
    }

    /// The model a new draft starts on: the configured default if it is offered, else the first
    /// ready provider's default model, else any provider's.
    pub fn initial_selection(&self) -> Option<ModelSelection> {
        if let Some(selection) = &self.default_selection
            && self
                .provider(&selection.instance_id)
                .is_some_and(|p| p.model(&selection.model).is_some())
        {
            return Some(selection.clone());
        }
        let provider = self
            .providers
            .iter()
            .find(|p| p.ready)
            .or(self.providers.first())?;
        Some(ModelSelection {
            instance_id: provider.instance_id.clone(),
            model: provider.default_model()?.slug.clone(),
            options: Vec::new(),
        })
    }

    /// Label for the model button: the model's name, or its slug when the catalog lacks it.
    pub fn model_label(&self, selection: &ModelSelection) -> String {
        self.provider(&selection.instance_id)
            .and_then(|p| p.model(&selection.model))
            .map_or_else(|| selection.model.clone(), |m| m.name.clone())
    }

    pub fn options_for(&self, selection: &ModelSelection) -> &[OptionDescriptor] {
        self.provider(&selection.instance_id)
            .and_then(|p| p.model(&selection.model))
            .map_or(&[], |m| m.options.as_slice())
    }

    /// Models whose provider name, account, model name or slug contain every word of `query`
    /// (case-insensitive), grouped by provider in catalog order.
    pub fn search(&self, query: &str) -> Vec<(&ProviderEntry, Vec<&ModelEntry>)> {
        let words: Vec<String> = query.split_whitespace().map(str::to_lowercase).collect();
        self.providers
            .iter()
            .filter_map(|provider| {
                let models: Vec<&ModelEntry> = provider
                    .models
                    .iter()
                    .filter(|model| {
                        let haystack = format!(
                            "{} {} {} {}",
                            provider.display_name,
                            provider.account.as_deref().unwrap_or_default(),
                            model.name,
                            model.slug
                        )
                        .to_lowercase();
                        words.iter().all(|word| haystack.contains(word.as_str()))
                    })
                    .collect();
                (!models.is_empty() || (words.is_empty() && provider.models.is_empty()))
                    .then_some((provider, models))
            })
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> Value {
        json!({
            "providers": [
                {"instanceId": "codex", "enabled": true, "status": "error", "auth": {"status": "unknown"},
                 "models": []},
                {"instanceId": "claudeAgent", "displayName": "Claude", "enabled": true, "status": "warning",
                 "auth": {"status": "authenticated", "email": "me@example.com"},
                 "models": [
                    {"slug": "opus", "name": "Opus", "isDefault": true, "isCustom": false, "capabilities": {
                        "optionDescriptors": [
                            {"id": "effort", "label": "Effort", "type": "select", "options": [
                                {"id": "low", "label": "Low"}, {"id": "high", "label": "High", "isDefault": true}]},
                            {"id": "fastMode", "label": "Fast mode", "type": "boolean"},
                            {"id": "future", "label": "Future", "type": "slider"}]}},
                    {"slug": "haiku", "name": "Haiku", "isCustom": false, "capabilities": {"optionProfileId": "p1"}}]},
                {"instanceId": "cursor", "enabled": false, "status": "disabled", "auth": {"status": "unknown"},
                 "models": [{"slug": "x", "name": "X", "isCustom": false, "capabilities": null}]},
                {"instanceId": "devReplay", "displayName": "Replay (dev)", "enabled": true, "status": "ready",
                 "auth": {"status": "unknown"}, "supportedRuntimeModes": ["auto", "full-access", "later"],
                 "showInteractionModeToggle": false,
                 "models": [{"slug": "default", "name": "Default", "isDefault": true, "isCustom": false,
                             "capabilities": {"optionDescriptors": []}}]},
            ],
            "modelCapabilityProfiles": {"p1": [{"id": "thinking", "label": "Thinking", "type": "boolean", "currentValue": true}]},
            "settings": {"defaultModelSelection": null, "defaultRuntimeMode": "full-access"},
        })
    }

    #[test]
    fn search_matches_every_word_across_provider_and_model() {
        let catalog = Catalog::from_config(&config());
        let found = |query: &str| -> Vec<String> {
            catalog
                .search(query)
                .into_iter()
                .flat_map(|(p, models)| {
                    models
                        .into_iter()
                        .map(|m| format!("{}/{}", p.instance_id, m.slug))
                })
                .collect()
        };
        assert_eq!(
            found(""),
            ["claudeAgent/opus", "claudeAgent/haiku", "devReplay/default"]
        );
        assert_eq!(found("HAI"), ["claudeAgent/haiku"]);
        assert_eq!(found("replay def"), ["devReplay/default"]);
        assert_eq!(found("example.com opus"), ["claudeAgent/opus"]);
        assert!(found("replay opus").is_empty());
    }

    #[test]
    fn reads_providers_models_and_options() {
        let catalog = Catalog::from_config(&config());
        let ids: Vec<_> = catalog
            .providers
            .iter()
            .map(|p| p.instance_id.as_str())
            .collect();
        assert_eq!(ids, ["claudeAgent", "devReplay"]);
        let claude = &catalog.providers[0];
        assert_eq!(claude.account.as_deref(), Some("me@example.com"));
        assert!(!claude.ready);
        assert!(claude.interaction_toggle);
        let opus = claude.model("opus").unwrap();
        assert_eq!(
            opus.options.len(),
            2,
            "unknown descriptor types are skipped"
        );
        assert_eq!(opus.options[0].default_value(), json!("high"));
        assert_eq!(opus.options[1].default_value(), json!(false));
        let haiku = claude.model("haiku").unwrap();
        assert_eq!(haiku.options[0].id, "thinking");
        assert_eq!(haiku.options[0].default_value(), json!(true));
        let replay = &catalog.providers[1];
        assert_eq!(
            replay.runtime_modes,
            [RuntimeMode::Auto, RuntimeMode::FullAccess]
        );
        assert!(!replay.interaction_toggle);
        assert_eq!(catalog.default_runtime_mode, Some(RuntimeMode::FullAccess));
    }

    #[test]
    fn initial_selection_prefers_a_ready_provider() {
        let mut catalog = Catalog::from_config(&config());
        let selection = catalog.initial_selection().unwrap();
        assert_eq!(
            (selection.instance_id.as_str(), selection.model.as_str()),
            ("devReplay", "default")
        );
        catalog.default_selection = Some(ModelSelection {
            instance_id: "claudeAgent".into(),
            model: "haiku".into(),
            options: vec![],
        });
        assert_eq!(catalog.initial_selection().unwrap().model, "haiku");
        catalog.default_selection.as_mut().unwrap().model = "gone".into();
        assert_eq!(catalog.initial_selection().unwrap().model, "default");
    }

    #[test]
    fn model_selection_round_trips_and_reads_legacy_shapes() {
        let mut selection = ModelSelection {
            instance_id: "claudeAgent".into(),
            model: "opus".into(),
            options: vec![],
        };
        assert_eq!(
            selection.to_json(),
            json!({"instanceId": "claudeAgent", "model": "opus"})
        );
        selection.set_option("effort", json!("low"));
        selection.set_option("effort", json!("high"));
        selection.set_option("fastMode", json!(true));
        let wire = selection.to_json();
        assert_eq!(
            wire["options"],
            json!([{"id": "effort", "value": "high"}, {"id": "fastMode", "value": true}])
        );
        assert_eq!(ModelSelection::from_json(&wire), Some(selection));
        let legacy = ModelSelection::from_json(
            &json!({"provider": "codex", "model": "m", "options": {"effort": "low"}}),
        )
        .unwrap();
        assert_eq!(legacy.instance_id, "codex");
        assert_eq!(legacy.option("effort"), Some(&json!("low")));
    }

    #[test]
    fn runtime_modes_narrow_to_the_provider() {
        let (modes, mode) = compatible_runtime_mode(RuntimeMode::AutoAcceptEdits, &[]);
        assert_eq!((modes.len(), mode), (4, RuntimeMode::AutoAcceptEdits));
        let (modes, mode) = compatible_runtime_mode(
            RuntimeMode::AutoAcceptEdits,
            &[RuntimeMode::FullAccess, RuntimeMode::ApprovalRequired],
        );
        assert_eq!(
            modes,
            [RuntimeMode::ApprovalRequired, RuntimeMode::FullAccess]
        );
        assert_eq!(mode, RuntimeMode::ApprovalRequired);
        let labels: Vec<_> = RuntimeMode::ALL.iter().map(|m| m.label()).collect();
        assert_eq!(
            labels,
            ["Supervised", "Auto-accept edits", "Auto", "Full access"]
        );
    }
}
