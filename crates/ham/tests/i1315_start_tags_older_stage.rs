//! Issue 1315: a start with `--tag` on a stage that predates tags at start. Such a stage refuses the start in one of two ways: its strict request
//! type does not know the member (400 `bad-request` with the fixed phrase and the place of `"tags"`), or it declares the member and does not
//! serve it (422 `tags-not-served`). `ham` says so in one sentence that names `--tag` and the ways out (`ham tag` after a start without
//! `--tag`, or `ham update`), exits 1 and sends the start once: a run started without the tags the person asked for would drop them without a
//! word. With several backends the sentence names the backend and the version it reported. A start without `--tag` on the same stage starts.
//! The compiled `ham` runs against the loopback stand-in stage of `tests/support`; the AWS identity is a test-only stand-in in a
//! `credential_process` profile, and nothing leaves 127.0.0.1.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use home::{Home, ham, text};
use std::process::Output;
use std::sync::atomic::Ordering;
use support::{BackendHeader, Fake, MODEL, REGION};

/// The sentence with one backend.
const ONE_BACKEND: &str = "this stage predates tags at start, so it cannot start a run with --tag; start the run without --tag and add the tags afterwards with ham tag <runId> <tag>... (or /tag in the terminal app), or update the stage (run ham update; ask the person who runs the stage if that is not you)";

/// The sentence with several backends, for the backend `spare` at v5.54.
const SPARE_AT_554: &str = "backend spare is v5.54, which predates tags at start, so it cannot start a run with --tag; start the run without --tag and add the tags afterwards with ham tag <runId> <tag>... (or /tag in the terminal app), or update it with ham update, which updates every backend, or ask the person who runs that stage";

fn said(o: &Output) -> String {
    format!(
        "exit {:?}\nstdout: {}\nstderr: {}",
        o.status.code(),
        text(&o.stdout),
        text(&o.stderr)
    )
}

/// A start of a zip alone that returns after its line, with `extra` after the fixed options.
fn start_args<'a>(extra: &[&'a str]) -> Vec<&'a str> {
    let mut a = vec![
        "Add a CSV export of the invoices",
        "--s3-only",
        "--direct",
        "--model",
        MODEL,
        "--no-rules",
        "--no-skills",
        "--no-follow",
    ];
    a.extend_from_slice(extra);
    a
}

fn starts(fake: &Fake) -> usize {
    fake.mem.posts("/v1/direct/runs").len()
}

/// The line of standard error that holds the refusal, exactly: the route, the status, the sentence and the code.
fn refusal_line(status: u16, sentence: &str) -> String {
    format!("ham: POST /v1/direct/runs: HTTP {status}: {sentence} (stage-predates-start-tags)")
}

