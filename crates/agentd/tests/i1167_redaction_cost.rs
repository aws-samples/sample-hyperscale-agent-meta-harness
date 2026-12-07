//! Issue 1167, second review: what one redaction with the run's secret set costs. agentd redacts every event text, record and log line of a run
//! with the set, on a microVM of two vCPUs, and a run gathers values with every credential refresh. The cost of one redaction of 4 KiB is held
//! two ways: with 100 values it takes at most `MAX_FACTOR` times what it takes with 1 value (the two are timed in turns in the same run, so a
//! busy machine slows both), and it stays under an absolute ceiling (`CEILING_RELEASE` or `CEILING_DEBUG`). A matcher that makes one pass per
//! form costs about 100 times one value and fails; one pass over the text for every form at once passes. The stand-in values are made at run
//! time.
#![allow(clippy::unwrap_used)]

use agentd::secrets::SecretSet;
use base64::Engine as _;
use base64::engine::general_purpose::STANDARD_NO_PAD;
use harness_core::redact::Redactor;
use sha2::{Digest, Sha256};
use std::time::{Duration, Instant};

/// 100 values against 1 value: at most this many times the time (one pass per form measured about 100 times).
const MAX_FACTOR: u32 = 8;
/// One redaction of 4 KiB with 100 values, at most (a generous ceiling: the release build measured well under a millisecond after the change).
const CEILING_RELEASE: Duration = Duration::from_millis(5);
/// The same ceiling for a debug build, which is about ten times slower.
const CEILING_DEBUG: Duration = Duration::from_millis(50);
/// Redactions timed per round and rounds; the median round counts.
const PER_ROUND: u32 = 20;
const ROUNDS: usize = 11;

/// `n` stand-in values like a session's secrets: base64 text of 40 to 900 characters (every tenth is long, as a session token is),
/// with `+`, `/` and `=` in it.
fn values(n: usize) -> Vec<String> {
    (0..n)
        .map(|i| {
            let len = if i % 10 == 0 { 900 } else { 40 + (i % 7) * 10 };
            let mut bytes = Vec::new();
            let mut block =
                Sha256::digest(format!("value {i} {}", std::process::id()).as_bytes()).to_vec();
            while bytes.len() * 4 / 3 < len {
                bytes.extend_from_slice(&block);
                block = Sha256::digest(&block).to_vec();
            }
            let body = STANDARD_NO_PAD.encode(&bytes);
            format!("{}+/{}=", &body[..len / 2], &body[len / 2..len])
        })
        .collect()
}

/// 4 KiB of text like an event's: a log line with a path, a URL and some base64 that is no value of the set, and one value of it.
fn text(value: &str) -> String {
    let mut out = String::new();
    let mut i = 0;
    while out.len() < 4096 - value.len() - 2 {
        out.push_str(&format!(
            "step {i}: GET https://example-bucket.s3.us-east-1.amazonaws.com/runs/r1/part-{i}.zip?x=%2F%3D -> 200 in 12 ms, body dGVzdCBib2R5\\n\\/\n"
        ));
        i += 1;
    }
    out.push_str(value);
    out.push('\n');
    out
}

/// The median over `ROUNDS` rounds of the time of one redaction of `t` with `set`.
fn median(set: &SecretSet, t: &str) -> Duration {
    let mut times: Vec<Duration> = (0..ROUNDS)
        .map(|_| {
            let start = Instant::now();
            for _ in 0..PER_ROUND {
                std::hint::black_box(set.redact(std::hint::black_box(t)));
            }
            start.elapsed() / PER_ROUND
        })
        .collect();
    times.sort();
    times[ROUNDS / 2]
}

