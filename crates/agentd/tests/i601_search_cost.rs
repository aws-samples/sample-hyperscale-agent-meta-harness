//! Issue 601: how long `code_search` takes through the real tool server of agentd, how much of that the server adds around ripgrep, and the
//! limits the numbers are judged by. The limits are the issue's and are fixed here: call time p95 at most 1,500 ms on 10,000 files, server
//! overhead p95 at most 20 ms, and at most 1,500 tokens for the first tool set.
//!
//! The judge is pure: nearest-rank percentiles, the overhead of each call (call time minus ripgrep's own time) and one verdict per limit. An
//! empty sample, or a sample whose two halves do not pair up, is a miss, never a pass.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::tools_support;
#[allow(unused_imports)]
use crate::tree;

use agentd::direct::tools::backend::{SpecFn, ToolContext};
use agentd::direct::tools::backends::rg::CodeSearch;
use agentd::direct::tools::server::{self, ServerHandle, Shared};
use agentd::direct::tools::stats::Counters;
use agentd::engine::LaunchSpec;
use agentd::logging::MemoryLog;
use serde_json::json;
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;
use tools_support::{request, rpc, text_of};

/// The issue's limit on the p95 of the call time, in milliseconds.
pub const CALL_P95_LIMIT_MS: f64 = 1_500.0;
/// The issue's limit on the p95 of the server overhead, in milliseconds.
pub const OVERHEAD_P95_LIMIT_MS: f64 = 20.0;
/// The issue's limit on the tokens the first tool set adds to a model request.
pub const TOOL_TOKENS_LIMIT: u64 = 1_500;

/// The nearest-rank percentile `pct` (1 to 100) of `sample`: the value at rank ceil(pct/100 * n) of the sorted sample; `None` when it is empty.
pub fn nearest_rank(sample: &[f64], pct: u32) -> Option<f64> {
    if sample.is_empty() || pct == 0 || pct > 100 {
        return None;
    }
    let mut sorted = sample.to_vec();
    sorted.sort_by(f64::total_cmp);
    // ceil(pct * n / 100) in integers, so 95% of 20 is rank 19 exactly.
    let rank = (pct as usize * sorted.len()).div_ceil(100).max(1);
    Some(sorted[rank - 1])
}

/// Call time minus ripgrep's own time, call by call; `None` when the two lists are empty or of different lengths.
pub fn overheads(calls_ms: &[f64], rg_ms: &[f64]) -> Option<Vec<f64>> {
    if calls_ms.is_empty() || calls_ms.len() != rg_ms.len() {
        return None;
    }
    Some(calls_ms.iter().zip(rg_ms).map(|(c, r)| c - r).collect())
}

/// ripgrep's own time in milliseconds: `elapsed_total` of the `summary` message of its `--json` output; `None` when there is no summary.
pub fn rg_elapsed_ms(json_lines: &str) -> Option<f64> {
    json_lines
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .filter(|v| v["type"] == "summary")
        .find_map(|v| {
            let total = &v["data"]["elapsed_total"];
            let secs = total["secs"].as_u64()?;
            let nanos = total["nanos"].as_u64()?;
            Some(secs as f64 * 1_000.0 + nanos as f64 / 1_000_000.0)
        })
}

/// One judged limit.
#[derive(Debug, Clone, PartialEq)]
pub struct Verdict {
    pub name: &'static str,
    /// The measured number; `None` when nothing was measured.
    pub value: Option<f64>,
    pub limit: f64,
    pub unit: &'static str,
    pub pass: bool,
}

impl Verdict {
    /// `I601-VERDICT <name> pass|miss value=<n> limit=<n> <unit>`.
    pub fn line(&self) -> String {
        let value = match self.value {
            None => "none".to_string(),
            Some(v) if self.unit == "tokens" => format!("{v:.0}"),
            Some(v) => format!("{v:.1}"),
        };
        format!(
            "I601-VERDICT {} {} value={value} limit={:.0} {}",
            self.name,
            if self.pass { "pass" } else { "miss" },
            self.limit,
            self.unit
        )
    }
}

/// The p95 of `sample` against `limit` (inclusive); an empty sample is a miss.
pub fn p95_verdict(name: &'static str, sample: &[f64], limit: f64) -> Verdict {
    let value = nearest_rank(sample, 95);
    Verdict {
        name,
        value,
        limit,
        unit: "ms",
        pass: value.is_some_and(|v| v <= limit),
    }
}

