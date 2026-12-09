//! The settings descriptor table: one entry per setting row, read and written through one generic
//! row renderer. Labels and help text are ported from the web panels; each entry cites its source.

use serde_json::{Map, Value, json};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Page {
    General,
    Appearance,
    Chat,
    Providers,
    Orchestrator,
    About,
}

impl Page {
    pub const ALL: [Page; 6] = [
        Page::General,
        Page::Appearance,
        Page::Chat,
        Page::Providers,
        Page::Orchestrator,
        Page::About,
    ];

    pub fn slug(self) -> &'static str {
        match self {
            Page::General => "general",
            Page::Appearance => "appearance",
            Page::Chat => "chat",
            Page::Providers => "providers",
            Page::Orchestrator => "orchestrator",
            Page::About => "about",
        }
    }

    pub fn title(self) -> &'static str {
        match self {
            Page::General => "General",
            Page::Appearance => "Appearance",
            Page::Chat => "Chat",
            Page::Providers => "Providers",
            Page::Orchestrator => "Orchestrator",
            Page::About => "About",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Choice {
    pub value: &'static str,
    pub label: &'static str,
    /// Shown as the row's help while this choice is selected, when the field has none.
    pub help: &'static str,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Control {
    Toggle,
    Choice(&'static [Choice]),
    /// A whole number that can be switched off (`null`); switching on starts at `default`.
    OptionalNumber {
        min: i64,
        max: i64,
        default: i64,
        unit: &'static str,
    },
}

/// Where a field's value lives.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Store {
    /// A top-level `ServerSettings` key, written with `server.updateSettings`.
    Server,
    /// Kept by this client (the web keeps appearance client-side too).
    Local,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Field {
    pub key: &'static str,
    pub page: Page,
    pub section: &'static str,
    pub label: &'static str,
    pub help: &'static str,
    pub control: Control,
    pub store: Store,
}

impl Field {
    pub fn id(&self) -> String {
        format!("settings.field.{}", self.key)
    }

    /// Case-insensitive match on the label, help text and section.
    pub fn matches(&self, query: &str) -> bool {
        let query = query.trim().to_lowercase();
        query.is_empty()
            || [self.label, self.help, self.section]
                .iter()
                .any(|text| text.to_lowercase().contains(&query))
    }
}

pub const THEME_KEY: &str = "theme";

/// `apps/web/src/components/settings/AppearanceSettingsPanel.tsx` (theme mode).
const THEME_CHOICES: &[Choice] = &[
    Choice {
        value: "system",
        label: "System",
        help: "Follow the operating system's light or dark appearance.",
    },
    Choice {
        value: "light",
        label: "Light",
        help: "",
    },
    Choice {
        value: "dark",
        label: "Dark",
        help: "",
    },
];

/// `apps/web/src/components/settings/SettingsPanels.tsx:147-155`.
const STREAMING_CHOICES: &[Choice] = &[
    Choice {
        value: "paragraph",
        label: "Show finished paragraphs",
        help: "Each paragraph or code block appears as soon as it is complete.",
    },
    Choice {
        value: "turn",
        label: "Wait for the full response",
        help: "Text appears once the agent finishes its turn.",
    },
];

/// `apps/web/src/components/chat/runtimeModeConfig.ts:24-41`.
pub const RUNTIME_CHOICES: &[Choice] = &[
    Choice {
        value: "approval-required",
        label: "Supervised",
        help: "Ask before commands and file changes.",
    },
    Choice {
        value: "auto-accept-edits",
        label: "Auto-accept edits",
        help: "Auto-approve edits, ask before other actions.",
    },
    Choice {
        value: "auto",
        label: "Auto",
        help: "Supported providers approve routine actions; others still ask.",
    },
    Choice {
        value: "full-access",
        label: "Full access",
        help: "Allow commands and edits without prompts.",
    },
];

pub const FIELDS: &[Field] = &[
    // SettingsPanels.tsx:2371-2372 (Maintenance).
    Field {
        key: "enableProviderUpdateChecks",
        page: Page::General,
        section: "Maintenance",
        label: "Provider update checks",
        help: "Check installed provider CLIs for newer available versions and fetch model catalog updates. When off, new models may not appear.",
        control: Control::Toggle,
        store: Store::Server,
    },
    // SettingsPanels.tsx:2398-2401.
    Field {
        key: "continueThreadsAfterServerUpdate",
        page: Page::General,
        section: "Maintenance",
        label: "Continue threads after restarts",
        help: "Automatically resume interrupted threads after an update, crash, or machine restart.",
        control: Control::Toggle,
        store: Store::Server,
    },
    // SettingsPanels.tsx:2441-2442.
    Field {
        key: "keepAwakeWhileAgentsWork",
        page: Page::General,
        section: "Maintenance",
        label: "Keep awake while agents work",
        help: "Stop the computer from going to sleep while agents are working, and let it sleep once they finish. Closing a laptop lid still puts it to sleep.",
        control: Control::Toggle,
        store: Store::Server,
    },
    // ProjectDefaultsSettings.tsx:366-374, settingsSearch.ts:357-358.
    Field {
        key: "defaultRuntimeMode",
        page: Page::General,
        section: "New threads",
        label: "Permissions",
        help: "Default permissions for new threads. Projects can override them.",
        control: Control::Choice(RUNTIME_CHOICES),
        store: Store::Server,
    },
    // SettingsPanels.tsx:2017-2020 (New projects).
    Field {
        key: "ghqCloneLayout",
        page: Page::General,
        section: "New projects",
        label: "Clone into host folders",
        help: "Clones go to github.com/owner/repo under the add-project folder, like ghq.",
        control: Control::Toggle,
        store: Store::Server,
    },
    // AppearanceSettingsPanel.tsx (theme), kept client-side like the web.
    Field {
        key: THEME_KEY,
        page: Page::Appearance,
        section: "Theme",
        label: "Theme",
        help: "",
        control: Control::Choice(THEME_CHOICES),
        store: Store::Local,
    },
    // SettingsPanels.tsx:2297-2343.
    Field {
        key: "responseStreamingMode",
        page: Page::Chat,
        section: "Responses",
        label: "Response streaming",
        help: "",
        control: Control::Choice(STREAMING_CHOICES),
        store: Store::Server,
    },
    // SettingsPanels.tsx:2051-2054 (Usage limits).
    Field {
        key: "autoResumeLimitedThreads",
        page: Page::Chat,
        section: "Usage limits",
        label: "Resume usage limits",
        help: "Automatically resume threads when their usage limits reset. You can cancel auto-resume in each thread.",
        control: Control::Toggle,
        store: Store::Server,
    },
    // SettingsPanels.tsx:2067-2070.
    Field {
        key: "snoozeLimitedThreads",
        page: Page::Chat,
        section: "Usage limits",
        label: "Snooze until limits reset",
        help: "Snooze threads until their usage limits reset. Enable auto-resume to continue the agent after the reset.",
        control: Control::Toggle,
        store: Store::Server,
    },
    // SettingsPanels.tsx:2088-2091 (Auto-settle).
    Field {
        key: "sidebarAutoSettleOnMerge",
        page: Page::Chat,
        section: "Auto-settle",
        label: "Auto-settle merged threads",
        help: "Settle a thread when its pull request merges. Closed pull requests still settle automatically.",
        control: Control::Toggle,
        store: Store::Server,
    },
    // SettingsPanels.tsx:2118-2160; days bounds settings.ts:107-116.
    Field {
        key: "sidebarAutoSettleAfterDays",
        page: Page::Chat,
        section: "Auto-settle",
        label: "Auto-settle inactive threads",
        help: "Sidebar threads with no activity for this long settle automatically. Any new activity un-settles a thread automatically.",
        control: Control::OptionalNumber {
            min: 1,
            max: 90,
            default: 7,
            unit: "days",
        },
        store: Store::Server,
    },
    // SettingsPanels.tsx:2166-2170.
    Field {
        key: "sidebarAutoSettleKeepPullRequests",
        page: Page::Chat,
        section: "Auto-settle",
        label: "Keep threads with a PR",
        help: "Inactivity does not settle threads with a pull request. Merge and close still do.",
        control: Control::Toggle,
        store: Store::Server,
    },
];

pub fn field(key: &str) -> Option<&'static Field> {
    FIELDS.iter().find(|field| field.key == key)
}

pub fn page_fields(page: Page) -> impl Iterator<Item = &'static Field> {
    FIELDS.iter().filter(move |field| field.page == page)
}

