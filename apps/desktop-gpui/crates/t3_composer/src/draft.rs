//! Drafts kept in memory per target, prompt history for ArrowUp recall, large-paste folding and
//! the client-side slash commands. Pure.

use std::collections::HashMap;

/// Pasted text this size or larger becomes an attachment (`packages/client-runtime/src/textPaste.ts`).
pub const PASTED_TEXT_ATTACHMENT_THRESHOLD_BYTES: usize = 32 * 1024;
const HISTORY_LIMIT: usize = 100;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PastedText {
    pub id: String,
    pub name: String,
    pub text: String,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Draft {
    pub text: String,
    pub attachments: Vec<PastedText>,
}

impl Draft {
    pub fn is_empty(&self) -> bool {
        self.text.trim().is_empty() && self.attachments.is_empty()
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum DraftKey {
    Thread(String),
    NewThread,
}

#[derive(Default)]
pub struct DraftStore {
    drafts: HashMap<DraftKey, Draft>,
}

impl DraftStore {
    pub fn take(&mut self, key: &DraftKey) -> Draft {
        self.drafts.remove(key).unwrap_or_default()
    }

    pub fn put(&mut self, key: DraftKey, draft: Draft) {
        if draft.is_empty() {
            self.drafts.remove(&key);
        } else {
            self.drafts.insert(key, draft);
        }
    }
}

pub enum Paste {
    Inline,
    Attachment(PastedText),
}

pub fn classify_paste(text: &str, next_index: usize) -> Paste {
    if text.len() < PASTED_TEXT_ATTACHMENT_THRESHOLD_BYTES {
        return Paste::Inline;
    }
    Paste::Attachment(PastedText {
        id: format!("pasted-{}", uuid::Uuid::new_v4().simple()),
        name: format!("Pasted text {next_index}.txt"),
        text: text.into(),
    })
}

/// Sent prompts, oldest first. ArrowUp walks back from the newest; ArrowDown walks forward and
/// past the newest restores what was being written.
#[derive(Default)]
pub struct PromptHistory {
    entries: Vec<String>,
    cursor: Option<usize>,
    stashed: String,
}

impl PromptHistory {
    pub fn push(&mut self, prompt: &str) {
        let prompt = prompt.trim();
        self.cursor = None;
        if prompt.is_empty() || self.entries.last().is_some_and(|last| last == prompt) {
            return;
        }
        self.entries.push(prompt.into());
        if self.entries.len() > HISTORY_LIMIT {
            self.entries.remove(0);
        }
    }

    pub fn is_browsing(&self) -> bool {
        self.cursor.is_some()
    }

    pub fn reset(&mut self) {
        self.cursor = None;
    }

    /// The prompt to show after ArrowUp, given the current text.
    pub fn older(&mut self, current: &str) -> Option<String> {
        let index = match self.cursor {
            None => {
                self.stashed = current.into();
                self.entries.len().checked_sub(1)?
            }
            Some(index) => index.checked_sub(1)?,
        };
        self.cursor = Some(index);
        Some(self.entries[index].clone())
    }

    /// The prompt to show after ArrowDown while browsing.
    pub fn newer(&mut self) -> Option<String> {
        let index = self.cursor?;
        if index + 1 < self.entries.len() {
            self.cursor = Some(index + 1);
            Some(self.entries[index + 1].clone())
        } else {
            self.cursor = None;
            Some(std::mem::take(&mut self.stashed))
        }
    }
}

/// Slash commands the composer runs itself. `/goal`, `/compact` and the rest go to the server as text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClientCommand {
    Model,
}

pub fn client_command(text: &str) -> Option<ClientCommand> {
    let mut words = text.trim().split_whitespace();
    match (words.next(), words.next()) {
        (Some(command), None) if command.eq_ignore_ascii_case("/model") => {
            Some(ClientCommand::Model)
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn large_pastes_become_attachments() {
        assert!(matches!(classify_paste("short", 1), Paste::Inline));
        let just_under = "x".repeat(PASTED_TEXT_ATTACHMENT_THRESHOLD_BYTES - 1);
        assert!(matches!(classify_paste(&just_under, 1), Paste::Inline));
        let big = "é".repeat(PASTED_TEXT_ATTACHMENT_THRESHOLD_BYTES / 2);
        let Paste::Attachment(attachment) = classify_paste(&big, 2) else {
            panic!("32 KiB of bytes should fold");
        };
        assert_eq!(attachment.text, big);
        assert_eq!(attachment.name, "Pasted text 2.txt");
    }

    #[test]
    fn history_walks_back_and_restores_the_draft() {
        let mut history = PromptHistory::default();
        assert_eq!(history.older("draft"), None);
        history.push("one");
        history.push("two");
        history.push("two");
        history.push("  ");
        assert_eq!(history.older("draft").as_deref(), Some("two"));
        assert_eq!(history.older("two").as_deref(), Some("one"));
        assert_eq!(history.older("one"), None);
        assert_eq!(history.newer().as_deref(), Some("two"));
        assert_eq!(history.newer().as_deref(), Some("draft"));
        assert!(!history.is_browsing());
        assert_eq!(history.newer(), None);
    }

    #[test]
    fn drafts_are_kept_per_target_and_dropped_when_empty() {
        let mut store = DraftStore::default();
        let key = DraftKey::Thread("t1".into());
        store.put(
            key.clone(),
            Draft {
                text: "half".into(),
                ..Draft::default()
            },
        );
        store.put(DraftKey::NewThread, Draft::default());
        assert_eq!(store.take(&key).text, "half");
        assert_eq!(store.take(&key), Draft::default());
    }

    #[test]
    fn only_model_is_client_side() {
        assert_eq!(client_command(" /model "), Some(ClientCommand::Model));
        assert_eq!(client_command("/MODEL"), Some(ClientCommand::Model));
        assert_eq!(client_command("/model opus"), None);
        assert_eq!(client_command("/goal ship it"), None);
        assert_eq!(client_command("/compact"), None);
    }
}