/// A home whose config names `backends` (alias, endpoint) as `[[backend]]` tables.
fn home_of(label: &str, backends: &[(&str, &str)]) -> Home {
    let h = home::home_with(backends[0].1, label, "ham-test");
    let mut config = "configVersion = 1\n".to_string();
    for (alias, endpoint) in backends {
        config.push_str(&format!(
            "\n[[backend]]\nalias = \"{alias}\"\napiEndpoint = \"{endpoint}\"\nregion = \"{REGION}\"\nawsProfile = \"ham-test\"\n"
        ));
    }
    std::fs::write(h.config.join("ham/config.toml"), config).unwrap();
    h
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1315_a_tag_start_on_a_stage_that_does_not_know_the_member_says_so_and_exits_1() {
    let fake = Fake::start().await;
    fake.faults
        .predates_start_tags
        .store(true, Ordering::SeqCst);
    let h = home::home(&fake, "i1315-start-400");
    let o = ham(&h, &start_args(&["--tag", "topic:x"])).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let err = text(&o.stderr);
    let want = refusal_line(400, ONE_BACKEND);
    assert!(err.lines().any(|l| l == want), "{want}\n{}", said(&o));
    assert!(
        !err.contains("does not know (line"),
        "the stage's raw words are replaced: {}",
        said(&o)
    );
    assert_eq!(
        starts(&fake),
        1,
        "the start is sent once, never again without the tags"
    );
    assert!(fake.mem.run_ids().is_empty(), "nothing started");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1315_a_tag_start_on_a_stage_that_does_not_serve_the_member_says_so_and_exits_1() {
    let fake = Fake::start().await;
    fake.faults
        .start_tags_not_served
        .store(true, Ordering::SeqCst);
    let h = home::home(&fake, "i1315-start-422");
    let o = ham(&h, &start_args(&["--tag", "topic:x"])).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let want = refusal_line(422, ONE_BACKEND);
    assert!(
        text(&o.stderr).lines().any(|l| l == want),
        "{want}\n{}",
        said(&o)
    );
    assert_eq!(starts(&fake), 1, "the start is sent once");
    assert!(fake.mem.run_ids().is_empty(), "nothing started");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1315_with_several_backends_the_sentence_names_the_backend_and_its_version() {
    let work = Fake::start().await;
    let spare = Fake::start().await;
    *spare.faults.backend_header.lock().unwrap() = BackendHeader::Value("5.54".into());
    spare
        .faults
        .predates_start_tags
        .store(true, Ordering::SeqCst);
    let h = home_of(
        "i1315-start-many",
        &[("work", &work.endpoint), ("spare", &spare.endpoint)],
    );
    let o = ham(&h, &start_args(&["--tag", "topic:x", "--backend", "spare"])).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let want = refusal_line(400, SPARE_AT_554);
    assert!(
        text(&o.stderr).lines().any(|l| l == want),
        "{want}\n{}",
        said(&o)
    );
    assert_eq!(starts(&spare), 1, "the start is sent once");
    assert_eq!(starts(&work), 0, "the other backend gets no start");
}

/// Guard (green before issue 1315 too): the same stage starts a run that carries no tags.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1315_guard_a_start_without_tag_on_the_same_stage_starts() {
    let fake = Fake::start().await;
    fake.faults
        .predates_start_tags
        .store(true, Ordering::SeqCst);
    fake.faults
        .start_tags_not_served
        .store(true, Ordering::SeqCst);
    let h = home::home(&fake, "i1315-start-guard");
    let o = ham(&h, &start_args(&["--json"])).await;
    assert_eq!(o.status.code(), Some(10), "{}", said(&o));
    assert_eq!(fake.mem.run_ids().len(), 1, "{}", said(&o));
    let body: serde_json::Value =
        serde_json::from_slice(&fake.mem.posts("/v1/direct/runs")[0].body).unwrap();
    assert!(body.get("tags").is_none(), "{body}");
}

/// The three forms of the sentence, one string literal each: one backend, a backend with its version, and a backend that reports none. The
/// first two are pinned whole through the program above; this one is the form of a backend whose answers carry no version, read from the
/// program's own output so that the test compiles (and fails on its assertion) without the code it pins.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1315_a_backend_that_reports_no_version_gets_the_plain_opening_of_the_sentence() {
    let work = Fake::start().await;
    let spare = Fake::start().await;
    // A header that is no version (as in the older-stage sentence of `--check`, issue 1270): no header at all is refused before the start.
    *spare.faults.backend_header.lock().unwrap() = BackendHeader::Value("not-a-version".into());
    spare
        .faults
        .predates_start_tags
        .store(true, Ordering::SeqCst);
    let h = home_of(
        "i1315-start-noversion",
        &[("work", &work.endpoint), ("spare", &spare.endpoint)],
    );
    let o = ham(&h, &start_args(&["--tag", "topic:x", "--backend", "spare"])).await;
    let err = text(&o.stderr);
    for words in [ONE_BACKEND, SPARE_AT_554] {
        // The ellipsis of the form `<tag>...` ends no sentence.
        assert!(
            !words.replace("...", "").contains(". "),
            "one sentence: {words}"
        );
        for part in ["--tag", "ham tag <runId>", "ham update"] {
            assert!(words.contains(part), "{part:?} in {words}");
        }
    }
    let want = refusal_line(
        400,
        &SPARE_AT_554.replace(
            "is v5.54, which predates",
            "reports no version and may predate",
        ),
    );
    assert!(err.lines().any(|l| l == want), "{want}\n{}", said(&o));
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
}
