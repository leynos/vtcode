//! Bounded, best-effort observation. Runtime owners retain authority over
//! durable storage and supply event identity before fan-out.

mod attempts;
pub use attempts::{AttemptScope, agent_attempt, agent_retry, observe_provider_http, observe_provider_websocket};
mod cost;
pub use cost::{Charge, CostEvidence, Currency};
mod inference;
pub use inference::{Inference, InferenceResult};
mod logs;
mod metrics;
mod outcome;
mod probe;
mod runtime;
mod traces;
mod usage;
pub use attempts::{UsageRecorder, usage_recorder};
pub use usage::{Tokens, UsageFrame};
pub mod transport;
pub use runtime::{LogOptions, MetricOptions, TelemetryRuntime, TraceOptions, observe};
#[cfg(test)]
mod runtime_tests;
use std::collections::VecDeque;
use std::io::Cursor;
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{Result, ensure};
use bytebudget::{ByteBudget, ByteCount};
use diapason_exec_events::{
    ThreadEvent,
    projection::{ProjectionContext, ThreadEventProjection},
};
use parking_lot::Mutex;

const RECORD_BYTES: usize = 16 * 1024;
const BATCH_RECORDS: usize = 256;
const BATCH_BYTES: u64 = 1024 * 1024;

struct Entry {
    data: Box<[u8]>,
    charge: ByteCount,
}

struct Pending {
    entries: VecDeque<Entry>,
    bytes: ByteBudget,
}

/// One queue per signal. A worker owns its drained batch separately.
pub struct EventQueue {
    pending: Mutex<Pending>,
    max_records: usize,
    max_record_bytes: usize,
    drops: AtomicU64,
}

impl EventQueue {
    /// Construct with validated limits. Zero never denotes an unlimited queue.
    pub fn new(records: usize, bytes: u64, record_bytes: usize) -> Result<Self> {
        ensure!((1..=2048).contains(&records), "invalid telemetry record count");
        ensure!((1..=RECORD_BYTES).contains(&record_bytes), "invalid telemetry record size");
        ensure!((u64::try_from(record_bytes)?..=8 * BATCH_BYTES).contains(&bytes), "invalid telemetry byte limit");
        Ok(Self {
            pending: Mutex::new(Pending {
                entries: VecDeque::with_capacity(records),
                bytes: ByteBudget::new(ByteCount::new(bytes)),
            }),
            max_records: records,
            max_record_bytes: record_bytes,
            drops: AtomicU64::new(0),
        })
    }

    /// Admit only a freshly projected event. Drop the newest record on
    /// contention, encoding failure or exhaustion. Never block a tool or turn.
    pub fn observe(&self, event: &ThreadEvent, context: ProjectionContext) {
        let record = ThreadEventProjection::new(event, context);
        let mut storage = [0_u8; RECORD_BYTES];
        let mut out = Cursor::new(storage.as_mut_slice().split_at_mut(self.max_record_bytes).0);
        let failed = serde_json::to_writer(&mut out, &record).is_err();
        let charge = ByteCount::new(out.position());
        if failed || !self.enqueue(&storage, charge) {
            let _previous = self.drops.fetch_add(1, Ordering::Relaxed);
        }
    }

    fn enqueue(&self, data: &[u8], charge: ByteCount) -> bool {
        let Some(bytes) = usize::try_from(charge.get()).ok().and_then(|size| data.get(..size)) else {
            return false;
        };
        let Some(mut queue) = self.pending.try_lock() else {
            return false;
        };
        if queue.entries.len() == self.max_records || queue.bytes.try_reserve(charge).is_err() {
            return false;
        }
        queue.entries.push_back(Entry { data: bytes.into(), charge });
        true
    }

    /// Drain up to 256 records or 1 MiB, preserving order across batches.
    /// The caller must finish a batch before requesting the next.
    pub fn batch(&self) -> Result<Vec<Box<[u8]>>> {
        let mut queue = self.pending.lock();
        let mut batch = Vec::new();
        let mut bytes = ByteBudget::new(ByteCount::new(BATCH_BYTES));
        while batch.len() < BATCH_RECORDS {
            let Some(front) = queue.entries.front() else { break };
            if bytes.try_reserve(front.charge).is_err() {
                break;
            }
            let charge = front.charge;
            queue.bytes.release(charge)?;
            if let Some(entry) = queue.entries.pop_front() {
                batch.push(entry.data);
            }
        }
        Ok(batch)
    }

    /// Local counter independent of export success and subscriber configuration.
    pub fn dropped(&self) -> u64 {
        self.drops.load(Ordering::Relaxed)
    }
}

#[cfg(test)]
mod tests;
