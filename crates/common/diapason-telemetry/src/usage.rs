//! Fixed-size accounting for one inference, independent of the number of
//! chunks and retries. Only terminal contributions reach the meter.
use crate::inference::Identity;
use opentelemetry::{
    KeyValue,
    metrics::{Counter, Histogram, Meter},
};

/// Provider-reported counts. An omitted field remains distinct from zero.
/// Input includes cache reads/writes and output includes reasoning unless
/// the adapter explicitly supplies a disjoint snapshot.
#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct Tokens {
    /// Total input.
    pub input: Option<u64>,
    /// Total generated output.
    pub output: Option<u64>,
    /// Input retrieved from cache.
    pub cache_read: Option<u64>,
    /// Input written to cache.
    pub cache_write: Option<u64>,
    /// Reasoning subset of generated output.
    pub reasoning: Option<u64>,
}

/// Adapters must declare whether a frame replaces or adds to previous totals.
#[derive(Clone, Copy, Debug)]
pub enum UsageFrame {
    /// Cumulative counts for this request, possibly sparse.
    Snapshot(Tokens),
    /// Cumulative counts with input excluding cache reads and writes.
    UncachedInput(Tokens),
    /// A disjoint contribution since the last frame.
    Increment(Tokens),
    /// Absolute final counts, including any previously reported increments.
    Final(Tokens),
    /// Malformed numeric data. Do not fall back to zero or estimates.
    Invalid,
}

impl Tokens {
    fn merge(self, incoming: Self, add: bool) -> Option<Self> {
        let field = |old: Option<u64>, new: Option<u64>| match (old, new) {
            (Some(previous), Some(next)) if add => previous.checked_add(next).map(Some),
            (Some(previous), Some(next)) if next < previous => None,
            _ => Some(new.or(old)),
        };
        Some(Self {
            input: field(self.input, incoming.input)?,
            output: field(self.output, incoming.output)?,
            cache_read: field(self.cache_read, incoming.cache_read)?,
            cache_write: field(self.cache_write, incoming.cache_write)?,
            reasoning: field(self.reasoning, incoming.reasoning)?,
        })
    }

    fn inclusive(mut self, uncached: bool) -> Option<Self> {
        let cache = self
            .cache_read
            .unwrap_or_default()
            .checked_add(self.cache_write.unwrap_or_default())?;
        if let Some(input) = self.input {
            if uncached {
                self.input = Some(input.checked_add(cache)?);
            } else if cache > input {
                return None;
            }
        }
        if self.output.is_some_and(|output| self.reasoning.unwrap_or_default() > output) {
            return None;
        }
        self.representable()
    }

    fn representable(self) -> Option<Self> {
        // OTLP Sum encodes a signed 64-bit integer.
        if [
            self.input,
            self.output,
            self.cache_read,
            self.cache_write,
            self.reasoning,
        ]
        .into_iter()
        .flatten()
        .any(|count| i64::try_from(count).is_err())
        {
            return None;
        }
        Some(self)
    }
}

#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum Mode {
    #[default]
    Empty,
    Cumulative,
    DisjointCache,
    Incremental,
    Final,
    Invalid,
}

#[derive(Default)]
struct AttemptUsage {
    counts: Tokens,
    mode: Mode,
}

impl AttemptUsage {
    fn observe(&mut self, frame: UsageFrame) {
        let (mode, counts) = match frame {
            UsageFrame::Snapshot(counts) => (Mode::Cumulative, counts),
            UsageFrame::UncachedInput(counts) => (Mode::DisjointCache, counts),
            UsageFrame::Increment(counts) => (Mode::Incremental, counts),
            UsageFrame::Final(counts) => (Mode::Final, counts),
            UsageFrame::Invalid => {
                self.mode = Mode::Invalid;
                return;
            }
        };
        if self.mode == Mode::Invalid {
            return;
        }
        if self.mode == Mode::Final {
            if mode != Mode::Final || self.counts.merge(counts, false) != Some(self.counts) {
                self.mode = Mode::Invalid;
            }
            return;
        }
        if self.mode != Mode::Empty && self.mode != mode && mode != Mode::Final {
            self.mode = Mode::Invalid;
            return;
        }
        let previous = if self.mode == Mode::DisjointCache && mode == Mode::Final {
            self.counts.inclusive(true)
        } else {
            Some(self.counts)
        };
        let next = previous.and_then(|p| p.merge(counts, mode == Mode::Incremental));
        if let Some(next) = next
            && next.inclusive(mode == Mode::DisjointCache).is_some()
        {
            self.counts = next;
            self.mode = mode;
        } else {
            self.mode = Mode::Invalid;
        }
    }
}

/// A request which supplies no usage still contributes to incompleteness.
#[derive(Default)]
pub(crate) struct Ledger {
    current: Option<AttemptUsage>,
    total: Summary,
}

