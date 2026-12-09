//! Issue 1232: the follow-ups of the review of the toolchains module of issue 1188 (`crates/agentd/src/toolchains/`).
//!
//! - The no-progress watch of the unpack also covers the hard-link copies and the owner walk: both report progress, and the setup waits for
//!   the job in the blocking pool before it removes anything.
//! - The record of what agentd published is written before the folder is made and before a tree is renamed into it, so an agentd that is
//!   killed between two steps leaves a record that names something that is not there (which the next invocation makes or fetches again),
//!   never a folder or a tree that no record names (which every later invocation on that machine would refuse).
//! - A folder that is gone while the record names trees in it is made again.
//! - The second review: the last passes (the symlink resolution, the symlink creation and the directory pass) count and stop at the flag,
//!   the wait after the flag is bounded, a store URL with `?` or `#` is refused, a failed directory read of the owner walk is an error, an
//!   owner change that fails has its own sentence, the unpack and the walk hold few descriptors, and INDEX.md says what was not checked.
//! - The guards the review found without a test: a recorded folder holding a tree agentd did not publish, an empty record list, and every
//!   resource limit (the streaming unpacked-bytes check, the `tarBytes` ceiling, `MAX_FILE`, `MAX_EXTENSION`, `MAX_MEMBERS`, an archive whose
//!   Content-Length is above the record's bytes, a record over 16 KiB, the http/https rule).
//!
//! The store, the archives and the run come from the suite of issue 1188 (`crate::i1188_toolchains`).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use crate::i1188_toolchains::{
    Answer, CHECK_DIRECT, M, Store, Toolchain, archive_path, counts, file, good, list_of,
    nothing_left, nothing_published, opts_with, pax_record, record_path, run, settings,
    small_small_big, stopped, tar_of, tc_dir, toolchain, unpack_tar, unpack_tar_progress,
};
use agentd::toolchains::record::{MAX_RECORD_BYTES, Record};
use agentd::toolchains::unpack::{Counts, MAX_EXTENSION, MAX_FILE, MAX_MEMBERS};
use agentd::toolchains::{self, Settings};
use direct_support::{BUCKET, Direct, Opts, RUN};
use harness_protocol::direct::s3 as keys;
use harness_protocol::runtime::{InvocationResponse, TurnOutcome};
use std::path::PathBuf;
use std::time::Duration;

fn record_file(d: &Direct) -> PathBuf {
    d.agent_data().join(toolchains::PUBLISHED)
}

/// The digests the record of what was published names, in its order.
fn recorded(d: &Direct) -> Vec<String> {
    std::fs::read_to_string(record_file(d))
        .unwrap()
        .lines()
        .map(|l| {
            serde_json::from_str::<serde_json::Value>(l).unwrap()["sha256"]
                .as_str()
                .unwrap()
                .to_string()
        })
        .collect()
}

/// A second toolchain of one small file.
fn other() -> Toolchain {
    toolchain(
        "other",
        &[],
        &tar_of(&[file("a.txt", 0o644, b"one", 1)]),
        1,
        1,
        3,
    )
}

/// `.ham/toolchains` naming `shas`.
fn opts_of(shas: &[&str]) -> Opts {
    opts_with(list_of(shas))
}

/// Takes the objects of the earlier invocation's end out of the stand-in bucket, so the end sequence of the next invocation on the same
/// machine writes its own and does not end as a conflict that hides the setup's answer.
fn next_invocation(d: &Direct) {
    let prefix = format!("{BUCKET}/{}", keys::turn_prefix_t(RUN, 1));
    for k in d.aws.keys() {
        if let Some(key) = k
            .strip_prefix(&format!("{BUCKET}/"))
            .filter(|_| k.starts_with(&prefix))
        {
            d.aws.remove(key);
        }
    }
}

/// The invocation ran its engine.
fn ran(d: &Direct, resp: &InvocationResponse) {
    assert_eq!(
        resp.stop_reason.as_deref(),
        Some("end_turn"),
        "the invocation did not run its engine: {resp:?} {:?}",
        d.summary().detail
    );
}

const NOT_WRITTEN: &str = "the record of what was published could not be written";

// ---- the watch of the unpack ---------------------------------------------------------------------------------------------------

#[test]
fn i1232_the_hard_link_copies_report_progress_to_the_watch() {
    // A hard link is made as a copy of its file and reads no byte of the archive: the copy itself must count, or a copy longer than the
    // no-progress limit ends the run with the sentence of an unpack that moved no byte.
    let big = vec![7u8; 8 << 20];
    let tar = tar_of(&[
        file("big.bin", 0o644, &big, 1),
        M::Hard("copy.bin", "big.bin"),
    ]);
    let (got, progress) = unpack_tar_progress(&tar, counts(&tar, 2, 2, 2 * big.len() as u64));
    got.unwrap();
    assert!(
        progress >= tar.len() as u64 + big.len() as u64,
        "the watch saw {progress} for {} decoded bytes and a copy of {} bytes",
        tar.len(),
        big.len()
    );
}

