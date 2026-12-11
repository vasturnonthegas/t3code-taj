use std::collections::HashMap;

pub trait HasId {
    fn id(&self) -> &str;
}

/// An ordered list with an id index: O(1) lookup, replace and append. Inserting or removing in
/// the middle reindexes only the rows after that point.
#[derive(Debug, Clone)]
pub struct Keyed<T> {
    items: Vec<T>,
    index: HashMap<String, usize>,
}

impl<T> Default for Keyed<T> {
    fn default() -> Self {
        Keyed {
            items: Vec::new(),
            index: HashMap::new(),
        }
    }
}

impl<T: HasId> Keyed<T> {
    /// Later duplicates replace earlier ones in place, as repeated `upsertEntity` calls would.
    pub fn from_vec(items: Vec<T>) -> Self {
        let mut keyed = Keyed {
            items: Vec::with_capacity(items.len()),
            index: HashMap::with_capacity(items.len()),
        };
        for item in items {
            keyed.upsert(item);
        }
        keyed
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn as_slice(&self) -> &[T] {
        &self.items
    }

    pub fn iter(&self) -> std::slice::Iter<'_, T> {
        self.items.iter()
    }

    pub fn position(&self, id: &str) -> Option<usize> {
        self.index.get(id).copied()
    }

    pub fn get(&self, id: &str) -> Option<&T> {
        self.position(id).map(|i| &self.items[i])
    }

    pub fn get_mut(&mut self, id: &str) -> Option<&mut T> {
        self.position(id).map(|i| &mut self.items[i])
    }

    pub fn at(&self, index: usize) -> &T {
        &self.items[index]
    }

    pub fn at_mut(&mut self, index: usize) -> &mut T {
        &mut self.items[index]
    }

    /// Replaces in place or appends (`upsertEntity`). Returns the position.
    pub fn upsert(&mut self, item: T) -> usize {
        match self.index.get(item.id()) {
            Some(&i) => {
                self.items[i] = item;
                i
            }
            None => {
                let i = self.items.len();
                self.index.insert(item.id().to_owned(), i);
                self.items.push(item);
                i
            }
        }
    }

    pub fn insert(&mut self, at: usize, item: T) {
        debug_assert!(!self.index.contains_key(item.id()));
        self.items.insert(at, item);
        self.reindex_from(at);
    }

    pub fn remove(&mut self, id: &str) -> Option<T> {
        let at = self.index.remove(id)?;
        let item = self.items.remove(at);
        self.reindex_from(at);
        Some(item)
    }

    pub fn retain(&mut self, mut keep: impl FnMut(&T) -> bool) -> bool {
        let before = self.items.len();
        self.items.retain(|item| keep(item));
        if self.items.len() == before {
            return false;
        }
        self.index.clear();
        self.reindex_from(0);
        true
    }

    /// Replaces the whole order, e.g. after a history page is merged in front.
    pub fn replace_all(&mut self, items: Vec<T>) {
        self.items = items;
        self.index.clear();
        self.reindex_from(0);
    }

    pub fn into_vec(self) -> Vec<T> {
        self.items
    }

    fn reindex_from(&mut self, from: usize) {
        for (i, item) in self.items.iter().enumerate().skip(from) {
            self.index.insert(item.id().to_owned(), i);
        }
    }
}

impl<'a, T> IntoIterator for &'a Keyed<T> {
    type Item = &'a T;
    type IntoIter = std::slice::Iter<'a, T>;
    fn into_iter(self) -> Self::IntoIter {
        self.items.iter()
    }
}

macro_rules! has_id {
    ($($ty:ident),* $(,)?) => {
        $(impl HasId for t3_contracts::types::$ty {
            fn id(&self) -> &str { &self.id }
        })*
    };
}

has_id!(
    OrchestrationProjectShell,
    OrchestrationV2ThreadShell,
    OrchestrationV2RunAttempt,
    OrchestrationV2CheckpointScope,
    OrchestrationV2Checkpoint,
    OrchestrationV2ContextHandoff,
    OrchestrationV2ContextTransfer,
    OrchestrationV2ThreadProjectionMessagesItem,
    OrchestrationV2ExecutionNode,
    OrchestrationV2ProviderSession,
    OrchestrationV2ProviderThread,
    OrchestrationV2ProviderTurn,
    OrchestrationV2Run,
    OrchestrationV2RuntimeRequest,
    OrchestrationV2Subagent,
);