/// Fields whose label, help or section match `query`, in table order.
pub fn search(query: &str) -> Vec<&'static Field> {
    FIELDS.iter().filter(|field| field.matches(query)).collect()
}

/// One settings change: a path of object keys from the settings root, and its new value.
pub type Change = (Vec<&'static str>, Value);

pub fn get_path<'a>(root: &'a Value, path: &[&str]) -> Option<&'a Value> {
    path.iter().try_fold(root, |value, key| value.get(*key))
}

/// Writes `value` at `path`, creating objects on the way.
pub fn set_path(root: &mut Value, path: &[&str], value: Value) {
    let Some((last, parents)) = path.split_last() else {
        *root = value;
        return;
    };
    let mut node = root;
    for key in parents {
        if !node.get(*key).is_some_and(Value::is_object) {
            node[*key] = json!({});
        }
        node = &mut node[*key];
    }
    node[*last] = value;
}

/// The `server.updateSettings` patch that applies `changes` to `current`: only the leaves that
/// differ, nested the same way (the server replaces each patched leaf whole, e.g.
/// `orchestrator.workerModelSelection` without touching `orchestrator.threadId`). `None` when
/// nothing changes.
pub fn build_patch(current: &Value, changes: &[Change]) -> Option<Value> {
    let mut patch = Value::Object(Map::new());
    let mut changed = false;
    for (path, value) in changes {
        if get_path(current, path) != Some(value) {
            set_path(&mut patch, path, value.clone());
            changed = true;
        }
    }
    changed.then_some(patch)
}