#[test]
fn i1232_no_removal_in_the_module_runs_on_an_async_worker_thread() {
    // The removal of a leftover staging tree, a downloaded file or a failed unpack can take long: in an async function of the module, each
    // call that removes (`unpack::remove`, `own_folder`) is made inside `spawn_blocking` (or the module's helper `blocking`, which is
    // `spawn_blocking`), never on a thread of the runtime.
    let text = include_str!("../src/toolchains/mod.rs");
    let lines: Vec<&str> = text.lines().collect();
    let mut in_async = false;
    let mut calls = 0;
    for (i, line) in lines.iter().enumerate() {
        let top = !line.starts_with(' ') && line.contains("fn ");
        if top {
            in_async = line.contains("async fn ");
            continue;
        }
        let code = line.trim_start();
        if !in_async || code.starts_with("//") {
            continue;
        }
        if code.contains("unpack::remove(") || code.contains("own_folder(") {
            calls += 1;
            let from = i.saturating_sub(3);
            assert!(
                lines[from..=i]
                    .iter()
                    .any(|l| l.contains("spawn_blocking(") || l.contains("blocking(move")),
                "line {} of toolchains/mod.rs removes on a thread of the runtime: {code}",
                i + 1
            );
        }
    }
    assert!(calls >= 3, "the module's removals were not found ({calls})");
}