/// The tokens the tool set adds against [`TOOL_TOKENS_LIMIT`] (inclusive); no count is a miss.
pub fn token_verdict(added: Option<u64>) -> Verdict {
    Verdict {
        name: "tool_tokens",
        value: added.map(|a| a as f64),
        limit: TOOL_TOKENS_LIMIT as f64,
        unit: "tokens",
        pass: added.is_some_and(|a| a <= TOOL_TOKENS_LIMIT),
    }
}

// ---- the rig of the measurement -------------------------------------------------------------------------------------------------

/// The five patterns of the 10,000-file timing test of `direct_tools_rg.rs`, so the two numbers can be compared.
const PATTERNS: [&str; 5] = [
    tree::RARE,
    tree::COMMON,
    tree::REGEX,
    "no_such_token_qq",
    "needle_word",
];
/// Calls per pass.
const CALLS: usize = 200;
const FILES: usize = 10_000;

/// Where the measurement's ripgrep is: `hamh_rg_bin` (the value of `HAMH_RG_BIN`) when it is set, which must name a file; else the first `rg`
/// on `path` (the value of `PATH`). The error says which.
pub fn locate_rg(
    hamh_rg_bin: Option<std::ffi::OsString>,
    path: Option<std::ffi::OsString>,
) -> Result<PathBuf, String> {
    if let Some(named) = hamh_rg_bin.map(PathBuf::from) {
        return if named.is_file() {
            Ok(named)
        } else {
            Err(format!(
                "I601: HAMH_RG_BIN names {}, which is not a file; nothing was measured",
                named.display()
            ))
        };
    }
    path.and_then(|p| {
        std::env::split_paths(&p)
            .map(|d| d.join("rg"))
            .find(|c| c.is_file())
    })
    .ok_or_else(|| {
        "I601: no ripgrep (set HAMH_RG_BIN or put rg on the search path); nothing was measured"
            .to_string()
    })
}

/// The real ripgrep ([`locate_rg`]) and the first line of its `--version`. A measurement without one fails and says so.
fn measured_rg() -> (PathBuf, String) {
    let rg = locate_rg(std::env::var_os("HAMH_RG_BIN"), std::env::var_os("PATH"))
        .unwrap_or_else(|e| panic!("{e}"));
    let rg = std::fs::canonicalize(&rg).unwrap();
    let out = std::process::Command::new(&rg)
        .arg("--version")
        .output()
        .unwrap();
    let version = String::from_utf8_lossy(&out.stdout)
        .lines()
        .next()
        .unwrap_or("")
        .to_string();
    assert!(
        version.starts_with("ripgrep "),
        "I601: {} is not ripgrep: {version:?}",
        rg.display()
    );
    (rg, version)
}

/// A context like the worker's (the work tree, an empty environment, a plain search path), without its change of user or sandbox.
fn measured_context(work: &Path, scratch: &Path) -> ToolContext {
    let (cwd, stderr_dir) = (work.to_path_buf(), scratch.to_path_buf());
    let spec: SpecFn = Arc::new(move |argv, stderr| LaunchSpec {
        argv,
        env: BTreeMap::new(),
        cwd: cwd.clone(),
        path: ["/usr/local/bin", "/usr/bin", "/bin"]
            .iter()
            .map(PathBuf::from)
            .collect(),
        stderr_log: stderr_dir.join(stderr),
        run_as: None,
        sandbox: None,
    });
    ToolContext::new(work.to_path_buf(), None, spec, Counters::new())
}

/// The real server with the real `CodeSearch` over `program`.
fn measured_server(work: &Path, scratch: &Path, program: &Path) -> ServerHandle {
    let ctx = measured_context(work, scratch);
    let backend = CodeSearch::with_program(program.display().to_string());
    let shared = Shared::new(vec![Box::new(backend)], ctx, MemoryLog::new(), 7_500);
    server::start(common::reachable_tokio_listener(), shared)
}

