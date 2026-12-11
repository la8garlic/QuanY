use std::{
    collections::HashSet,
    sync::{
        atomic::{AtomicU8, Ordering},
        Mutex, MutexGuard, PoisonError,
    },
};
use tokio::sync::Notify;

/// Which stage of shutting down the process is in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub(super) enum ExitPhase {
    Idle = 0,
    Draining = 1,
    Allowed = 2,
}

impl ExitPhase {
    fn load(phase: u8) -> Self {
        match phase {
            x if x == Self::Draining as u8 => Self::Draining,
            x if x == Self::Allowed as u8 => Self::Allowed,
            _ => Self::Idle,
        }
    }
}

/// The windows still expected to report `Destroyed`, plus the wake-up once the set empties.
/// It lets shutdown await destruction without borrowing `AppHandle` across an await point.
#[derive(Default)]
pub(super) struct ExitDrain {
    phase: AtomicU8,
    pub(super) pending: Mutex<HashSet<String>>,
    drained: Notify,
}

impl ExitDrain {
    fn lock_pending(&self) -> MutexGuard<'_, HashSet<String>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub(super) fn phase(&self) -> ExitPhase {
        ExitPhase::load(self.phase.load(Ordering::Acquire))
    }

    pub(super) fn allow(&self) {
        self.phase
            .store(ExitPhase::Allowed as u8, Ordering::Release);
    }

    pub(super) fn begin(&self, labels: impl IntoIterator<Item = String>) -> bool {
        let waiting = {
            let mut pending = self.lock_pending();
            pending.clear();
            pending.extend(labels);
            !pending.is_empty()
        };
        self.phase
            .store(ExitPhase::Draining as u8, Ordering::Release);
        waiting
    }

    pub(super) fn note_destroyed(&self, label: &str) {
        let emptied = {
            let mut pending = self.lock_pending();
            pending.remove(label);
            pending.is_empty()
        };
        if emptied {
            self.drained.notify_waiters();
        }
    }

    pub(super) async fn wait_until_drained(&self) {
        loop {
            let notified = self.drained.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            let empty = self.lock_pending().is_empty();
            if empty {
                return;
            }
            notified.await;
        }
    }
}