// ---- the record before the publish ---------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn i1232_the_record_is_written_before_the_folder_is_made() {
    // The record cannot be written (a folder stands where it goes): no `.hamh-toolchains` may be left that no record names.
    let store = Store::start().await;
    let t = good();
    store.hold(&t);
    let d = Direct::start(opts_of(&[&t.sha])).await;
    std::fs::create_dir_all(record_file(&d)).unwrap();
    let resp = run(&d, settings(&store)).await;
    let detail = stopped(&d, &resp);
    assert!(detail.contains(NOT_WRITTEN), "{detail}");
    assert!(
        std::fs::symlink_metadata(tc_dir(&d)).is_err(),
        "{} was made before its record",
        toolchains::DIR_NAME
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1232_the_record_is_written_before_a_tree_is_published() {
    // The record is written when the folder is made; while the archive is on its way its place becomes a folder, so the record that names
    // the tree cannot be written. No tree may be published that no record names.
    let store = Store::start().await;
    let t = good();
    store.hold(&t);
    store.answer(
        &archive_path(&t.sha),
        vec![Answer {
            delay: Duration::from_millis(1500),
            ..Answer::ok(t.zst.clone())
        }],
    );
    let d = Direct::start(opts_of(&[&t.sha])).await;
    let rec = record_file(&d);
    let swap = async {
        for _ in 0..4000 {
            if rec.is_file() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(rec.is_file(), "the record was never written");
        std::fs::remove_file(&rec).unwrap();
        std::fs::create_dir(&rec).unwrap();
    };
    let (resp, ()) = tokio::join!(run(&d, settings(&store)), swap);
    let detail = stopped(&d, &resp);
    assert!(detail.contains(NOT_WRITTEN), "{detail}");
    assert!(
        std::fs::symlink_metadata(tc_dir(&d).join(&t.sha)).is_err(),
        "a tree was published before its record"
    );
    nothing_left(&d);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1232_a_folder_that_is_gone_while_the_record_names_it_is_made_again() {
    let store = Store::start().await;
    let t = good();
    store.hold(&t);
    let d = Direct::start(opts_of(&[&t.sha])).await;
    let first = run(&d, settings(&store)).await;
    assert_eq!(first.outcome, TurnOutcome::Completed, "{first:?}");
    assert_eq!(recorded(&d), std::slice::from_ref(&t.sha));
    std::fs::remove_dir_all(tc_dir(&d)).unwrap();
    next_invocation(&d);
    let second = run(&d, settings(&store)).await;
    ran(&d, &second);
    assert!(tc_dir(&d).join(&t.sha).join("bin/tool").is_file());
    assert_eq!(
        store.gets_of(&archive_path(&t.sha)),
        2,
        "the tree is fetched again"
    );
    assert_eq!(
        recorded(&d),
        std::slice::from_ref(&t.sha),
        "the record names the tree once"
    );
    nothing_left(&d);
}

// ---- the guards of the folder -------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn i1232_a_recorded_folder_holding_a_tree_agentd_did_not_publish_is_refused_and_left_alone() {
    let store = Store::start().await;
    let (a, b) = (good(), other());
    store.hold(&a);
    let d = Direct::start(opts_of(&[&a.sha, &b.sha])).await;
    // The first invocation publishes a and stops at b, which the store does not hold yet.
    let first = run(&d, settings(&store)).await;
    stopped(&d, &first);
    assert_eq!(recorded(&d), std::slice::from_ref(&a.sha));
    std::fs::create_dir(tc_dir(&d).join(&b.sha)).unwrap();
    std::fs::write(tc_dir(&d).join(&b.sha).join("planted"), "p").unwrap();
    store.hold(&b);
    next_invocation(&d);
    let second = run(&d, settings(&store)).await;
    let detail = stopped(&d, &second);
    assert!(
        detail.contains(&format!(
            "{}/{} in the run's home is already there and agentd did not publish it",
            toolchains::DIR_NAME,
            &b.sha[..12]
        )),
        "{detail}"
    );
    assert_eq!(
        std::fs::read_to_string(tc_dir(&d).join(&b.sha).join("planted")).unwrap(),
        "p",
        "the planted tree was touched"
    );
    assert!(
        tc_dir(&d).join(&a.sha).join("bin/tool").is_file(),
        "the published tree was touched"
    );
    assert_eq!(
        store.gets_of(&archive_path(&b.sha)),
        0,
        "the planted tree's archive was fetched"
    );
    assert_eq!(recorded(&d), std::slice::from_ref(&a.sha));
}

#[tokio::test(flavor = "multi_thread")]
async fn i1232_an_empty_record_list_lets_the_next_invocation_publish() {
    // The first invocation makes the folder and stops before it publishes anything: its record names no tree. The next one publishes.
    let store = Store::start().await;
    let t = good();
    let d = Direct::start(opts_of(&[&t.sha])).await;
    let first = run(&d, settings(&store)).await;
    stopped(&d, &first);
    assert!(tc_dir(&d).is_dir());
    assert_eq!(
        std::fs::read(record_file(&d)).unwrap(),
        b"",
        "an empty record list"
    );
    store.hold(&t);
    next_invocation(&d);
    let second = run(&d, settings(&store)).await;
    ran(&d, &second);
    assert!(tc_dir(&d).join(&t.sha).join("bin/tool").is_file());
    assert_eq!(recorded(&d), std::slice::from_ref(&t.sha));
}

// ---- the resource limits ------------------------------------------------------------------------------------------------------

#[test]
fn i1232_unpacked_bytes_above_the_record_are_refused_while_the_stream_is_read() {
    let (tar, _) = small_small_big();
    let (got, read) = unpack_tar_progress(&tar, counts(&tar, 3, 3, 6));
    let err = got.unwrap_err();
    assert!(err.contains("more unpacked bytes"), "{err}");
    assert!(
        read < (1 << 20),
        "the refusal came after {read} of {} decoded bytes",
        tar.len()
    );
}

#[test]
fn i1232_a_stream_longer_than_its_tar_bytes_is_cut_at_the_ceiling() {
    let (tar, unpacked) = small_small_big();
    let ceiling = 1u64 << 20;
    let want = Counts {
        tar_bytes: ceiling,
        ..counts(&tar, 3, 3, unpacked)
    };
    let (got, read) = unpack_tar_progress(&tar, want);
    let err = got.unwrap_err();
    assert!(
        err.contains(&format!("decodes to more than {ceiling} bytes")),
        "{err}"
    );
    assert!(
        read <= ceiling + (1 << 20),
        "the reader went on to {read} of {} decoded bytes",
        tar.len()
    );
}

/// A tar of one regular file whose header says `size` bytes and whose data is not there: the header alone, then the end blocks.
fn header_only(size: u64) -> Vec<u8> {
    let mut h = tar::Header::new_gnu();
    h.set_entry_type(tar::EntryType::Regular);
    h.set_path("huge.bin").unwrap();
    h.set_mode(0o644);
    h.set_mtime(1);
    h.set_size(size);
    h.set_cksum();
    let mut tar = h.as_bytes().to_vec();
    tar.extend_from_slice(&[0u8; 1024]);
    tar
}

#[test]
fn i1232_a_file_over_max_file_is_refused_before_its_data() {
    let tar = header_only(MAX_FILE + 1);
    let err = unpack_tar(&tar, counts(&tar, 1, 1, MAX_FILE + 1)).unwrap_err();
    assert!(
        err.contains(&format!("holds more than {MAX_FILE} bytes")),
        "{err}"
    );
}

#[test]
fn i1232_an_extension_header_over_max_extension_is_refused() {
    let body = pax_record("comment", &"c".repeat(MAX_EXTENSION as usize));
    assert!(body.len() as u64 > MAX_EXTENSION);
    let tar = tar_of(&[
        M::Bytes(b'x', b"PaxHeaders/a.txt", b"", body),
        file("a.txt", 0o644, b"a", 1),
    ]);
    let err = unpack_tar(&tar, counts(&tar, 1, 1, 1)).unwrap_err();
    assert!(
        err.contains(&format!(
            "an extension header holds more than {MAX_EXTENSION} bytes"
        )),
        "{err}"
    );
}

#[test]
fn i1232_a_record_naming_more_than_max_members_is_refused() {
    let tar = tar_of(&[file("a.txt", 0o644, b"a", 1)]);
    let err = unpack_tar(&tar, counts(&tar, MAX_MEMBERS + 1, 1, 1)).unwrap_err();
    assert!(
        err.contains(&format!("the record names more than {MAX_MEMBERS} members")),
        "{err}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1232_an_archive_whose_content_length_is_above_the_records_bytes_is_refused_before_its_body()
 {
    // The store announces one byte more than the record names and then sends nothing: the head alone refuses it, so the run does not wait for
    // the no-progress limit and ends with the mismatch sentence, not the stall sentence.
    let store = Store::start().await;
    let t = good();
    store.hold(&t);
    let mut longer = t.zst.clone();
    longer.push(0);
    store.answer(
        &archive_path(&t.sha),
        vec![Answer {
            stall_after: Some(0),
            ..Answer::ok(longer)
        }],
    );
    let d = Direct::start(opts_of(&[&t.sha])).await;
    let resp = run(
        &d,
        Settings {
            stall: Duration::from_secs(2),
            ..settings(&store)
        },
    )
    .await;
    let detail = stopped(&d, &resp);
    assert!(
        detail.contains("does not match its SHA-256; nothing was unpacked")
            && detail.contains(CHECK_DIRECT),
        "{detail}"
    );
    nothing_published(&d, &t.sha);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1232_a_record_body_over_16_kib_is_refused_by_the_fetch() {
    let store = Store::start().await;
    let t = good();
    store.hold(&t);
    store.answer(
        &record_path(&t.sha),
        vec![Answer::ok(vec![b' '; MAX_RECORD_BYTES + 1])],
    );
    let d = Direct::start(opts_of(&[&t.sha])).await;
    let resp = run(&d, settings(&store)).await;
    let detail = stopped(&d, &resp);
    assert!(
        detail.contains(&format!(
            "the record of the toolchain {} holds more than {MAX_RECORD_BYTES} bytes",
            &t.sha[..12]
        )),
        "{detail}"
    );
    assert_eq!(store.gets_of(&archive_path(&t.sha)), 0);
    nothing_published(&d, &t.sha);
}

#[test]
fn i1232_a_record_over_16_kib_is_refused_by_its_parser() {
    let t = good();
    let mut text = String::from_utf8(t.record.clone()).unwrap();
    // The same record with spaces before its newline, past the limit: refused for its size before anything else is read.
    text.pop();
    text.push_str(&" ".repeat(MAX_RECORD_BYTES));
    text.push('\n');
    let err = Record::parse(text.as_bytes(), &t.sha).unwrap_err();
    assert_eq!(err, format!("it holds more than {MAX_RECORD_BYTES} bytes"));
}

#[test]
fn i1232_the_store_is_reached_only_by_https_or_by_http_to_127_0_0_1() {
    use agentd::toolchains::fetch::allowed;
    for good in [
        "https://hamh-direct-toolchain-000000000000.s3.eu-west-1.amazonaws.com",
        "https://store.example/archives/x.json",
        "http://127.0.0.1",
        "http://127.0.0.1:8080/archives/x.json",
    ] {
        assert!(allowed(good), "{good} was refused");
    }
    // The URLs with a user part are built here, so that no file holds a URL with a user part (the secret scans read every file).
    let at = '@';
    let with_user = [
        format!("http://127.0.0.1:80{at}store.example/archives/x.json"),
        format!("http://127.0.0.1{at}store.example/archives/x.json"),
        format!("https://user{at}store.example/archives/x.json"),
        format!("https://user:pw{at}store.example/archives/x.json"),
    ];
    for bad in [
        "",
        "https://",
        "https:///archives/x.json",
        "http://localhost:8080/archives/x.json",
        "http://10.0.0.1/archives/x.json",
        "http://127.0.0.1.example/archives/x.json",
        "http://127.0.0.2/archives/x.json",
        "ftp://127.0.0.1/archives/x.json",
        "HTTP://127.0.0.1/archives/x.json",
    ]
    .into_iter()
    .chain(with_user.iter().map(String::as_str))
    {
        assert!(!allowed(bad), "{bad} was allowed");
    }
}

/// A file `f`, three symlinks that each lead to it through the one before (1, 2 and 3 resolve steps) and a directory `d`.
fn three_links() -> Vec<u8> {
    tar_of(&[
        file("f", 0o644, b"x", 1),
        M::Symlink("l1", "f"),
        M::Symlink("l2", "l1"),
        M::Symlink("l3", "l2"),
        M::Dir("d/", 1),
    ])
}

/// What the last passes of [`three_links`] add to the counter: 6 resolve steps, 3 symlinks made and 2 directories finished (`d` and the
/// root).
const THREE_LINKS_STEPS: u64 = 6 + 3 + 2;

#[test]
fn i1232_the_last_passes_add_to_the_progress_counter() {
    // The symlink resolution, the symlink creation and the directory pass read no byte of the archive: each step counts, or an archive
    // whose last passes take longer than the no-progress limit is reported as one that moved no byte.
    let tar = three_links();
    let (got, progress) = unpack_tar_progress(&tar, counts(&tar, 5, 1, 1));
    got.unwrap();
    assert_eq!(
        progress,
        tar.len() as u64 + THREE_LINKS_STEPS,
        "the counter after {} decoded bytes and the last passes",
        tar.len()
    );
}

#[test]
fn i1232_an_archive_with_more_directories_than_the_open_files_limit_unpacks() {
    // agentd's soft open-files cap is 65,536 and an archive may hold 2,000,000 members: the unpack must not hold one descriptor per
    // directory. Here the soft limit of this test's process is 256 and the archive holds 1,024 directories, each with a file. nextest runs
    // each test in a process of its own; the limit is put back at the end.
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    let names: Vec<(&'static str, String)> = (0..1024)
        .map(|i| {
            let d: &'static str = Box::leak(format!("d{i:04}/").into_boxed_str());
            (d, format!("d{i:04}/f"))
        })
        .collect();
    let mut members: Vec<M> = Vec::new();
    for (d, _) in &names {
        members.push(M::Dir(d, 1));
    }
    for (_, f) in &names {
        members.push(file(f, 0o644, b"x", 1));
    }
    let tar = tar_of(&members);
    let want = counts(&tar, 2048, 1024, 1024);
    let before = getrlimit(Resource::Nofile);
    setrlimit(
        Resource::Nofile,
        Rlimit {
            current: Some(256),
            maximum: before.maximum,
        },
    )
    .unwrap();
    let got = unpack_tar(&tar, want);
    setrlimit(Resource::Nofile, before).unwrap();
    assert_eq!(got.unwrap(), want);
}

#[test]
fn i1232_a_store_url_holding_a_query_or_a_fragment_is_refused() {
    // `archive_url` appends `/archives/<sha256>.tar.zst` to the store's text: after a `?` or a `#` that path is no longer the request's
    // path, so a store URL that holds either is refused, wherever it stands.
    use agentd::toolchains::fetch::allowed;
    for bad in [
        "https://store.example?x",
        "https://store.example/?x",
        "https://store.example/base?x=1",
        "https://store.example#x",
        "https://store.example/base#x",
        "http://127.0.0.1?x",
        "http://127.0.0.1:8080/base?x",
        "http://127.0.0.1:8080#x",
    ] {
        assert!(!allowed(bad), "{bad} was allowed");
        let url = toolchains::archive_url(bad, &"a".repeat(64));
        assert!(!allowed(&url), "{url} was allowed");
    }
}

// ---- the watched job: progress from every step, and the end of the job before anything is removed ------------------------------

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

#[tokio::test(flavor = "multi_thread")]
async fn i1232_a_stalled_job_is_stopped_and_has_ended_before_the_watch_returns() {
    // The job reports nothing; once stopped it still takes a while to end (a large directory, a slow disk). The watch must not return,
    // and so let its caller remove the staging tree, before the job has ended.
    let ended = Arc::new(AtomicBool::new(false));
    let e2 = ended.clone();
    let got = toolchains::run_watched(
        move |stop: &AtomicBool, _progress: &AtomicU64| {
            while !stop.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(5));
            }
            std::thread::sleep(Duration::from_millis(400));
            e2.store(true, Ordering::SeqCst);
        },
        Duration::from_millis(200),
    )
    .await;
    assert!(got.is_err(), "a job that moved nothing was not ended");
    assert!(
        ended.load(Ordering::SeqCst),
        "the watch returned while the job still ran"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1232_a_job_that_reports_progress_is_never_cut() {
    let got = toolchains::run_watched(
        |_stop: &AtomicBool, progress: &AtomicU64| {
            for _ in 0..20 {
                std::thread::sleep(Duration::from_millis(50));
                progress.fetch_add(1, Ordering::Relaxed);
            }
            7u8
        },
        Duration::from_millis(300),
    )
    .await;
    assert_eq!(got.unwrap().unwrap(), 7);
}

#[test]
fn i1232_the_owner_walk_reports_progress_and_stops_at_the_flag() {
    // A change to another user needs root, and a session whose user has no mapping in its user namespace (uid 65534 in a ham session)
    // cannot change an owner at all: the walk is then NOT RUN here, as the owner test of issue 1188.
    let dir = common::scratch("i1232-owner");
    let root = dir.join("tree");
    std::fs::create_dir_all(root.join("a/b")).unwrap();
    std::fs::write(root.join("a/b/f"), "x").unwrap();
    let (uid, gid) = (
        rustix::process::getuid().as_raw(),
        rustix::process::getgid().as_raw(),
    );
    let before = toolchains::unpack::give_tree_counted(
        &root,
        (uid, gid),
        &AtomicBool::new(true),
        &AtomicU64::new(0),
    );
    assert!(
        before.unwrap_err().contains("stopped"),
        "a walk whose flag is set before it starts changed an owner"
    );
    if let Err(e) = rustix::fs::chown(
        &root,
        Some(rustix::fs::Uid::from_raw(uid)),
        Some(rustix::fs::Gid::from_raw(gid)),
    ) {
        eprintln!(
            "NOT RUN: the owner walk's progress: this session cannot change an owner, not even to its own ids (uid {uid}: {e})"
        );
        return;
    }
    let progress = AtomicU64::new(0);
    let changed = toolchains::unpack::give_tree_counted(
        &root,
        (uid, gid),
        &AtomicBool::new(false),
        &progress,
    )
    .unwrap();
    assert_eq!(changed, 4, "the root, a, b and f");
    assert_eq!(
        progress.load(Ordering::SeqCst),
        changed,
        "every path counts"
    );
    let stopped = toolchains::unpack::give_tree_counted(
        &root,
        (uid, gid),
        &AtomicBool::new(true),
        &AtomicU64::new(0),
    );
    assert!(stopped.unwrap_err().contains("stopped"));
}

#[tokio::test(flavor = "multi_thread")]
async fn i1232_a_cut_setup_stops_its_job() {
    // The setup's future is dropped (the run's own guard cut it): the job in the blocking pool is told to stop and ends, no extractor is left.
    // The job gives up by itself after 3 s, so a watch that never tells it fails this test and does not hang the run.
    let stopped = Arc::new(AtomicBool::new(false));
    let s2 = stopped.clone();
    let watch = toolchains::run_watched(
        move |stop: &AtomicBool, progress: &AtomicU64| {
            let began = std::time::Instant::now();
            while began.elapsed() < Duration::from_secs(3) {
                if stop.load(Ordering::SeqCst) {
                    s2.store(true, Ordering::SeqCst);
                    return;
                }
                progress.fetch_add(1, Ordering::Relaxed);
                std::thread::sleep(Duration::from_millis(5));
            }
        },
        Duration::from_secs(60),
    );
    assert!(
        tokio::time::timeout(Duration::from_millis(200), watch)
            .await
            .is_err(),
        "the job ended by itself"
    );
    for _ in 0..100 {
        if stopped.load(Ordering::SeqCst) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    panic!("the job of a dropped watch was never told to stop");
}

// ---- the review of the delivery: the record of a gone tree, of a gone folder and of a failed rename, the stop of a copy -------------

#[tokio::test(flavor = "multi_thread")]
async fn i1232_a_recorded_tree_that_is_gone_is_fetched_again_and_recorded_once() {
    // The state an agentd killed between the record and the rename leaves: the folder is there, the record names a tree that is not.
    let store = Store::start().await;
    let t = good();
    store.hold(&t);
    let d = Direct::start(opts_of(&[&t.sha])).await;
    let first = run(&d, settings(&store)).await;
    assert_eq!(first.outcome, TurnOutcome::Completed, "{first:?}");
    std::fs::remove_dir_all(tc_dir(&d).join(&t.sha)).unwrap();
    next_invocation(&d);
    let second = run(&d, settings(&store)).await;
    ran(&d, &second);
    assert!(tc_dir(&d).join(&t.sha).join("bin/tool").is_file());
    assert_eq!(store.gets_of(&archive_path(&t.sha)), 2);
    assert_eq!(
        recorded(&d),
        std::slice::from_ref(&t.sha),
        "the record names the tree once"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1232_a_folder_made_again_forgets_the_trees_that_went_with_it() {
    // Two trees published; the folder goes; the next setup publishes the first and stops at the second: the record names only the first.
    let store = Store::start().await;
    let (a, b) = (good(), other());
    store.hold(&a);
    store.hold(&b);
    let d = Direct::start(opts_of(&[&a.sha, &b.sha])).await;
    let first = run(&d, settings(&store)).await;
    assert_eq!(first.outcome, TurnOutcome::Completed, "{first:?}");
    assert_eq!(recorded(&d), [a.sha.clone(), b.sha.clone()]);
    std::fs::remove_dir_all(tc_dir(&d)).unwrap();
    store.answer(&record_path(&b.sha), vec![Answer::status(404)]);
    next_invocation(&d);
    let second = run(&d, settings(&store)).await;
    // The first invocation called the model, so the rig's `stopped` (no model call at all) does not hold here: the outcome does.
    assert_ne!(second.outcome, TurnOutcome::Completed, "{second:?}");
    assert_eq!(
        d.summary().outcome,
        harness_protocol::direct::DirectOutcome::StoppedSetupFailed
    );
    assert!(tc_dir(&d).join(&a.sha).join("bin/tool").is_file());
    assert_eq!(
        recorded(&d),
        std::slice::from_ref(&a.sha),
        "the record names a tree that went with the folder"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1232_a_rename_that_fails_puts_the_earlier_record_back() {
    // While the archive is on its way a tree appears under its digest: the rename finds it and fails, and the record must not name a
    // tree agentd did not publish. A guard of the restore, not a test that failed first: the code before issue 1232 wrote the record only
    // after a rename that worked, so this test passes there too.
    let store = Store::start().await;
    let t = good();
    store.hold(&t);
    store.answer(
        &archive_path(&t.sha),
        vec![Answer {
            delay: Duration::from_millis(1500),
            ..Answer::ok(t.zst.clone())
        }],
    );
    let d = Direct::start(opts_of(&[&t.sha])).await;
    let (folder, planted) = (tc_dir(&d), tc_dir(&d).join(&t.sha));
    let plant = async {
        for _ in 0..4000 {
            if folder.is_dir() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        // After the check of the folder's trees, before the archive arrives.
        tokio::time::sleep(Duration::from_millis(300)).await;
        std::fs::create_dir(&planted).unwrap();
        std::fs::write(planted.join("planted"), "p").unwrap();
    };
    let (resp, ()) = tokio::join!(run(&d, settings(&store)), plant);
    let detail = stopped(&d, &resp);
    assert!(detail.contains("could not be put in"), "{detail}");
    assert_eq!(
        std::fs::read(record_file(&d)).unwrap(),
        b"",
        "the record names the planted tree"
    );
    assert_eq!(
        std::fs::read_to_string(planted.join("planted")).unwrap(),
        "p"
    );
    nothing_left(&d);
}

#[test]
fn i1232_a_hard_link_copy_stops_at_the_flag() {
    // The seam of the counter sets the flag at the first block the copy adds (the counter passes the decoded bytes only there): the copy
    // ends at its next block, not at its end. No helper thread and no timing.
    let big = vec![7u8; 64 << 20];
    let tar = tar_of(&[
        file("big.bin", 0o644, &big, 1),
        M::Hard("copy.bin", "big.bin"),
    ]);
    let dir = common::scratch("i1232-copy-stop");
    let archive = dir.join("t.tar.zst");
    std::fs::write(&archive, crate::i1188_toolchains::zst(&tar)).unwrap();
    let stage = dir.join("stage");
    std::fs::create_dir(&stage).unwrap();
    let (stop, progress) = (AtomicBool::new(false), AtomicU64::new(0));
    let decoded = tar.len() as u64;
    let got = toolchains::unpack::unpack_file_stop_at(
        &archive,
        &stage,
        &counts(&tar, 2, 2, 2 * big.len() as u64),
        &stop,
        &progress,
        decoded + 1,
    );
    assert!(got.unwrap_err().contains("stopped"));
    let copied = progress.load(Ordering::SeqCst) - decoded;
    assert!(
        copied < big.len() as u64 / 2,
        "the copy went on to {copied} of {} bytes after the flag",
        big.len()
    );
}

// ---- the second review: the last passes stop and count, the bounded wait, the owner walk, the descriptors, the store URL ------------

/// Unpacks [`three_links`] with the seam that sets the flag once the counter reaches `stop_at`; the result and the counter at the end.
fn three_links_stopped_at(extra: u64) -> (Result<Counts, String>, u64, u64, PathBuf) {
    let tar = three_links();
    let dir = common::scratch("i1232-passes-stop");
    let archive = dir.join("t.tar.zst");
    std::fs::write(&archive, crate::i1188_toolchains::zst(&tar)).unwrap();
    let stage = dir.join("stage");
    std::fs::create_dir(&stage).unwrap();
    let (stop, progress) = (AtomicBool::new(false), AtomicU64::new(0));
    let decoded = tar.len() as u64;
    let got = toolchains::unpack::unpack_file_stop_at(
        &archive,
        &stage,
        &counts(&tar, 5, 1, 1),
        &stop,
        &progress,
        decoded + extra,
    );
    (got, progress.load(Ordering::SeqCst), decoded, stage)
}

#[test]
fn i1232_the_symlink_resolution_stops_at_the_flag() {
    // The flag is set by the first resolve step: the resolution looks at it before its next step, and makes no symlink.
    let (got, progress, decoded, stage) = three_links_stopped_at(1);
    assert!(got.unwrap_err().contains("stopped"));
    assert_eq!(progress, decoded + 1, "a resolve step ran after the flag");
    assert!(std::fs::symlink_metadata(stage.join("l1")).is_err());
}

#[test]
fn i1232_the_symlink_creation_stops_at_the_flag() {
    // The flag is set by the first symlink made (after the 6 resolve steps): no second symlink is made.
    let (got, progress, decoded, stage) = three_links_stopped_at(6 + 1);
    assert!(got.unwrap_err().contains("stopped"));
    assert_eq!(progress, decoded + 7, "a symlink was made after the flag");
    assert!(std::fs::symlink_metadata(stage.join("l1")).is_ok());
    assert!(std::fs::symlink_metadata(stage.join("l2")).is_err());
}

#[test]
fn i1232_the_directory_pass_stops_at_the_flag() {
    // The flag is set by the first directory finished (`d`, after the resolve steps and the symlinks): the root is not finished.
    let (got, progress, decoded, _) = three_links_stopped_at(6 + 3 + 1);
    assert!(got.unwrap_err().contains("stopped"));
    assert_eq!(
        progress,
        decoded + 10,
        "a directory was finished after the flag"
    );
}

#[test]
fn i1232_a_job_that_does_not_end_after_the_flag_is_left_after_the_bounded_wait() {
    // The job ignores the flag for 3 s (a stuck disk): the watch waits the bounded time after the flag and then answers the stall, saying
    // that the job has not ended, so the setup leaves the staging tree in place for the next setup's own folder.
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let ended = Arc::new(AtomicBool::new(false));
    let e2 = ended.clone();
    let began = std::time::Instant::now();
    let got = rt.block_on(toolchains::run_watched_within(
        move |_stop: &AtomicBool, _progress: &AtomicU64| {
            std::thread::sleep(Duration::from_secs(3));
            e2.store(true, Ordering::SeqCst);
        },
        Duration::from_millis(100),
        Duration::from_millis(300),
    ));
    let took = began.elapsed();
    let stalled = got.unwrap_err();
    assert!(!stalled.ended, "the watch says the job ended");
    assert!(
        !ended.load(Ordering::SeqCst),
        "the watch waited for the job"
    );
    assert!(
        took < Duration::from_secs(2),
        "the wait after the flag took {took:?}"
    );
    rt.shutdown_background();
}

#[test]
fn i1232_a_directory_read_that_fails_in_the_owner_walk_is_an_error() {
    // An entry the directory read could not give is an error of the walk, never a path silently left root-owned.
    use std::ffi::CString;
    let entries = vec![
        Ok((
            CString::new("a").unwrap(),
            rustix::fs::FileType::RegularFile,
        )),
        Err(rustix::io::Errno::IO),
        Ok((
            CString::new("b").unwrap(),
            rustix::fs::FileType::RegularFile,
        )),
    ];
    let err = toolchains::unpack::names_of(entries.into_iter()).unwrap_err();
    assert!(err.contains("list a directory"), "{err}");
}

#[test]
fn i1232_the_owner_walk_holds_few_descriptors() {
    // The walk visits a tree of 1,024 directories under a soft open-files limit of 256 (nextest runs each test in a process of its own;
    // the limit is put back). The visit here changes nothing: the owner change itself needs a mapped user (see the owner tests).
    use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};
    let dir = common::scratch("i1232-walk-fds");
    let root = dir.join("tree");
    for i in 0..1024 {
        std::fs::create_dir_all(root.join(format!("d{i:04}/e"))).unwrap();
    }
    let before = getrlimit(Resource::Nofile);
    setrlimit(
        Resource::Nofile,
        Rlimit {
            current: Some(256),
            maximum: before.maximum,
        },
    )
    .unwrap();
    let progress = AtomicU64::new(0);
    let got = toolchains::unpack::walk_tree(
        &root,
        &AtomicBool::new(false),
        &progress,
        &mut |_dir, _name| Ok(()),
    );
    setrlimit(Resource::Nofile, before).unwrap();
    assert_eq!(got.unwrap(), 1 + 2 * 1024, "the root and every directory");
    assert_eq!(progress.load(Ordering::SeqCst), 1 + 2 * 1024);
}

#[test]
fn i1232_an_owner_change_that_fails_has_its_own_sentence() {
    // The unpack's job with an owner this process cannot give a file to (uid 4242: EPERM for a user that is not root, EINVAL in a session
    // whose user has no mapping): the sentence names the owner change, not the dialect. Where the change works (root) the test is NOT RUN.
    let probe = common::scratch("i1232-owner-probe").join("p");
    std::fs::write(&probe, "p").unwrap();
    if std::os::unix::fs::chown(&probe, Some(4242), Some(4242)).is_ok() {
        eprintln!("NOT RUN: an owner change that fails: this process can give a file to uid 4242");
        return;
    }
    let t = good();
    let tar = three_links();
    let dir = common::scratch("i1232-owner-fails");
    let archive = dir.join("t.tar.zst");
    std::fs::write(&archive, crate::i1188_toolchains::zst(&tar)).unwrap();
    let stage = dir.join("stage");
    std::fs::create_dir(&stage).unwrap();
    let job = toolchains::unpack_job(
        &t.sha,
        "direct",
        &archive,
        &stage,
        counts(&tar, 5, 1, 1),
        Some((4242, 4242)),
    );
    let err = job(&AtomicBool::new(false), &AtomicU64::new(0)).unwrap_err();
    assert!(
        err.contains(&format!(
            "the toolchain {} could not be given to the engine's user",
            &t.sha[..12]
        )),
        "{err}"
    );
    assert!(!err.contains("dialect"), "{err}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1232_index_md_says_a_kept_tree_was_not_checked_again() {
    let store = Store::start().await;
    let t = good();
    store.hold(&t);
    let d = Direct::start(opts_of(&[&t.sha])).await;
    let first = run(&d, settings(&store)).await;
    ran(&d, &first);
    let index = std::fs::read_to_string(tc_dir(&d).join("INDEX.md")).unwrap();
    assert!(
        index.contains(
            "A tree kept from an earlier invocation on this machine was not checked again"
        ),
        "{index}"
    );
    assert!(!index.contains("agentd fetched each one"), "{index}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1232_a_store_url_with_a_query_is_refused_with_a_sentence_that_names_it() {
    // The refusal of an https URL that holds `?` must not say the address is no https URL: it names the query or fragment.
    let store = Store::start().await;
    let t = good();
    store.hold(&t);
    let d = Direct::start(opts_of(&[&t.sha])).await;
    let url = format!("{}?x=1", store.url);
    let resp = run(
        &d,
        Settings {
            store: Some(url),
            ..settings(&store)
        },
    )
    .await;
    let detail = stopped(&d, &resp);
    assert!(
        detail.contains("holds a query or a fragment (? or #)"),
        "{detail}"
    );
    assert!(!detail.contains("not an https URL"), "{detail}");
    assert_eq!(
        store.gets_of(&record_path(&t.sha)),
        0,
        "the store was asked"
    );
    nothing_published(&d, &t.sha);
}

#[test]
fn i1232_the_setup_removes_nothing_of_an_unpack_whose_job_may_still_run() {
    // A job that did not end within the bounded wait after the flag may still write the staging tree and read the file: every removal
    // in `setup` after the unpack stands under `if !job_running`. No local unpack can be made to stall, so this reads the source (as the
    // test of the removals on the runtime's threads above does); it pins the guard, not the timing of a real stall.
    let text = include_str!("../src/toolchains/mod.rs");
    let lines: Vec<&str> = text.lines().collect();
    let start = lines
        .iter()
        .position(|l| l.starts_with("async fn setup("))
        .unwrap();
    let end = start + lines[start..].iter().position(|l| *l == "}").unwrap();
    let after = start
        + lines[start..end]
            .iter()
            .position(|l| l.contains("let got = unpack_one("))
            .unwrap();
    let mut removals = 0;
    for i in after..end {
        if lines[i].contains("unpack::remove(") {
            removals += 1;
            assert!(
                lines[i.saturating_sub(3)..i]
                    .iter()
                    .any(|l| l.contains("if !job_running")),
                "line {} of toolchains/mod.rs removes after an unpack whose job may still run: {}",
                i + 1,
                lines[i].trim()
            );
        }
    }
    assert_eq!(removals, 2, "the file and the staging tree");
}