/// One `tools/call` of `code_search` over HTTP, timed on the client side; an answer that is an error fails the measurement.
async fn timed_call(addr: std::net::SocketAddr, n: usize, pattern: &str) -> f64 {
    let message = request(
        json!(n),
        "tools/call",
        json!({"name": "code_search", "arguments": {"pattern": pattern}}),
    );
    let t = Instant::now();
    let reply = rpc(addr, &message).await;
    let took = t.elapsed().as_secs_f64() * 1_000.0;
    let answer = reply.json();
    let text = text_of(&answer);
    assert!(
        answer["result"]["isError"] != true && !text.starts_with("error:"),
        "I601: call {n} ({pattern}) failed: {text}"
    );
    took
}

/// A program that runs the real ripgrep with the server's own arguments, keeps its standard output in `out` and then passes that output
/// and ripgrep's exit status on unchanged (1 is no match, 2 an error). Its own start and the copy count as server overhead.
fn timing_wrapper(dir: &Path, rg: &Path, out: &Path) -> PathBuf {
    for p in [rg, out] {
        assert!(!p.display().to_string().contains('\''), "{}", p.display());
    }
    let path = dir.join("rg-timed");
    let text = format!(
        "#!/bin/sh\n'{}' \"$@\" > '{}'\nstatus=$?\ncat '{}'\nexit $status\n",
        rg.display(),
        out.display(),
        out.display()
    );
    std::fs::write(&path, text).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    path
}

/// A percentile for a printed line (the verdicts use [`p95_verdict`], which treats no value as a miss).
fn pct(sample: &[f64], at: u32) -> f64 {
    nearest_rank(sample, at).unwrap_or(f64::NAN)
}

// ---- the judge ------------------------------------------------------------------------------------------------------------------

#[test]
fn i601_the_limits_are_the_issues() {
    assert_eq!(CALL_P95_LIMIT_MS, 1_500.0);
    assert_eq!(OVERHEAD_P95_LIMIT_MS, 20.0);
    assert_eq!(TOOL_TOKENS_LIMIT, 1_500);
}

#[test]
fn i601_a_ripgrep_that_is_named_but_missing_is_an_error_that_names_it() {
    let dir = std::fs::canonicalize(common::scratch("i601-locate")).unwrap();
    let missing = dir.join("no-such-rg");
    let err = locate_rg(Some(missing.clone().into_os_string()), None).unwrap_err();
    assert!(
        err.contains("HAMH_RG_BIN") && err.contains(&missing.display().to_string()),
        "{err}"
    );
    // Named and there: that file, whatever the search path holds.
    let named = dir.join("rg");
    std::fs::write(&named, "").unwrap();
    assert_eq!(
        locate_rg(Some(named.clone().into_os_string()), None),
        Ok(named.clone())
    );
}

#[test]
fn i601_without_a_named_ripgrep_the_search_path_is_used_and_none_is_an_error() {
    let dir = std::fs::canonicalize(common::scratch("i601-locate-path")).unwrap();
    let (empty, full) = (dir.join("empty"), dir.join("full"));
    std::fs::create_dir_all(&empty).unwrap();
    std::fs::create_dir_all(&full).unwrap();
    std::fs::write(full.join("rg"), "").unwrap();
    let path = std::env::join_paths([&empty, &full]).unwrap();
    assert_eq!(locate_rg(None, Some(path)), Ok(full.join("rg")));
    let only_empty = std::env::join_paths([&empty]).unwrap();
    let err = locate_rg(None, Some(only_empty)).unwrap_err();
    assert!(err.contains("no ripgrep"), "{err}");
    assert!(locate_rg(None, None).unwrap_err().contains("no ripgrep"));
}

#[test]
fn i601_nearest_rank_p50_and_p95_of_a_known_sample() {
    let hundreds: Vec<f64> = (1..=200).rev().map(f64::from).collect();
    assert_eq!(nearest_rank(&hundreds, 50), Some(100.0));
    assert_eq!(nearest_rank(&hundreds, 95), Some(190.0));
    let twenty: Vec<f64> = (1..=20).map(f64::from).collect();
    assert_eq!(nearest_rank(&twenty, 50), Some(10.0));
    assert_eq!(nearest_rank(&twenty, 95), Some(19.0));
    // 25 samples: rank ceil(23.75) = 24.
    let twenty_five: Vec<f64> = (1..=25).map(f64::from).collect();
    assert_eq!(nearest_rank(&twenty_five, 95), Some(24.0));
    assert_eq!(nearest_rank(&[7.5], 50), Some(7.5));
    assert_eq!(nearest_rank(&[7.5], 95), Some(7.5));
    assert_eq!(nearest_rank(&[3.0, 1.0, 2.0], 100), Some(3.0));
}

