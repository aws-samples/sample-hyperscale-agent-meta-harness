//! Issue 1240: a run that the time limit ended before the engine ran the lifecycle self-check says so on its card. agentd records it in
//! `summary.json` as the member `selfCheckNotRun` with the self-check's own fact for red-first (how many red records, the `.txt` files directly
//! in the red folder of the run's records); run-session turns it into an observation of `run.completed`. Only a run that the time limit
//! ended (`stopped_timeout`), that is no slice handing over, whose records are on and whose run log exists and holds no `RUN` or `NOT RUN`
//! row of `lifecycle_check.py` gets it. The summary's own `observations` never carry the new kind, so a run-session of protocol 1.81.0
//! still reads the summary. Whole agent against the fake engine: the prompt is held until the deadline, and the test writes the records
//! into the work tree while it is held.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use direct_support::{Direct, Opts, RUN};
use harness_protocol::direct::{DirectSlice, s3 as keys};
use serde_json::{Value, json};
use std::path::Path;
use std::time::{Duration, Instant};

/// A run whose one prompt is held until its deadline of 15 s: it ends `stopped_timeout`.
fn held() -> Opts {
    Opts {
        scenario: "end_turn_done",
        engine_env: vec![("FAKE_ACP_HOLD_PROMPTS", "1".into())],
        timeout_s: 15,
        ..Opts::default()
    }
}

fn write(repo: &Path, path: &str, text: &str) {
    let p = repo.join(path);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

/// Runs `d` and, once the engine has its prompt, calls `files` on the work tree. Returns the summary as stored, read as plain JSON.
async fn run_with(d: &Direct, files: impl FnOnce(&Path)) -> Value {
    let gate = async {
        let until = Instant::now() + Duration::from_secs(60);
        while d.prompts_received().is_empty() {
            assert!(
                Instant::now() < until,
                "no prompt within 60 s: {}",
                d.fake_engine_log()
            );
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        files(&d.worktree());
    };
    let (_, ()) = tokio::join!(d.invoke(), gate);
    let bytes = d
        .aws
        .get(&keys::summary_key(RUN))
        .expect("summary.json in the bucket");
    serde_json::from_slice(&bytes).unwrap()
}

const GREEN_LOG: &str = "RUN | pytest -q | exit 0 | pass 3 fail 0 | three pass\n";

fn no_worker_observation_of_the_new_kind(s: &Value) {
    // The worker's own list keeps the kinds a run-session of 1.81.0 reads: the new fact is a member of its own.
    for o in s["observations"].as_array().into_iter().flatten() {
        assert_ne!(o["kind"], "self_check_not_run", "{s}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn i1240_a_clock_stop_with_no_self_check_row_and_no_red_record_records_that_the_self_check_did_not_run()
 {
    let d = Direct::start(held()).await;
    let s = run_with(&d, |wt| write(wt, ".ham/lifecycle/LOG.md", GREEN_LOG)).await;
    // TRIGGER PRESENT: the time limit ended the run, its log exists with no row of the self-check, and no red folder exists.
    assert_eq!(s["outcome"], "stopped_timeout", "{s}");
    assert!(!d.worktree().join(".ham/lifecycle/red").exists());
    assert_eq!(s["selfCheckNotRun"], json!({"redRecords": 0}), "{s}");
    no_worker_observation_of_the_new_kind(&s);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1240_the_count_is_the_txt_files_directly_in_the_red_folder() {
    let d = Direct::start(held()).await;
    let s = run_with(&d, |wt| {
        write(wt, ".ham/lifecycle/LOG.md", GREEN_LOG);
        write(wt, ".ham/lifecycle/red/01-first.txt", "command: x\n");
        write(wt, ".ham/lifecycle/red/02-second.txt", "command: y\n");
        // Not counted: a file of another kind, a file below a folder of the red folder, a link.
        write(wt, ".ham/lifecycle/red/notes.md", "n\n");
        write(wt, ".ham/lifecycle/red/old/03-third.txt", "command: z\n");
        std::os::unix::fs::symlink("01-first.txt", wt.join(".ham/lifecycle/red/04-link.txt"))
            .unwrap();
    })
    .await;
    assert_eq!(s["outcome"], "stopped_timeout", "{s}");
    assert_eq!(s["selfCheckNotRun"], json!({"redRecords": 2}), "{s}");
    no_worker_observation_of_the_new_kind(&s);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1240_a_log_with_a_row_of_the_self_check_records_nothing() {
    for row in [
        "RUN | python3 \"/home/x/skills/lifecycle-check/scripts/lifecycle_check.py\" | exit 1 | pass unknown fail unknown | LC-3 FAIL\n",
        "NOT RUN | lifecycle_check.py | the time ran out\n",
    ] {
        let d = Direct::start(held()).await;
        let log = format!("{GREEN_LOG}{row}");
        let s = run_with(&d, |wt| write(wt, ".ham/lifecycle/LOG.md", &log)).await;
        assert_eq!(s["outcome"], "stopped_timeout", "{row}: {s}");
        assert!(s.get("selfCheckNotRun").is_none(), "{row}: {s}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn i1240_a_clock_stop_without_a_run_log_or_with_the_records_off_records_nothing() {
    // No log at all: nothing says what the run did.
    let d = Direct::start(held()).await;
    let s = run_with(&d, |_| {}).await;
    assert_eq!(s["outcome"], "stopped_timeout", "{s}");
    assert!(s.get("selfCheckNotRun").is_none(), "{s}");
    // The records are off: the run asks for no self-check (the end sequence reads the locator in the work tree).
    let d = Direct::start(held()).await;
    let s = run_with(&d, |wt| {
        write(wt, ".ham/records", "off\n");
        write(wt, ".ham/lifecycle/LOG.md", GREEN_LOG);
    })
    .await;
    assert_eq!(s["outcome"], "stopped_timeout", "{s}");
    assert!(s.get("selfCheckNotRun").is_none(), "{s}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1240_a_slice_that_hands_over_records_nothing() {
    let mut d = Direct::start(held()).await;
    d.req.slice = Some(DirectSlice {
        last: false,
        base_sha: None,
        restore_head: None,
        sessions_before: None,
        brief: None,
        secret_findings: Vec::new(),
        secret_findings_left_out: 0,
        report_only: false,
        report_session_ok: false,
    });
    let s = run_with(&d, |wt| write(wt, ".ham/lifecycle/LOG.md", GREEN_LOG)).await;
    // TRIGGER PRESENT: the slice ended on its deadline and hands the run over.
    assert_eq!(s["outcome"], "stopped_timeout", "{s}");
    assert_eq!(d.aws.complete()[0].handoff, Some(true));
    assert!(s.get("selfCheckNotRun").is_none(), "{s}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1240_another_end_records_nothing() {
    // The engine ends its turn with a green log and no row of the self-check: the clock did not stop the run.
    let d = Direct::start(Opts {
        scenario: "writes_green_log",
        ..Opts::default()
    })
    .await;
    let (_, resp) = d.invoke().await;
    let s: Value = serde_json::from_slice(&d.aws.get(&keys::summary_key(RUN)).unwrap()).unwrap();
    assert_eq!(s["outcome"], "reported_done", "{resp:?}: {s}");
    assert!(
        std::fs::read_to_string(d.worktree().join(".ham/lifecycle/LOG.md"))
            .unwrap()
            .contains("RUN |")
    );
    assert!(s.get("selfCheckNotRun").is_none(), "{s}");
}
