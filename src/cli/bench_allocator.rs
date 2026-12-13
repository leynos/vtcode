//! `diapason bench-allocator` — measure allocator RSS behaviour under a bursty,
//! sparse Tokio workload.
//!
//! RSS is sampled while the workload is in flight. Retention is a process
//! observation and cannot by itself establish the cause of a memory change.

use std::sync::Arc;
use std::time::Duration;

use crate::allocator::allocator_name;
use anyhow::{Context, Result, ensure};
use diapason_commons::memory::sample_rss_mb;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

use diapason_core::cli::args::BenchAllocatorArgs;

/// A single short-lived leaf task: a tiny clone plus an I/O wait. The bulk
/// allocations (payload + token vector) live in the parent event, mirroring the
/// article's workload where each event owns a 4KB payload and up to 1000 tokens.
async fn leaf_task(data: Vec<u8>, token: String) {
    // Simulate outbound I/O latency.
    tokio::time::sleep(Duration::from_millis(1)).await;
    let _ = data.len() + token.len();
}

fn make_payload(n: usize) -> Vec<u8> {
    // Use a large-ish buffer to defeat small-allocation caching and exercise
    // real heap regions.
    std::iter::repeat_n(0x5Au8, n).collect()
}

/// Run one burst: spawn `events` events behind a `Semaphore` cap. Each event
/// allocates a payload + a vector of `tokens_per_task` tokens, then fans out
/// one short-lived leaf task per token across the work-stealing runtime.
async fn run_burst(events: usize, tokens_per_task: usize, payload_bytes: usize) -> Result<()> {
    let semaphore = Arc::new(Semaphore::new(events));
    let mut events_set: JoinSet<Result<()>> = JoinSet::new();

    for _ in 0..events {
        let permit = semaphore.clone().acquire_owned().await?;
        events_set.spawn(async move {
            let _permit = permit;
            let payload = make_payload(payload_bytes);
            let tokens: Vec<String> = (0..tokens_per_task).map(|i| format!("token-{i}-{:064}", i)).collect();
            let mut tasks: JoinSet<()> = JoinSet::new();
            for token in &tokens {
                let token = token.clone();
                let data = payload.clone();
                tasks.spawn(async move {
                    leaf_task(data, token).await;
                });
            }
            join_leaves(tasks).await
        });
    }

    while let Some(res) = events_set.join_next().await {
        res.context("allocator burst event failed")??;
    }
    Ok(())
}

async fn join_leaves(mut tasks: JoinSet<()>) -> Result<()> {
    while let Some(result) = tasks.join_next().await {
        result.context("allocator leaf task failed")?;
    }
    Ok(())
}

struct BurstSamples {
    peak: f64,
    immediate: f64,
}

fn rss() -> Result<f64> {
    let value = sample_rss_mb();
    ensure!(value > 0.0, "RSS measurement unavailable");
    Ok(value)
}

async fn measure_burst(work: impl Future<Output = Result<()>>) -> Result<BurstSamples> {
    let mut peak = rss()?;
    let mut ticks = tokio::time::interval(Duration::from_millis(25));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    tokio::pin!(work);
    loop {
        tokio::select! {
            biased;
            result = &mut work => {
                result?;
                let immediate = rss()?;
                return Ok(BurstSamples { peak: peak.max(immediate), immediate });
            }
            _ = ticks.tick() => peak = peak.max(rss()?),
        }
    }
}

pub async fn handle_bench_allocator_command(args: BenchAllocatorArgs) -> Result<()> {
    let BenchAllocatorArgs {
        bursts,
        concurrency,
        tokens_per_task,
        idle_seconds,
        payload_bytes,
    } = args;

    eprintln!(
        "bench-allocator: bursts={bursts} concurrency={concurrency} tokens/task={tokens_per_task} \
         payload={payload_bytes}B idle={idle_seconds}s",
    );
    eprintln!("allocator: {}", allocator_name());

    // Warm up so the runtime and any one-time allocations settle.
    tokio::time::sleep(Duration::from_millis(500)).await;
    let baseline = rss()?;
    eprintln!("baseline RSS: {baseline:.1} MB\n");

    println!("burst | peak_rss_mb | post_burst_mb | post_idle_mb | retained_after_idle_mb");
    println!("------+-------------+---------------+--------------+------------------------");

    for b in 1..=bursts {
        let BurstSamples { peak, immediate: post_burst } =
            measure_burst(run_burst(concurrency, tokens_per_task, payload_bytes)).await?;

        // The sampler has been dropped. Only the requested idle timer remains.
        tokio::time::sleep(Duration::from_secs(idle_seconds)).await;
        let post_idle = rss()?;
        let retained = post_idle - baseline;

        println!("{b:>5} | {peak:>11.1} | {post_burst:>13.1} | {post_idle:>12.1} | {retained:>22.1}",);
    }

    let final_rss = rss()?;
    println!("\nfinal RSS: {final_rss:.1} MB (baseline {baseline:.1} MB)");
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[rstest::rstest]
    #[tokio::test]
    async fn cancelled_leaf_invalidates_burst() {
        let mut tasks = JoinSet::new();
        let leaf = tasks.spawn(std::future::pending::<()>());
        leaf.abort();
        let error = join_leaves(tasks).await.expect_err("aborted work must fail");
        assert!(error.to_string().contains("leaf task failed"));
    }
}