#[test]
fn i601_an_empty_sample_has_no_percentile_and_its_verdict_is_a_miss() {
    assert_eq!(nearest_rank(&[], 50), None);
    assert_eq!(nearest_rank(&[], 95), None);
    let v = p95_verdict("call_p95", &[], CALL_P95_LIMIT_MS);
    assert!(!v.pass, "{v:?}");
    assert_eq!(v.value, None);
    assert!(v.line().contains(" miss "), "{}", v.line());
    let t = token_verdict(None);
    assert!(!t.pass, "{t:?}");
    assert!(t.line().contains(" miss "), "{}", t.line());
}

#[test]
fn i601_overhead_is_call_time_minus_ripgrep_time_call_by_call() {
    assert_eq!(
        overheads(&[10.0, 20.0, 3.5], &[7.0, 15.0, 3.0]),
        Some(vec![3.0, 5.0, 0.5])
    );
    assert_eq!(overheads(&[10.0, 20.0], &[7.0]), None, "unpaired");
    assert_eq!(overheads(&[], &[]), None, "empty");
}

#[test]
fn i601_a_verdict_passes_at_the_limit_and_misses_above_it() {
    let at: Vec<f64> = vec![1_500.0; 20];
    assert!(p95_verdict("call_p95", &at, CALL_P95_LIMIT_MS).pass);
    let mut over = at.clone();
    over.push(1_500.1);
    over.push(1_500.1);
    let v = p95_verdict("call_p95", &over, CALL_P95_LIMIT_MS);
    assert!(!v.pass, "{v:?}");
    assert_eq!(v.value, Some(1_500.1));
    let small: Vec<f64> = (1..=200).map(|i| f64::from(i) / 10.0).collect();
    let o = p95_verdict("overhead_p95", &small, OVERHEAD_P95_LIMIT_MS);
    assert!(o.pass, "{o:?}");
    assert_eq!(o.value, Some(19.0));
    let big: Vec<f64> = vec![20.5; 10];
    assert!(!p95_verdict("overhead_p95", &big, OVERHEAD_P95_LIMIT_MS).pass);
    assert!(token_verdict(Some(1_500)).pass);
    assert!(!token_verdict(Some(1_501)).pass);
    assert_eq!(token_verdict(Some(612)).value, Some(612.0));
}

#[test]
fn i601_a_verdict_line_names_the_word_the_number_and_the_limit() {
    let v = p95_verdict("call_p95", &[812.0], CALL_P95_LIMIT_MS);
    assert_eq!(
        v.line(),
        "I601-VERDICT call_p95 pass value=812.0 limit=1500 ms"
    );
    let m = p95_verdict("overhead_p95", &[25.24], OVERHEAD_P95_LIMIT_MS);
    assert_eq!(
        m.line(),
        "I601-VERDICT overhead_p95 miss value=25.2 limit=20 ms"
    );
    let e = p95_verdict("overhead_p95", &[], OVERHEAD_P95_LIMIT_MS);
    assert_eq!(
        e.line(),
        "I601-VERDICT overhead_p95 miss value=none limit=20 ms"
    );
    assert_eq!(
        token_verdict(Some(1_501)).line(),
        "I601-VERDICT tool_tokens miss value=1501 limit=1500 tokens"
    );
}

