//! Per-subscription resume cursor: after a reconnect, sync streams resubscribe with
//! `afterSequence` so the server replays only what was missed (R2 §4).

use serde_json::Value;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Resume {
    /// Resubscribe with the original payload (server config, command output).
    Restart,
    /// Resubscribe with `afterSequence` once a sequence is known; drop replayed thread events
    /// the client already delivered (the server subscribes before it reads, so replays overlap).
    AfterSequence,
    /// Never resent: a stream that runs an action (`git.runStackedAction`) must not run twice, so
    /// a dropped socket ends it with [`crate::Error::Disconnected`] instead.
    Once,
}

#[derive(Debug)]
pub struct Cursor {
    resume: Resume,
    last: Option<u64>,
}

impl Cursor {
    pub fn new(resume: Resume) -> Self {
        Self { resume, last: None }
    }

    pub fn resume(&self) -> Resume {
        self.resume
    }

    pub fn last(&self) -> Option<u64> {
        self.last
    }

    /// The payload to (re)subscribe with.
    pub fn payload(&self, base: &Value) -> Value {
        let mut payload = base.clone();
        if let (Resume::AfterSequence, Some(last), Some(fields)) =
            (self.resume, self.last, payload.as_object_mut())
        {
            fields.insert("afterSequence".into(), last.into());
        }
        payload
    }

    /// Advances the cursor past `item`; false when the item is a duplicate to drop.
    pub fn accept(&mut self, item: &Value) -> bool {
        if self.resume != Resume::AfterSequence {
            return true;
        }
        let kind = item.get("kind").and_then(Value::as_str);
        let sequence = |value: &Value, key: &str| value.get(key).and_then(Value::as_u64);
        match kind {
            // A shell snapshot naming `resolvedRepositoryIdentityRoots` is a metadata-only
            // refresh; its sequence is not a resume point.
            Some("snapshot") if item.get("resolvedRepositoryIdentityRoots").is_some() => true,
            Some("snapshot") => {
                let snapshot = sequence(item, "snapshotSequence").or_else(|| {
                    item.get("snapshot")
                        .and_then(|snapshot| sequence(snapshot, "snapshotSequence"))
                });
                if snapshot.is_some() {
                    self.last = snapshot;
                }
                true
            }
            Some("event") => match sequence(item, "sequence") {
                Some(seq) if self.last.is_some_and(|last| seq <= last) => false,
                Some(seq) => {
                    self.last = Some(seq);
                    true
                }
                None => true,
            },
            _ => {
                let seq = sequence(item, "sequence").or_else(|| sequence(item, "throughSequence"));
                if let Some(seq) = seq {
                    self.last = Some(self.last.map_or(seq, |last| last.max(seq)));
                }
                true
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn thread_cursor_resumes_after_the_last_event_and_drops_replayed_ones() {
        let mut cursor = Cursor::new(Resume::AfterSequence);
        let base = json!({"threadId": "t1"});
        assert_eq!(cursor.payload(&base), base);

        assert!(
            cursor.accept(&json!({"kind": "snapshot", "snapshotSequence": 10, "projection": {}}))
        );
        assert!(cursor.accept(&json!({"kind": "event", "sequence": 11, "event": {}})));
        assert!(cursor.accept(&json!({"kind": "synchronized"})));
        assert_eq!(
            cursor.payload(&base),
            json!({"threadId": "t1", "afterSequence": 11})
        );

        assert!(!cursor.accept(&json!({"kind": "event", "sequence": 11, "event": {}})));
        assert!(!cursor.accept(&json!({"kind": "event", "sequence": 9, "event": {}})));
        assert!(cursor.accept(&json!({"kind": "event", "sequence": 12, "event": {}})));
        assert_eq!(cursor.last(), Some(12));
    }

    #[test]
    fn fresh_snapshot_resets_the_cursor() {
        let mut cursor = Cursor::new(Resume::AfterSequence);
        cursor.accept(&json!({"kind": "event", "sequence": 50}));
        assert!(cursor.accept(&json!({"kind": "snapshot", "snapshotSequence": 40})));
        assert!(cursor.accept(&json!({"kind": "event", "sequence": 41})));
        assert_eq!(cursor.last(), Some(41));
    }

    #[test]
    fn shell_cursor_follows_snapshot_updates_and_heartbeats() {
        let mut cursor = Cursor::new(Resume::AfterSequence);
        cursor.accept(
            &json!({"kind": "snapshot", "snapshot": {"snapshotSequence": 5, "projects": []}}),
        );
        assert_eq!(cursor.last(), Some(5));
        cursor.accept(&json!({"kind": "thread.updated", "sequence": 8, "location": "active"}));
        cursor.accept(&json!({"kind": "cursor", "sequence": 9}));
        cursor.accept(&json!({"kind": "synchronized", "throughSequence": 7}));
        cursor.accept(
            &json!({"kind": "snapshot", "snapshot": {"snapshotSequence": 2},
            "resolvedRepositoryIdentityRoots": ["/w"]}),
        );
        assert_eq!(cursor.payload(&json!({})), json!({"afterSequence": 9}));
    }

    #[test]
    fn restart_subscriptions_never_carry_a_cursor() {
        let mut cursor = Cursor::new(Resume::Restart);
        assert!(cursor.accept(&json!({"kind": "event", "sequence": 3})));
        assert!(cursor.accept(&json!({"kind": "event", "sequence": 3})));
        assert_eq!(cursor.payload(&json!({"x": 1})), json!({"x": 1}));
    }
}