#[derive(Default, Debug)]
pub(crate) struct Summary {
    counts: Tokens,
    missing: bool,
    invalid: bool,
}

impl Ledger {
    pub(crate) fn start(&mut self) {
        self.commit();
        self.current = Some(AttemptUsage::default());
    }

    pub(crate) fn observe(&mut self, frame: UsageFrame) {
        self.current.get_or_insert_with(AttemptUsage::default).observe(frame);
    }

    fn commit(&mut self) {
        let Some(attempt) = self.current.take() else {
            return;
        };
        let Some(counts) = attempt
            .counts
            .inclusive(attempt.mode == Mode::DisjointCache)
            .filter(|_| attempt.mode != Mode::Invalid)
        else {
            self.total.invalid = true;
            return;
        };
        self.total.missing |= counts.input.is_none() || counts.output.is_none();
        if let Some(total) = self.total.counts.merge(counts, true).and_then(Tokens::representable) {
            self.total.counts = total;
        } else {
            self.total.invalid = true;
        }
    }

    pub(crate) fn finish(mut self) -> Summary {
        self.commit();
        self.total
    }
}

impl Summary {
    pub(crate) fn status(&self) -> &'static str {
        if self.invalid {
            "invalid"
        } else if self.counts == Tokens::default() {
            "unknown"
        } else if self.missing {
            "partial"
        } else {
            "complete"
        }
    }
}

pub(crate) struct TokenMetrics {
    input: Counter<u64>,
    output: Counter<u64>,
    read: Counter<u64>,
    write: Counter<u64>,
    reasoning: Counter<u64>,
    inputs: Histogram<u64>,
    outputs: Histogram<u64>,
    unknown: Counter<u64>,
    cost: Counter<f64>,
}

impl TokenMetrics {
    pub(crate) fn new(meter: &Meter) -> Self {
        let counter = |suffix: &str, description: &'static str| {
            meter
                .u64_counter(format!("gen_ai.client.inference.usage.{suffix}"))
                .with_description(description)
                .with_unit("{token}")
                .build()
        };
        let histogram = |direction: &str| {
            meter
                .u64_histogram(format!("gen_ai.client.inference.operation.{direction}_tokens"))
                .with_description("Complete token counts per logical inference")
                .with_unit("{token}")
                .with_boundaries((0..=13).map(|i| 4.0_f64.powi(i)).collect())
                .build()
        };
        Self {
            input: counter("input_tokens", "Known input including cache"),
            output: counter("output_tokens", "Known output including reasoning"),
            read: counter("cache_read.input_tokens", "Input read from cache"),
            write: counter("cache_write.input_tokens", "Input written to cache"),
            reasoning: counter("reasoning.output_tokens", "Reasoning subset of output"),
            inputs: histogram("input"),
            outputs: histogram("output"),
            cost: meter
                .f64_counter("diapason.usage.cost")
                .with_description("Known inference cost by selected basis")
                .with_unit("USD")
                .build(),
            unknown: meter
                .u64_counter("diapason.usage.unknown")
                .with_unit("{operation}")
                .with_description("Inferences with missing usage or pricing by reason")
                .build(),
        }
    }

    pub(crate) fn record_cost(&self, identity: Identity, selected: Option<crate::cost::Selected>) {
        let [operation, provider, model] = identity.attributes();
        let reason = match selected {
            Some(crate::cost::Selected { charge, basis }) if charge.currency == crate::Currency::USD => {
                self.cost.add(
                    charge.nanos as f64 / 1_000_000_000.0,
                    &[
                        operation.clone(),
                        provider.clone(),
                        model.clone(),
                        KeyValue::new("basis", basis),
                    ],
                );
                if charge.complete {
                    return;
                }
                "partial_cost"
            }
            Some(_) => "non_usd",
            None => "unpriced",
        };
        self.unknown
            .add(1, &[operation, provider, model, KeyValue::new("reason", reason)]);
    }

    pub(crate) fn record(&self, identity: Identity, summary: &Summary) {
        let [operation, provider, model] = identity.attributes();
        let labels = [
            operation,
            provider,
            model,
            KeyValue::new("gen_ai.token.modality", "unknown"),
        ];
        let counts = summary.counts;
        for (counter, count) in [
            (&self.input, counts.input),
            (&self.output, counts.output),
            (&self.read, counts.cache_read),
            (&self.write, counts.cache_write),
            (&self.reasoning, counts.reasoning),
        ] {
            if let Some(value) = count
                && value > 0
            {
                counter.add(value, &labels);
            }
        }
        match (summary.status(), counts.input, counts.output) {
            ("complete", Some(input), Some(output)) => {
                self.inputs.record(input, &labels);
                self.outputs.record(output, &labels);
            }
            (reason, _, _) => self.unknown.add(1, &[KeyValue::new("reason", reason)]),
        }
    }
}

#[cfg(test)]
mod tests;