#[test]
fn i1167_one_redaction_of_4_kib_with_100_values_stays_within_its_bounds() {
    let many = values(100);
    let one = SecretSet::new(vec![many[1].clone()]);
    let hundred = SecretSet::new(many.clone());
    let t = text(&many[1]);
    assert!(t.len() >= 4000 && t.len() <= 4096, "{}", t.len());
    // TRIGGER PRESENT: both sets find the value in the text.
    assert!(one.redact(&t).ends_with("<redacted>\n"));
    assert!(hundred.redact(&t).ends_with("<redacted>\n"));
    // Warm up, then time the two in turns.
    let _ = (median(&one, &t), median(&hundred, &t));
    let mut ratios = Vec::new();
    let mut hundreds = Vec::new();
    for _ in 0..3 {
        let a = median(&one, &t);
        let b = median(&hundred, &t);
        ratios.push(b.as_secs_f64() / a.as_secs_f64().max(1e-9));
        hundreds.push(b);
    }
    ratios.sort_by(f64::total_cmp);
    hundreds.sort();
    let (ratio, cost) = (ratios[1], hundreds[1]);
    let release = !cfg!(debug_assertions);
    let ceiling = if release {
        CEILING_RELEASE
    } else {
        CEILING_DEBUG
    };
    println!(
        "REDACTION-COST build={} bytes={} values=100 forms={} per_redaction_us={:.1} ratio_to_one_value={ratio:.2} ceiling_us={}",
        if release { "release" } else { "debug" },
        t.len(),
        hundred.hidden().len(),
        cost.as_secs_f64() * 1e6,
        ceiling.as_micros()
    );
    assert!(
        ratio <= f64::from(MAX_FACTOR),
        "100 values cost {ratio:.1} times 1 value (at most {MAX_FACTOR}): {cost:?} a redaction"
    );
    assert!(
        cost <= ceiling,
        "one redaction of 4 KiB with 100 values took {cost:?} (at most {ceiling:?})"
    );
}

/// The median over `ROUNDS` rounds of the time of one redaction of `t` with the stored conversation's redactor `r`.
fn median_stored(r: &Redactor, t: &str) -> Duration {
    let mut times: Vec<Duration> = (0..ROUNDS)
        .map(|_| {
            let start = Instant::now();
            for _ in 0..PER_ROUND {
                std::hint::black_box(r.redact(std::hint::black_box(t)));
            }
            start.elapsed() / PER_ROUND
        })
        .collect();
    times.sort();
    times[ROUNDS / 2]
}

#[test]
fn i1167_the_stored_conversation_redacts_4_kib_with_the_forms_of_100_values_within_the_same_factor()
{
    // The transcript writer follows the run set: its redactor holds every form of every value (`SecretSet::hidden`) besides its rules.
    let many = values(100);
    let one = Redactor::new(SecretSet::new(vec![many[1].clone()]).hidden());
    let hundred = Redactor::new(SecretSet::new(many.clone()).hidden());
    let t = text(&many[1]);
    assert!(one.redact(&t).ends_with("<redacted>\n"));
    assert!(hundred.redact(&t).ends_with("<redacted>\n"));
    let _ = (median_stored(&one, &t), median_stored(&hundred, &t));
    let mut ratios = Vec::new();
    let mut hundreds = Vec::new();
    for _ in 0..3 {
        let a = median_stored(&one, &t);
        let b = median_stored(&hundred, &t);
        ratios.push(b.as_secs_f64() / a.as_secs_f64().max(1e-9));
        hundreds.push(b);
    }
    ratios.sort_by(f64::total_cmp);
    hundreds.sort();
    let (ratio, cost) = (ratios[1], hundreds[1]);
    let release = !cfg!(debug_assertions);
    let ceiling = if release {
        CEILING_RELEASE
    } else {
        CEILING_DEBUG
    };
    println!(
        "REDACTION-COST-STORED build={} bytes={} values=100 per_redaction_us={:.1} ratio_to_one_value={ratio:.2} ceiling_us={}",
        if release { "release" } else { "debug" },
        t.len(),
        cost.as_secs_f64() * 1e6,
        ceiling.as_micros()
    );
    assert!(
        ratio <= f64::from(MAX_FACTOR),
        "100 values cost {ratio:.1} times 1 value in the stored conversation (at most {MAX_FACTOR}): {cost:?} a redaction"
    );
    assert!(
        cost <= ceiling,
        "one stored redaction of 4 KiB with 100 values took {cost:?} (at most {ceiling:?})"
    );
}

