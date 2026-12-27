//! Serialize replacement, revocation and the final one-use approval check.
//! Parsing, policy evaluation, operator interaction and execution stay outside
//! this critical section. The caller owns validation of the staged contents.

#[cfg(target_os = "linux")]
pub mod installation;

use monotony::MonotonicClock;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Instant;

/// A failed host check never permits dispatch.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Blocked {
    /// No valid generation is available or a required source was revoked.
    Frozen,
    /// The host must repeat validation against the current snapshot.
    Changed,
    /// At least one authority record is no longer current.
    Expired,
    /// The final one-use approval or budget reservation failed.
    Refused,
    /// A prior interrupted critical section left state uncertain.
    Poisoned,
}

struct Snapshot<T> {
    active: Option<Arc<T>>,
    expires: Option<Instant>,
    epoch: u64,
}

/// Retains the complete snapshot used during staging or analysis. The pointer
/// identity is private and never reused, even on rollback to identical bytes.
pub struct Pin<T>(Arc<Snapshot<T>>);

impl<T> Pin<T> {
    /// Revocation epoch to use when validating authority records.
    pub fn epoch(&self) -> u64 {
        self.0.epoch
    }

    /// Inspect the current or last valid generation for diagnostics only.
    pub fn retained(&self) -> Option<&T> {
        self.0.active.as_deref()
    }
}

/// One host-owned publication barrier for one installation.
pub struct Barrier<T, C> {
    state: Mutex<Arc<Snapshot<T>>>,
    clock: C,
}

impl<T, C: MonotonicClock> Barrier<T, C> {
    /// Start frozen at the host trust store's current revocation epoch.
    pub fn new(clock: C, epoch: u64) -> Self {
        Self {
            state: Mutex::new(Arc::new(Snapshot { active: None, expires: None, epoch })),
            clock,
        }
    }

    fn lock(&self) -> Result<MutexGuard<'_, Arc<Snapshot<T>>>, Blocked> {
        self.state.lock().map_err(|_poison| Blocked::Poisoned)
    }

    /// Capture the baseline before staging an optional or required update.
    /// Discard optional failures. Required failures must call [Self::freeze].
    pub fn baseline(&self) -> Result<Pin<T>, Blocked> {
        Ok(Pin(Arc::clone(&*self.lock()?)))
    }

    /// Pin a live generation before evaluating a request.
    pub fn pin(&self) -> Result<Pin<T>, Blocked> {
        let pin = self.baseline()?;
        self.live(&pin)?;
        Ok(pin)
    }

    fn live(&self, pin: &Pin<T>) -> Result<(), Blocked> {
        let expires = pin.0.expires.ok_or(Blocked::Frozen)?;
        if self.clock.now() >= expires {
            return Err(Blocked::Expired);
        }
        Ok(())
    }

    /// Publish a fully validated immutable candidate. A stale writer cannot
    /// undo a concurrent publication or freeze. The deadline is exclusive.
    pub fn publish(&self, baseline: Pin<T>, candidate: T, expires: Instant) -> Result<(), Blocked> {
        let next = Pin(Arc::new(Snapshot {
            active: Some(Arc::new(candidate)),
            expires: Some(expires),
            epoch: baseline.epoch(),
        }));
        let mut current = self.lock()?;
        if !Arc::ptr_eq(&current, &baseline.0) {
            return Err(Blocked::Changed);
        }
        self.live(&next)?;
        *current = next.0;
        Ok(())
    }

    /// Invalidate pending analysis, including updates staged before a required
    /// source failed. Retain the last valid bytes and never regress the epoch.
    pub fn freeze(&self, epoch: u64) -> Result<(), Blocked> {
        let mut current = self.lock()?;
        *current = Arc::new(Snapshot {
            active: current.active.clone(),
            expires: None,
            epoch: current.epoch.max(epoch),
        });
        Ok(())
    }

    /// Consume the request pin and call the host's synchronous one-use check
    /// under the publication lock. A successful reservation commits dispatch.
    /// The callback must neither re-enter this barrier nor perform I/O.
    pub fn commit(&self, pin: Pin<T>, reserve: impl FnOnce() -> bool) -> Result<(), Blocked> {
        let current = self.lock()?;
        if !Arc::ptr_eq(&current, &pin.0) {
            return Err(Blocked::Changed);
        }
        self.live(&pin)?;
        if reserve() { Ok(()) } else { Err(Blocked::Refused) }
    }
}
