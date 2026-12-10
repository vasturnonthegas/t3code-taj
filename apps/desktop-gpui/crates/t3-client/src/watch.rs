//! A latest-value cell with async change notification, independent of any runtime.

use event_listener::Event;
use std::sync::{Arc, Mutex};

struct Inner<T> {
    slot: Mutex<Slot<T>>,
    changed: Event,
}

struct Slot<T> {
    version: u64,
    value: T,
    closed: bool,
}

pub(crate) struct Watch<T> {
    inner: Arc<Inner<T>>,
}

/// Observes a value owned by the I/O thread. Cloning starts a new observer at the current value.
pub struct WatchReceiver<T> {
    inner: Arc<Inner<T>>,
    seen: u64,
}

impl<T: Clone> Watch<T> {
    pub(crate) fn new(value: T) -> Self {
        Watch {
            inner: Arc::new(Inner {
                slot: Mutex::new(Slot {
                    version: 0,
                    value,
                    closed: false,
                }),
                changed: Event::new(),
            }),
        }
    }

    pub(crate) fn set(&self, value: T) {
        let mut slot = self.inner.slot.lock().unwrap();
        slot.version += 1;
        slot.value = value;
        drop(slot);
        self.inner.changed.notify(usize::MAX);
    }

    pub(crate) fn subscribe(&self) -> WatchReceiver<T> {
        let seen = self.inner.slot.lock().unwrap().version;
        WatchReceiver {
            inner: self.inner.clone(),
            seen,
        }
    }
}

impl<T> Drop for Watch<T> {
    fn drop(&mut self) {
        self.inner.slot.lock().unwrap().closed = true;
        self.inner.changed.notify(usize::MAX);
    }
}

impl<T: Clone> WatchReceiver<T> {
    pub fn get(&self) -> T {
        self.inner.slot.lock().unwrap().value.clone()
    }

    /// Waits for a value newer than the last one this receiver returned. Intermediate values
    /// may be skipped. `None` once the owner is gone and the last value was seen.
    pub async fn changed(&mut self) -> Option<T> {
        loop {
            let listener = self.inner.changed.listen();
            {
                let slot = self.inner.slot.lock().unwrap();
                if slot.version != self.seen {
                    self.seen = slot.version;
                    return Some(slot.value.clone());
                }
                if slot.closed {
                    return None;
                }
            }
            listener.await;
        }
    }

    /// The current value if it matches, otherwise the first later value that does.
    pub async fn wait_for(&mut self, mut accept: impl FnMut(&T) -> bool) -> Option<T> {
        let current = {
            let slot = self.inner.slot.lock().unwrap();
            self.seen = slot.version;
            slot.value.clone()
        };
        if accept(&current) {
            return Some(current);
        }
        while let Some(value) = self.changed().await {
            if accept(&value) {
                return Some(value);
            }
        }
        None
    }
}

impl<T> Clone for WatchReceiver<T> {
    fn clone(&self) -> Self {
        WatchReceiver {
            inner: self.inner.clone(),
            seen: self.inner.slot.lock().unwrap().version,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use futures::FutureExt;

    #[test]
    fn late_clone_waits_for_the_next_transition() {
        let watch = Watch::new(0);
        let startup = watch.subscribe();
        watch.set(1);
        let mut late = startup.clone();
        assert_eq!(late.get(), 1);
        assert!(late.changed().now_or_never().is_none());
        watch.set(2);
        assert_eq!(late.changed().now_or_never(), Some(Some(2)));
    }

    #[test]
    fn wait_for_consumes_the_matching_version() {
        let watch = Watch::new(0);
        let mut receiver = watch.subscribe();
        watch.set(1);
        assert_eq!(receiver.wait_for(|&n| n == 1).now_or_never(), Some(Some(1)));
        assert!(receiver.changed().now_or_never().is_none());
        watch.set(2);
        assert_eq!(receiver.changed().now_or_never(), Some(Some(2)));
    }
}