/// The digest of a fresh session: each changed file (up to 500), each tool line (up to 100) and each section is cleaned with the run's forms. The matcher
/// of those forms costs most of a digest to build, and it must be built once per digest, not once per text (issue 1167 review:
/// `redact_known` built it on each call, and a digest of 500 files and 100 tool calls with 100 values ran for minutes). The bound is
/// in builds, so it holds on any machine: one digest of 60 files and 20 tool calls (about 90 texts; a matcher per text costs about 90
/// builds) takes at most `DIGEST_BUILDS` times one build of the matcher of the same forms.
#[test]
fn i1167_a_digest_with_the_forms_of_100_values_builds_their_matcher_once() {
    use agentd::direct::input::{DigestSources, ToolNote, digest};
    use harness_core::redact::ValueMatcher;
    const DIGEST_BUILDS: f64 = 20.0;
    let many = values(100);
    let set = SecretSet::new(many.clone());
    let src = DigestSources {
        task: text(&many[1]),
        changed_files: (0..60)
            .map(|i| format!("src/module_{i}/file_{i}.rs"))
            .collect(),
        files_total: 60,
        tools: (0..20)
            .map(|i| ToolNote {
                title: format!(
                    "run_commands: cargo test -p crate_{i} -- --nocapture {}",
                    many[1]
                ),
                status: "completed".to_string(),
            })
            .collect(),
        secrets: set.hidden(),
        ..DigestSources::default()
    };
    // TRIGGER PRESENT: the value is in the task and in every tool line, and the digest hides it.
    let d = digest(&src, 200_000).text();
    assert!(!d.contains(&many[1]) && d.contains("<redacted>"));
    let forms: Vec<String> = src
        .secrets
        .iter()
        .filter(|s| s.chars().count() >= 8)
        .cloned()
        .collect();
    let build = || {
        let start = Instant::now();
        std::hint::black_box(ValueMatcher::new(std::hint::black_box(&forms)));
        start.elapsed()
    };
    let once = || {
        let start = Instant::now();
        std::hint::black_box(digest(std::hint::black_box(&src), 200_000));
        start.elapsed()
    };
    let _ = (build(), once());
    let mut ratios = Vec::new();
    let mut costs = Vec::new();
    for _ in 0..5 {
        let b = build();
        let c = once();
        ratios.push(c.as_secs_f64() / b.as_secs_f64().max(1e-9));
        costs.push(c);
    }
    ratios.sort_by(f64::total_cmp);
    costs.sort();
    let (ratio, cost) = (ratios[2], costs[2]);
    println!(
        "DIGEST-COST build={} values=100 forms={} files=60 tools=20 per_digest_ms={:.2} matcher_builds={ratio:.2}",
        if cfg!(debug_assertions) {
            "debug"
        } else {
            "release"
        },
        forms.len(),
        cost.as_secs_f64() * 1e3
    );
    assert!(
        ratio <= DIGEST_BUILDS,
        "a digest cost {ratio:.1} builds of the matcher of its forms (at most {DIGEST_BUILDS}): {cost:?}"
    );
}

/// The block of the user's earlier messages in the first prompt of a new session (`Digest::with_earlier`): each message is cleaned with
/// the run's forms, and the matcher of those forms is built once for the block, not once per message (issue 1167 review). Held, like
/// the digest, in builds of that matcher.
#[test]
fn i1167_the_earlier_messages_block_builds_the_matcher_of_100_values_once() {
    use agentd::direct::input::{DigestSources, digest};
    use agentd::direct::messages::earlier::Earlier;
    use harness_core::redact::ValueMatcher;
    const BLOCK_BUILDS: f64 = 20.0;
    let many = values(100);
    let set = SecretSet::new(many.clone());
    let mut earlier = Earlier::default();
    for i in 0..80u32 {
        earlier.push(
            1,
            1,
            &format!("message {i}: use the token {} for the deploy", many[1]),
        );
    }
    let src = DigestSources {
        task: "Build the calculator.".to_string(),
        secrets: set.hidden(),
        ..DigestSources::default()
    };
    let d = digest(&src, 200_000);
    // TRIGGER PRESENT: the messages carry the value, and the block hides it.
    let block = d.clone().with_earlier(&earlier, &src.secrets);
    let shown = format!("{block:?}");
    assert!(
        !shown.contains(&many[1]) && shown.contains("<redacted>"),
        "{shown}"
    );
    let forms: Vec<String> = src
        .secrets
        .iter()
        .filter(|s| s.chars().count() >= 8)
        .cloned()
        .collect();
    let build = || {
        let start = Instant::now();
        std::hint::black_box(ValueMatcher::new(std::hint::black_box(&forms)));
        start.elapsed()
    };
    let once = || {
        let start = Instant::now();
        std::hint::black_box(
            d.clone()
                .with_earlier(std::hint::black_box(&earlier), &src.secrets),
        );
        start.elapsed()
    };
    let _ = (build(), once());
    let mut ratios = Vec::new();
    for _ in 0..5 {
        let b = build();
        let c = once();
        ratios.push(c.as_secs_f64() / b.as_secs_f64().max(1e-9));
    }
    ratios.sort_by(f64::total_cmp);
    let ratio = ratios[2];
    println!(
        "EARLIER-BLOCK-COST values=100 forms={} messages=80 matcher_builds={ratio:.2}",
        forms.len()
    );
    assert!(
        ratio <= BLOCK_BUILDS,
        "the earlier-messages block cost {ratio:.1} builds of the matcher of its forms (at most {BLOCK_BUILDS})"
    );
}
