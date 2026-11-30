//! 1,000 concurrent client SSE streams through one gateway (plan §4.2), over
//! the lean agent stream client (the fake agents listen on loopback `http://`).
//!
//! A test binary of its own: it bounds the gap between chunks, and `cargo test`
//! runs the tests of one binary side by side. Next to the other stream tests
//! it would share the CPUs of a CI runner with their runtimes.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic, clippy::indexing_slicing)]

mod common;

use std::time::{Duration, Instant};

use common::{API_KEY, DEPLOYMENT, Options, start_gateway};
use graphrt_gateway::pool::PoolConfig;
use graphrt_gateway::quota::Quotas;
use serde_json::json;

fn runs() -> String {
    format!("/v1/deployments/{DEPLOYMENT}/runs")
}

async fn wait_for(what: &str, mut condition: impl FnMut() -> bool) {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !condition() {
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

/// The soft open-file limit where it can be read without `unsafe` (Linux).
fn open_file_limit() -> Option<u64> {
    let limits = std::fs::read_to_string("/proc/self/limits").ok()?;
    let line = limits.lines().find(|line| line.starts_with("Max open files"))?;
    line.split_whitespace().nth(3)?.parse().ok()
}

/// How far above the 99th percentile of this run's gaps a stall is.
///
/// Measured on a debug build with the runtime's 4 workers on 24, 3, 2 and 1
/// cores: the worst gap grew from about 0.22 s to 1.06 s, the 99th percentile
/// with it, and the worst stayed between 1.03 and 1.39 times the 99th
/// percentile. With 12 busy loops on the same 3 cores the worst reached 3.4 s
/// (2.2 s to 2.4 s fails the old fixed 2 s bound, as macOS CI did) and stayed
/// within 1.15 times the 99th percentile. A busy or paused runner holds every
/// stream back together, so the whole tail moves. One stalled stream is a single gap among about 12,000
/// and leaves the percentile where it was.
const STALL_OVER_P99: u32 = 3;

/// 1,000 concurrent streaming runs through one gateway (the 64 MiB target of
/// plan §4.2 is measured on the release binaries by bench/gateway/gwbench.py):
/// every stream complete and gapless, no stream stalled. A stall is a gap
/// between chunks well above the agent's pace (10 times it) and well above
/// what the other gaps of this run took on this runner ([`STALL_OVER_P99`]).
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn thousand_concurrent_streams() {
    // Each stream holds 4 sockets in this process: test client, gateway (both
    // ends) and fake agent. Fewer streams where the open-file limit is lower.
    let streams = open_file_limit()
        .map_or(1000, |limit| 1000usize.min(usize::try_from(limit.saturating_sub(256) / 4).unwrap_or(1000)));
    if streams < 1000 {
        eprintln!("open-file limit {:?}: running {streams} streams instead of 1,000", open_file_limit());
    }
    let pool = PoolConfig {
        max_active_runs: 250,
        min_replicas: 4,
        queue_timeout: Duration::from_secs(60),
        quotas: Quotas { max_replicas: 4, max_queued: 4096, ..Quotas::default() },
        ..PoolConfig::default()
    };
    let gateway = start_gateway(Options { pool, ..Options::default() }).await;
    let events = 5u64;
    let interval_ms = 200u64;
    let inputs = json!({ "events": events, "delay_ms": interval_ms });
    // One HTTP client per stream: one connection per stream, as browsers do.
    // Built before the streams start and off the runtime: each one costs about
    // 13 ms of CPU in a debug build, and building them inside the streams kept
    // the gateway and the agents of this process from running for seconds.
    let clients = tokio::task::spawn_blocking(move || (0..streams).map(|_| reqwest::Client::new()).collect::<Vec<_>>())
        .await
        .unwrap();
    let started = Instant::now();
    let tasks: Vec<_> = clients
        .into_iter()
        .map(|client| {
            let (url, body) = (gateway.url.clone(), json!({ "stream": true, "inputs": inputs.clone() }));
            tokio::spawn(async move {
                let response = client
                    .post(format!("{url}{}", runs()))
                    .header("x-api-key", API_KEY)
                    .json(&body)
                    .send()
                    .await
                    .unwrap();
                let mut response = response;
                let mut parser = graphrt_gateway::sse::Parser::default();
                // Each gap between chunks, the first one from the response itself: (began, gap).
                let (mut frames, mut gaps, mut last) = (Vec::new(), Vec::new(), Instant::now());
                while let Some(chunk) = response.chunk().await.unwrap() {
                    let now = Instant::now();
                    gaps.push((last, now - last));
                    last = now;
                    frames.extend(parser.feed(&chunk).unwrap());
                }
                (frames, gaps)
            })
        })
        .collect();
    // Every gap of every stream: (gap, stream, began).
    let mut gaps = Vec::new();
    for (stream, task) in tasks.into_iter().enumerate() {
        let (frames, stream_gaps) = task.await.unwrap();
        let ids: Vec<u64> = frames.iter().filter_map(|frame| frame.event_index()).collect();
        assert_eq!(ids, (0..events + 2).collect::<Vec<_>>(), "gapless, in order");
        assert_eq!(frames.last().unwrap().event, "run_succeeded");
        gaps.extend(stream_gaps.into_iter().map(|(began, gap)| (gap, stream, began)));
    }
    let elapsed = started.elapsed();
    gaps.sort_unstable_by_key(|(gap, _, _)| *gap);
    let percentile = |share: usize| gaps[(gaps.len() - 1) * share / 1000].0;
    let (p50, p99) = (percentile(500), percentile(990));
    let (worst_gap, stream, began) = *gaps.last().unwrap();
    let pace = Duration::from_millis(interval_ms * 10);
    let report = format!(
        "{streams} streams in {elapsed:?}, gaps between chunks: median {p50:?}, 99th percentile {p99:?}, \
         worst {worst_gap:?} (stream {stream}, from {:?})",
        began - started
    );
    // A stall: a gap well above the agent's pace, and well above what this runner made of
    // the other gaps. The tail of every stream at once is the runner's, up to a bound that
    // a gateway holding all streams back still fails.
    assert!(worst_gap < pace.max(p99 * STALL_OVER_P99), "a stream stalled: {report}");
    assert!(p99 < pace * 5, "every stream stalled: {report}");
    eprintln!("{report}");
    let agents = &gateway.gateway.agents;
    assert!(agents.idle_stream_connections() <= 4 * graphrt_gateway::stream_conn::MAX_IDLE_PER_AGENT);
    wait_for("finished streams to give their agent connections back", || agents.idle_stream_connections() > 0).await;
}
