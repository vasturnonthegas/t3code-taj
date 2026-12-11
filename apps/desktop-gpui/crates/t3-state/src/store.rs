use event_listener::Event;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard};

/// A reducer state shared between its sync driver and readers.
///
/// Readers never get a copy: they borrow under a short lock and compare [`Store::version`]
/// with the last one they rendered. The driver bumps the version once per applied batch.
pub struct Store<T> {
    state: Mutex<T>,
    version: AtomicU64,
    changed: Event,
}

impl<T> Store<T> {
    pub fn new(state: T) -> Self {
        Store {
            state: Mutex::new(state),
            version: AtomicU64::new(0),
            changed: Event::new(),
        }
    }

    pub fn read<R>(&self, f: impl FnOnce(&T) -> R) -> R {
        f(&self.lock())
    }

    #[cfg(test)]
    pub(crate) fn readable(&self) -> bool {
        self.state.try_lock().is_ok()
    }

    /// Increments once per change notification; cheap to poll from a render loop.
    pub fn version(&self) -> u64 {
        self.version.load(Ordering::Acquire)
    }

    /// Resolves with the current version once it differs from `seen`.
    pub async fn changed(&self, seen: u64) -> u64 {
        loop {
            let listener = self.changed.listen();
            let now = self.version();
            if now != seen {
                return now;
            }
            listener.await;
        }
    }

    /// Applies `f`; notifies readers only when it reports a change.
    pub fn update<R>(&self, f: impl FnOnce(&mut T) -> (R, bool)) -> R {
        let (result, changed) = f(&mut self.lock());
        if changed {
            self.version.fetch_add(1, Ordering::AcqRel);
            self.changed.notify(usize::MAX);
        }
        result
    }

    fn lock(&self) -> MutexGuard<'_, T> {
        self.state
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
    }
}