#[test]
fn i601_ripgrep_s_own_time_is_read_from_its_summary_message() {
    let out = concat!(
        r#"{"type":"begin","data":{"path":{"text":"a.rs"}}}"#,
        "\n",
        r#"{"type":"end","data":{"path":{"text":"a.rs"},"binary_offset":null,"stats":{"elapsed":{"secs":0,"nanos":1000,"human":"0.000001s"}}}}"#,
        "\n",
        r#"{"data":{"elapsed_total":{"human":"1.250000s","nanos":250000000,"secs":1},"stats":{"matches":0}},"type":"summary"}"#,
        "\n"
    );
    assert_eq!(rg_elapsed_ms(out), Some(1_250.0));
    let no_summary = concat!(r#"{"type":"begin","data":{"path":{"text":"a.rs"}}}"#, "\n");
    assert_eq!(rg_elapsed_ms(no_summary), None);
    assert_eq!(rg_elapsed_ms(""), None);
    assert_eq!(rg_elapsed_ms("not json\n"), None);
}

// ---- the measurement ------------------------------------------------------------------------------------------------------------

/// Pass 1 (the server runs ripgrep itself) gives the call time; pass 2 (the server runs [`timing_wrapper`]) gives ripgrep's own time of
/// each call and with it the overhead, an upper bound because the wrapper's own cost is counted as overhead.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
#[ignore = "a measurement: run with --run-ignored only --no-capture"]
async fn i601_measure_code_search_through_the_server() {
    let (rg, version) = measured_rg();
    let cpus = std::thread::available_parallelism().map_or(0, |n| n.get());
    let base = std::fs::canonicalize(common::scratch("i601")).unwrap();
    let work = base.join("work");
    std::fs::create_dir_all(&work).unwrap();
    tree::generate(&work, FILES, false);

    let plain = measured_server(&work, &base, &rg);
    let addr = plain.addr();
    for (i, pattern) in PATTERNS.iter().enumerate() {
        timed_call(addr, i, pattern).await;
    }
    let listed = rpc(addr, &request(json!(0), "tools/list", json!({}))).await;
    assert_eq!(listed.status, 200, "{}", listed.body);
    let tools_list = base.join("tools-list.json");
    std::fs::write(&tools_list, &listed.body).unwrap();
    let mut calls: Vec<f64> = Vec::new();
    let mut by_pattern: BTreeMap<&str, Vec<f64>> = BTreeMap::new();
    for n in 0..CALLS {
        let pattern = PATTERNS[n % PATTERNS.len()];
        let took = timed_call(addr, n, pattern).await;
        calls.push(took);
        by_pattern.entry(pattern).or_default().push(took);
    }
    plain.stop().await;

    let out = base.join("rg-out.json");
    let wrapper = timing_wrapper(&base, &rg, &out);
    let timed = measured_server(&work, &base, &wrapper);
    let addr = timed.addr();
    for (i, pattern) in PATTERNS.iter().enumerate() {
        timed_call(addr, i, pattern).await;
    }
    let (mut wrapped, mut rg_ms) = (Vec::new(), Vec::new());
    for n in 0..CALLS {
        let pattern = PATTERNS[n % PATTERNS.len()];
        let _ = std::fs::remove_file(&out);
        wrapped.push(timed_call(addr, n, pattern).await);
        let kept = std::fs::read_to_string(&out).unwrap_or_default();
        let own = rg_elapsed_ms(&kept)
            .unwrap_or_else(|| panic!("I601: call {n} ({pattern}): no summary from ripgrep"));
        rg_ms.push(own);
    }
    timed.stop().await;
    let over = overheads(&wrapped, &rg_ms).unwrap();

    for (pattern, sample) in &by_pattern {
        eprintln!(
            "I601-PATTERN pattern={pattern} calls={} call_p50_ms={:.1} call_p95_ms={:.1}",
            sample.len(),
            pct(sample, 50),
            pct(sample, 95)
        );
    }
    eprintln!(
        "I601-RG calls={} rg_p50_ms={:.1} rg_p95_ms={:.1} wrapped_call_p50_ms={:.1} wrapped_call_p95_ms={:.1}",
        rg_ms.len(),
        pct(&rg_ms, 50),
        pct(&rg_ms, 95),
        pct(&wrapped, 50),
        pct(&wrapped, 95)
    );
    eprintln!(
        "I601-MEASURE files={FILES} calls={} call_p50_ms={:.1} call_p95_ms={:.1} overhead_p50_ms={:.1} overhead_p95_ms={:.1} rg={version} cpus={cpus}",
        calls.len(),
        pct(&calls, 50),
        pct(&calls, 95),
        pct(&over, 50),
        pct(&over, 95)
    );
    eprintln!("I601-TOOLS-LIST {}", tools_list.display());
    let call = p95_verdict("call_p95", &calls, CALL_P95_LIMIT_MS);
    let overhead = p95_verdict("overhead_p95", &over, OVERHEAD_P95_LIMIT_MS);
    eprintln!("{}", call.line());
    eprintln!("{}", overhead.line());
    eprintln!(
        "I601-VERDICT tool_tokens not-measured-here limit={TOOL_TOKENS_LIMIT} tokens (the live form of the token script counts them)"
    );
    assert!(
        call.pass && overhead.pass,
        "{}\n{}",
        call.line(),
        overhead.line()
    );
}