/// The value a control moves to when the user steps a number by `delta`, clamped to its range.
pub fn step_number(control: Control, current: &Value, delta: i64) -> Option<Value> {
    let Control::OptionalNumber { min, max, .. } = control else {
        return None;
    };
    let value = current.as_i64()?;
    Some(json!((value + delta).clamp(min, max)))
}

/// The value an optional number moves to when its switch flips.
pub fn toggle_optional(control: Control, on: bool) -> Option<Value> {
    let Control::OptionalNumber { default, .. } = control else {
        return None;
    };
    Some(if on { json!(default) } else { Value::Null })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn table_is_well_formed() {
        let mut keys: Vec<_> = FIELDS.iter().map(|f| f.key).collect();
        keys.sort_unstable();
        keys.dedup();
        assert_eq!(keys.len(), FIELDS.len(), "duplicate keys");
        for field in FIELDS {
            assert!(!field.label.is_empty());
            assert!(
                !matches!(
                    field.page,
                    Page::Providers | Page::Orchestrator | Page::About
                ),
                "{} sits on a page with its own layout",
                field.key
            );
            if let Control::Choice(choices) = field.control {
                assert!(choices.len() >= 2);
            }
        }
    }

    #[test]
    fn patch_holds_only_changed_leaves() {
        let current = json!({"a": true, "b": "turn", "c": null,
            "orchestrator": {"threadId": "t1", "workerModelSelection": null}});
        let change = |path: Vec<&'static str>, value: Value| (path, value);
        assert_eq!(
            build_patch(
                &current,
                &[
                    change(vec!["a"], json!(true)),
                    change(vec!["b"], json!("paragraph"))
                ]
            ),
            Some(json!({"b": "paragraph"}))
        );
        assert_eq!(
            build_patch(&current, &[change(vec!["a"], json!(true))]),
            None
        );
        assert_eq!(
            build_patch(
                &current,
                &[
                    change(vec!["c"], json!(7)),
                    change(vec!["new"], json!(false))
                ]
            ),
            Some(json!({"c": 7, "new": false}))
        );
        let worker = json!({"instanceId": "codex", "model": "gpt-5"});
        assert_eq!(
            build_patch(
                &current,
                &[change(
                    vec!["orchestrator", "workerModelSelection"],
                    worker.clone()
                )]
            ),
            Some(json!({"orchestrator": {"workerModelSelection": worker}}))
        );
        assert_eq!(
            build_patch(
                &current,
                &[change(vec!["orchestrator", "threadId"], Value::Null)]
            ),
            Some(json!({"orchestrator": {"threadId": null}}))
        );
        let mut settings = current.clone();
        set_path(&mut settings, &["orchestrator", "threadId"], Value::Null);
        set_path(&mut settings, &["fresh", "nested"], json!(1));
        assert_eq!(
            settings["orchestrator"],
            json!({"threadId": null, "workerModelSelection": null})
        );
        assert_eq!(get_path(&settings, &["fresh", "nested"]), Some(&json!(1)));
    }

    #[test]
    fn number_steps_clamp_and_toggle() {
        let control = field("sidebarAutoSettleAfterDays").unwrap().control;
        assert_eq!(step_number(control, &json!(7), 1), Some(json!(8)));
        assert_eq!(step_number(control, &json!(1), -1), Some(json!(1)));
        assert_eq!(step_number(control, &json!(90), 1), Some(json!(90)));
        assert_eq!(step_number(control, &Value::Null, 1), None);
        assert_eq!(toggle_optional(control, true), Some(json!(7)));
        assert_eq!(toggle_optional(control, false), Some(Value::Null));
        assert_eq!(step_number(Control::Toggle, &json!(1), 1), None);
    }

    #[test]
    fn search_matches_label_help_and_section() {
        let keys = |q: &str| search(q).into_iter().map(|f| f.key).collect::<Vec<_>>();
        assert_eq!(keys("SNOOZE"), ["snoozeLimitedThreads"]);
        assert!(keys("usage limits").contains(&"autoResumeLimitedThreads"));
        assert_eq!(keys("").len(), FIELDS.len());
        assert!(keys("no such setting").is_empty());
    }
}
