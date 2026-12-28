//! Issue 1188: toolchains from the stage's store. A repository names the toolchains its checks need in a committed file `.ham/toolchains`
//! (one SHA-256 per line). Before the engine starts, agentd reads that file at the run's base commit, fetches each record and archive from
//! `AGENTD_TOOLCHAIN_STORE` without credentials, checks the archive's size and SHA-256, unpacks it through a confined reader, and gives the
//! engine `HAMH_TOOLCHAINS_DIR`, an `INDEX.md` and the bin directories at the end of its `PATH`. Every failure ends the run before the engine
//! starts ("Cline did not start").
//!
//! The archives are made here (the tar crate's builder, the zstd crate's encoder) and the store is a small HTTP server of this file, path-style.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::BoxFuture;
use agentd::direct::Deps;
use agentd::direct::hooks::{DirectHook, Hooks, Limits, StartupCtx};
use agentd::toolchains::record::Record;
use agentd::toolchains::unpack::Counts;
use agentd::toolchains::{self, Settings, ToolchainsHook};
use direct_support::{BUCKET, Direct, Opts, PROMPT, RUN, sha};
use harness_protocol::direct::{DirectOutcome, DirectSlice, s3 as keys};
use harness_protocol::runtime::{InvocationResponse, RepoSource, TurnOutcome};
use std::collections::HashMap;
use std::io::Write;
use std::os::unix::fs::{MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncReadExt, AsyncWriteExt};

// ---- the store -------------------------------------------------------------------------------------------------------------

/// One answer of the stand-in store.
#[derive(Clone, Debug)]
pub(crate) struct Answer {
    pub(crate) status: u16,
    pub(crate) headers: Vec<(String, String)>,
    pub(crate) body: Vec<u8>,
    /// A pause before the head of the answer.
    pub(crate) delay: Duration,
    /// Send this many bytes of the body, then nothing more (the length header names the whole body).
    pub(crate) stall_after: Option<usize>,
}

impl Answer {
    pub(crate) fn ok(body: Vec<u8>) -> Self {
        Answer {
            status: 200,
            headers: Vec::new(),
            body,
            delay: Duration::ZERO,
            stall_after: None,
        }
    }
    pub(crate) fn status(status: u16) -> Self {
        Answer {
            status,
            ..Answer::ok(b"<Error/>".to_vec())
        }
    }
}

#[derive(Default)]
pub(crate) struct StoreState {
    /// Answers per path, in order; the last one repeats.
    answers: Mutex<HashMap<String, Vec<Answer>>>,
    /// Every request: the path and the request's head lines.
    requests: Mutex<Vec<(String, Vec<String>)>>,
}

/// A stand-in of the stage's toolchain store: plain HTTP on 127.0.0.1, path-style keys, one answer per request.
#[derive(Clone)]
pub(crate) struct Store {
    pub(crate) url: String,
    pub(crate) state: Arc<StoreState>,
}

async fn serve_one(mut conn: tokio::net::TcpStream, state: Arc<StoreState>) {
    let mut head = Vec::new();
    let mut byte = [0u8; 1];
    while !head.ends_with(b"\r\n\r\n") {
        match conn.read(&mut byte).await {
            Ok(1) => head.push(byte[0]),
            _ => return,
        }
    }
    let text = String::from_utf8_lossy(&head).to_string();
    let lines: Vec<String> = text
        .split("\r\n")
        .filter(|l| !l.is_empty())
        .map(str::to_string)
        .collect();
    let path = lines[0].split(' ').nth(1).unwrap_or("").to_string();
    state
        .requests
        .lock()
        .unwrap()
        .push((path.clone(), lines.clone()));
    let answer = {
        let mut all = state.answers.lock().unwrap();
        match all.get_mut(&path) {
            Some(list) if list.len() > 1 => Some(list.remove(0)),
            Some(list) => list.first().cloned(),
            None => None,
        }
    }
    .unwrap_or_else(|| Answer::status(404));
    tokio::time::sleep(answer.delay).await;
    let mut out = format!(
        "HTTP/1.1 {} Answer\r\nContent-Length: {}\r\nConnection: close\r\n",
        answer.status,
        answer.body.len()
    );
    for (k, v) in &answer.headers {
        out.push_str(&format!("{k}: {v}\r\n"));
    }
    out.push_str("\r\n");
    if conn.write_all(out.as_bytes()).await.is_err() {
        return;
    }
    let send = answer.stall_after.unwrap_or(answer.body.len());
    let _ = conn.write_all(&answer.body[..send]).await;
    let _ = conn.flush().await;
    if answer.stall_after.is_some() {
        tokio::time::sleep(Duration::from_secs(600)).await;
    }
}

impl Store {
    pub(crate) async fn start() -> Self {
        let listener = common::reachable_tokio_listener();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let state = Arc::new(StoreState::default());
        let served = state.clone();
        tokio::spawn(async move {
            loop {
                let (conn, _) = common::accept_retrying(|| listener.accept()).await;
                tokio::spawn(serve_one(conn, served.clone()));
            }
        });
        Store { url, state }
    }

    pub(crate) fn answer(&self, path: &str, answers: Vec<Answer>) {
        self.state
            .answers
            .lock()
            .unwrap()
            .insert(path.to_string(), answers);
    }

    /// The store holds this toolchain: its record and its archive.
    pub(crate) fn hold(&self, t: &Toolchain) {
        self.answer(&record_path(&t.sha), vec![Answer::ok(t.record.clone())]);
        self.answer(&archive_path(&t.sha), vec![Answer::ok(t.zst.clone())]);
    }

    pub(crate) fn requests(&self) -> Vec<(String, Vec<String>)> {
        self.state.requests.lock().unwrap().clone()
    }

    pub(crate) fn gets_of(&self, path: &str) -> usize {
        self.requests().iter().filter(|(p, _)| p == path).count()
    }
}

pub(crate) fn record_path(sha: &str) -> String {
    format!("/archives/{sha}.json")
}

pub(crate) fn archive_path(sha: &str) -> String {
    format!("/archives/{sha}.tar.zst")
}

// ---- archives ----------------------------------------------------------------------------------------------------------------

/// A member of a test archive.
pub(crate) enum M {
    Dir(&'static str, u64),
    File(String, u32, Vec<u8>, u64),
    Symlink(&'static str, &'static str),
    Hard(&'static str, &'static str),
    /// A header the builder would refuse, made by hand: the type, the raw name bytes and the body.
    Raw(tar::EntryType, Vec<u8>, Vec<u8>),
    /// A header made byte by byte (issue 1188 dialect points): the type byte as the header carries it (`0`, NUL, `1`, `5`, `g`, ...), the
    /// name and the link name exactly as they go into the header (no library strips a slash), and the body.
    Bytes(u8, &'static [u8], &'static [u8], Vec<u8>),
}

pub(crate) fn file(path: &str, mode: u32, body: &[u8], mtime: u64) -> M {
    M::File(path.to_string(), mode, body.to_vec(), mtime)
}

pub(crate) fn tar_of(members: &[M]) -> Vec<u8> {
    let mut b = tar::Builder::new(Vec::new());
    b.mode(tar::HeaderMode::Complete);
    for m in members {
        let mut h = tar::Header::new_gnu();
        h.set_uid(4242);
        h.set_gid(4242);
        match m {
            M::Dir(p, mtime) => {
                h.set_entry_type(tar::EntryType::Directory);
                h.set_mode(0o700);
                h.set_mtime(*mtime);
                h.set_size(0);
                b.append_data(&mut h, p, std::io::empty()).unwrap();
            }
            M::File(p, mode, body, mtime) => {
                h.set_entry_type(tar::EntryType::Regular);
                h.set_mode(*mode);
                h.set_mtime(*mtime);
                h.set_size(body.len() as u64);
                b.append_data(&mut h, p, &body[..]).unwrap();
            }
            M::Symlink(p, target) => {
                h.set_entry_type(tar::EntryType::Symlink);
                h.set_mode(0o777);
                h.set_size(0);
                b.append_link(&mut h, p, target).unwrap();
            }
            M::Hard(p, target) => {
                h.set_entry_type(tar::EntryType::Link);
                h.set_mode(0o644);
                h.set_size(0);
                b.append_link(&mut h, p, target).unwrap();
            }
            M::Bytes(kind, name, link, body) => {
                h.set_mode(0o644);
                h.set_size(body.len() as u64);
                h.set_mtime(1_600_000_000);
                let old = h.as_old_mut();
                old.name.fill(0);
                old.name[..name.len()].copy_from_slice(name);
                old.linkname.fill(0);
                old.linkname[..link.len()].copy_from_slice(link);
                old.linkflag[0] = *kind;
                h.set_cksum();
                b.append(&h, &body[..]).unwrap();
            }
            M::Raw(kind, name, body) => {
                h.set_entry_type(*kind);
                h.set_mode(0o644);
                h.set_size(body.len() as u64);
                let slot = &mut h.as_old_mut().name;
                slot.fill(0);
                slot[..name.len()].copy_from_slice(name);
                h.set_cksum();
                b.append(&h, &body[..]).unwrap();
            }
        }
    }
    b.into_inner().unwrap()
}

pub(crate) fn zst(tar: &[u8]) -> Vec<u8> {
    zstd::encode_all(tar, 3).unwrap()
}

/// The record line of the contract, written as the fill script writes it (`json.dumps(record, sort_keys=True, separators=(",", ":"))` and a
/// newline), built by hand here so that it does not depend on the module's writer.
pub(crate) fn record_line(name: &str, bin: &[&str], zst: &[u8], c: Counts) -> String {
    let bin: Vec<String> = bin.iter().map(|b| format!("\"{b}\"")).collect();
    format!(
        "{{\"bin\":[{}],\"bytes\":{},\"files\":{},\"members\":{},\"name\":\"{name}\",\"schema\":1,\"sha256\":\"{}\",\"tarBytes\":{},\"unpackedBytes\":{}}}\n",
        bin.join(","),
        zst.len(),
        c.files,
        c.members,
        sha(zst),
        c.tar_bytes,
        c.unpacked_bytes
    )
}

/// A toolchain as the operator put it in the store.
#[derive(Clone)]
pub(crate) struct Toolchain {
    pub(crate) sha: String,
    pub(crate) zst: Vec<u8>,
    pub(crate) record: Vec<u8>,
    pub(crate) counts: Counts,
}

pub(crate) fn toolchain(
    name: &str,
    bin: &[&str],
    tar: &[u8],
    members: u64,
    files: u64,
    unpacked: u64,
) -> Toolchain {
    let zst = zst(tar);
    let counts = Counts {
        tar_bytes: tar.len() as u64,
        unpacked_bytes: unpacked,
        members,
        files,
    };
    Toolchain {
        sha: sha(&zst),
        record: record_line(name, bin, &zst, counts).into_bytes(),
        zst,
        counts,
    }
}

/// The same archive under another frame, with its record rewritten for the new bytes.
fn reframed(mut t: Toolchain, name: &str, zst: Vec<u8>) -> Toolchain {
    t.zst = zst;
    t.sha = sha(&t.zst);
    t.record = record_line(name, &[], &t.zst, t.counts).into_bytes();
    t
}

/// The tar of the contract's shared vector: six members, three files, 44 bytes unpacked.
fn six_member_tar() -> Vec<u8> {
    tar_of(&[
        M::Dir("bin/", 1_600_000_000),
        file("bin/tool", 0o755, b"#!/bin/sh\necho six\n\n", 1_600_000_010),
        M::Dir("lib/", 1_600_000_020),
        file("lib/a.txt", 0o644, b"hello world\n", 1_600_000_030),
        M::Hard("lib/b.txt", "lib/a.txt"),
        M::Symlink("bin/link", "tool"),
    ])
}

const TOOL: &[u8] = b"#!/bin/sh\necho toolchain-ran\n";
const TOOL_MTIME: u64 = 1_600_000_100;
const BIN_MTIME: u64 = 1_600_000_000;

fn long_name() -> String {
    format!("lib/{}/{}.txt", "d".repeat(60), "f".repeat(60))
}

/// The good toolchain: a directory, an executable file, a relative symlink, a hard link, a path over 100 bytes and kept times.
pub(crate) fn good() -> Toolchain {
    let tar = tar_of(&[
        M::Dir("bin/", BIN_MTIME),
        file("bin/tool", 0o755, TOOL, TOOL_MTIME),
        M::Dir("lib/", 1_600_000_200),
        file("lib/a.txt", 0o644, b"hello world\n", 1_600_000_300),
        M::Hard("lib/b.txt", "lib/a.txt"),
        M::Symlink("bin/link", "tool"),
        file(&long_name(), 0o600, b"long\n", 1_600_000_400),
    ]);
    toolchain(
        "demo",
        &["bin"],
        &tar,
        7,
        4,
        (TOOL.len() + 12 + 12 + 5) as u64,
    )
}

/// A toolchain of one file whose archive is the zstd of `tar`, with the counts of one 1-byte file.
pub(crate) fn with_tar(tar: Vec<u8>) -> Toolchain {
    toolchain("bad", &[], &tar, 1, 1, 1)
}

// ---- the run ------------------------------------------------------------------------------------------------------------------

pub(crate) fn settings(store: &Store) -> Settings {
    Settings {
        store: Some(store.url.clone()),
        stage: Some("direct".to_string()),
        ..Settings::default()
    }
}

pub(crate) fn opts_with(list: &'static str) -> Opts {
    Opts {
        repo_files: vec![(".ham/toolchains", list)],
        ..Opts::default()
    }
}

/// `.ham/toolchains` naming `shas` after a comment and a blank line (so the first digest is line 3), leaked for the `'static` text the rig takes.
pub(crate) fn list_of(shas: &[&str]) -> &'static str {
    let mut text = String::from("# the toolchains of this repository\n\n");
    for s in shas {
        text.push_str(s);
        text.push('\n');
    }
    Box::leak(text.into_boxed_str())
}

pub(crate) fn hook(s: Settings) -> Hooks {
    Hooks::new(vec![Arc::new(ToolchainsHook::new(s)) as Arc<dyn DirectHook>])
}

pub(crate) async fn run(d: &Direct, s: Settings) -> InvocationResponse {
    run_hooks(d, hook(s)).await
}

pub(crate) async fn run_hooks(d: &Direct, hooks: Hooks) -> InvocationResponse {
    let deps = Deps {
        hooks: Some(hooks),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await
}

pub(crate) fn home(d: &Direct) -> PathBuf {
    d.agent_data().join("home")
}

pub(crate) fn tc_dir(d: &Direct) -> PathBuf {
    home(d).join(toolchains::DIR_NAME)
}

pub(crate) fn env_of(d: &Direct, name: &str) -> Option<String> {
    d.engine_probe()
        .lines()
        .find_map(|l| l.strip_prefix(&format!("{name}=")))
        .map(str::to_string)
}

/// Nothing of agentd's own work folders is left: no staging folder, no downloaded file.
pub(crate) fn nothing_left(d: &Direct) {
    for dir in [toolchains::STAGE_DIR, toolchains::FILES_DIR] {
        let p = d.agent_data().join(dir);
        let left: Vec<_> = std::fs::read_dir(&p)
            .map(|r| r.flatten().map(|e| e.path()).collect())
            .unwrap_or_default();
        assert!(left.is_empty(), "left in {}: {left:?}", p.display());
    }
}

/// The run stopped before the engine started; the detail of the summary.
pub(crate) fn stopped(d: &Direct, resp: &InvocationResponse) -> String {
    assert_ne!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let s = d.summary();
    assert_eq!(s.outcome, DirectOutcome::StoppedSetupFailed, "{s:?}");
    assert!(d.prompts_received().is_empty(), "no model call");
    s.detail.unwrap_or_default()
}

/// Nothing was published and nothing is left: no tree, no variable, no event.
pub(crate) fn nothing_published(d: &Direct, sha: &str) {
    assert!(
        std::fs::symlink_metadata(tc_dir(d).join(sha)).is_err(),
        "a tree was published"
    );
    assert!(env_of(d, toolchains::ENV_DIR).is_none());
    assert!(d.aws.progress("toolchains").is_empty());
    nothing_left(d);
}

/// A run whose store holds `t` and refuses it; the detail, and the run for more checks.
pub(crate) async fn refused_archive(t: Toolchain) -> (String, Direct) {
    let store = Store::start().await;
    store.hold(&t);
    let d = Direct::start(opts_with(list_of(&[&t.sha]))).await;
    let resp = run(&d, settings(&store)).await;
    let detail = stopped(&d, &resp);
    nothing_published(&d, &t.sha);
    println!("refused: {detail}");
    (detail, d)
}

/// Commits what the test changed in the source repository and puts its bundle in the bucket again.
fn rebundle(d: &Direct, repo: &Path, message: &str) {
    common::git(repo, &["add", "-A"]);
    common::git(repo, &["commit", "-q", "-m", message]);
    let bundle = d.dir.join("repo.bundle");
    let _ = std::fs::remove_file(&bundle);
    common::git(
        repo,
        &["bundle", "create", "-q", bundle.to_str().unwrap(), "--all"],
    );
    d.aws
        .put(&keys::repo_bundle_key(RUN), std::fs::read(&bundle).unwrap());
}

// ---- the shared vectors -----------------------------------------------------------------------------------------------------

#[test]
fn i1188_the_record_line_of_the_shared_vector_is_byte_for_byte_the_contracts() {
    let want = "{\"bin\":[\"bin\"],\"bytes\":123,\"files\":3,\"members\":6,\"name\":\"demo\",\"schema\":1,\"sha256\":\"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\",\"tarBytes\":10240,\"unpackedBytes\":44}\n";
    let r = Record {
        name: "demo".into(),
        sha256: "a".repeat(64),
        bytes: 123,
        tar_bytes: 10240,
        unpacked_bytes: 44,
        members: 6,
        files: 3,
        bin: vec!["bin".into()],
    };
    assert_eq!(r.line(), want);
    assert_eq!(Record::parse(want.as_bytes(), &"a".repeat(64)).unwrap(), r);
}

#[test]
fn i1188_the_record_url_of_the_shared_vector_is_the_store_url_and_the_archives_key() {
    let store = "https://hamh-direct-toolchain-123456789012.s3.us-east-1.amazonaws.com";
    let a = "a".repeat(64);
    assert_eq!(
        toolchains::record_url(store, &a),
        format!("{store}/archives/{a}.json")
    );
    assert_eq!(
        toolchains::archive_url(store, &a),
        format!("{store}/archives/{a}.tar.zst")
    );
}

#[test]
fn i1188_the_six_member_tar_of_the_shared_vector_counts_six_members_three_files_and_44_bytes() {
    let tar = six_member_tar();
    let dir = common::scratch("i1188-six");
    let archive = dir.join("six.tar.zst");
    std::fs::write(&archive, zst(&tar)).unwrap();
    let want = Counts {
        tar_bytes: tar.len() as u64,
        unpacked_bytes: 44,
        members: 6,
        files: 3,
    };
    let stage = dir.join("stage");
    std::fs::create_dir(&stage).unwrap();
    let got = toolchains::unpack::unpack_file(
        &archive,
        &stage,
        &want,
        &AtomicBool::new(false),
        &AtomicU64::new(0),
    )
    .unwrap();
    assert_eq!(got, want);
    assert_eq!(
        std::fs::read(stage.join("lib/b.txt")).unwrap(),
        b"hello world\n"
    );
}

#[test]
fn i1188_a_record_must_match_the_contract_and_name_its_own_digest() {
    let counts = Counts {
        tar_bytes: 10240,
        unpacked_bytes: 44,
        members: 6,
        files: 3,
    };
    let good = record_line("demo", &["bin"], b"x", counts);
    let sha_x = sha(b"x");
    assert!(Record::parse(good.as_bytes(), &sha_x).is_ok());
    assert!(
        Record::parse(good.as_bytes(), &"a".repeat(64)).is_err(),
        "another digest"
    );
    for bad in [
        good.replace("\"schema\":1", "\"schema\":2"),
        good.replace("\"name\":\"demo\"", "\"name\":\"Demo\""),
        good.replace("\"bin\":[\"bin\"]", "\"bin\":[\"/bin\"]"),
        good.replace("\"bin\":[\"bin\"]", "\"bin\":[\"../bin\"]"),
        good.replace(",\"schema\":1", ",\"extra\":1,\"schema\":1"),
        good.replace("\"bytes\":1,", "\"bytes\":0,"),
        good.replace("\"files\":3", "\"files\":-3"),
        good.trim_end().to_string(),
        good.replace(':', ": "),
        format!("{good}{}", " ".repeat(17 * 1024)),
    ] {
        assert!(Record::parse(bad.as_bytes(), &sha_x).is_err(), "{bad}");
    }
}

// ---- the request ------------------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_repository_without_the_file_is_the_run_it_was() {
    let store = Store::start().await;
    let d = Direct::start(Opts::default()).await;
    let resp = run(&d, settings(&store)).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert!(
        store.requests().is_empty(),
        "nothing was asked of the store"
    );
    assert!(std::fs::symlink_metadata(tc_dir(&d)).is_err());
    assert!(env_of(&d, toolchains::ENV_DIR).is_none());
    assert!(d.aws.progress("toolchains").is_empty());
    assert!(
        !d.log.lines().iter().any(|l| l.contains("toolchain")),
        "{:?}",
        d.log.lines()
    );
    for made in [
        toolchains::PUBLISHED,
        toolchains::STAGE_DIR,
        toolchains::FILES_DIR,
    ] {
        assert!(!d.agent_data().join(made).exists(), "{made}");
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_file_with_no_digest_changes_nothing_even_without_a_store() {
    let d = Direct::start(opts_with("# nothing yet\n\n   \n")).await;
    let resp = run(&d, Settings::default()).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    assert!(std::fs::symlink_metadata(tc_dir(&d)).is_err());
    assert!(env_of(&d, toolchains::ENV_DIR).is_none());
    assert!(d.aws.progress("toolchains").is_empty());
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_symlink_at_the_path_is_refused() {
    let d = Direct::start(Opts::default()).await;
    let repo = d.dir.join("python-calc");
    std::fs::create_dir_all(repo.join(".ham")).unwrap();
    std::os::unix::fs::symlink("../README.md", repo.join(".ham/toolchains")).unwrap();
    rebundle(&d, &repo, "a symlink at .ham/toolchains");
    let resp = run(&d, Settings::default()).await;
    let detail = stopped(&d, &resp);
    assert!(
        detail.contains(".ham/toolchains") && detail.contains("symlink"),
        "{detail}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_tree_at_the_path_is_refused() {
    let d = Direct::start(Opts {
        repo_files: vec![(".ham/toolchains/inside", "x\n")],
        ..Opts::default()
    })
    .await;
    let resp = run(&d, Settings::default()).await;
    let detail = stopped(&d, &resp);
    assert!(
        detail.contains(".ham/toolchains") && detail.contains("not a file"),
        "{detail}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_submodule_at_the_path_is_refused() {
    let d = Direct::start(Opts::default()).await;
    let repo = d.dir.join("python-calc");
    let head = common::git(&repo, &["rev-parse", "HEAD"]);
    common::git(
        &repo,
        &[
            "update-index",
            "--add",
            "--cacheinfo",
            &format!("160000,{head},.ham/toolchains"),
        ],
    );
    common::git(
        &repo,
        &["commit", "-q", "-m", "a submodule at .ham/toolchains"],
    );
    let bundle = d.dir.join("repo.bundle");
    let _ = std::fs::remove_file(&bundle);
    common::git(
        &repo,
        &["bundle", "create", "-q", bundle.to_str().unwrap(), "--all"],
    );
    d.aws
        .put(&keys::repo_bundle_key(RUN), std::fs::read(&bundle).unwrap());
    let resp = run(&d, Settings::default()).await;
    let detail = stopped(&d, &resp);
    assert!(
        detail.contains(".ham/toolchains") && detail.contains("not a file"),
        "{detail}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_file_over_4096_bytes_is_refused() {
    let big: &'static str = Box::leak(format!("# {}\n", "x".repeat(4100)).into_boxed_str());
    let d = Direct::start(opts_with(big)).await;
    let resp = run(&d, Settings::default()).await;
    let detail = stopped(&d, &resp);
    assert!(detail.contains("4096"), "{detail}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_line_that_is_no_digest_is_refused_by_its_number_without_its_text() {
    let d = Direct::start(opts_with("# toolchains\n\nlean-4.21-SECRET-WORD\n")).await;
    let resp = run(&d, Settings::default()).await;
    let detail = stopped(&d, &resp);
    assert!(detail.contains("line 3"), "{detail}");
    assert!(!detail.contains("SECRET-WORD"), "the line's text: {detail}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_five_digests_are_refused() {
    let shas: Vec<String> = (b'a'..=b'e')
        .map(|c| (c as char).to_string().repeat(64))
        .collect();
    let refs: Vec<&str> = shas.iter().map(String::as_str).collect();
    let d = Direct::start(opts_with(list_of(&refs))).await;
    let resp = run(&d, Settings::default()).await;
    let detail = stopped(&d, &resp);
    assert!(detail.contains("at most 4"), "{detail}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_repeated_digest_is_refused() {
    let a = "a".repeat(64);
    let d = Direct::start(opts_with(list_of(&[&a, &"b".repeat(64), &a]))).await;
    let resp = run(&d, Settings::default()).await;
    let detail = stopped(&d, &resp);
    assert!(
        detail.contains("line 5") && detail.contains("line 3"),
        "{detail}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_stage_without_a_store_ends_the_run_with_the_count_and_what_to_do() {
    let a = "a".repeat(64);
    let d = Direct::start(opts_with(list_of(&[&a]))).await;
    let resp = run(
        &d,
        Settings {
            store: Some("   ".into()),
            ..Settings::default()
        },
    )
    .await;
    let detail = stopped(&d, &resp);
    assert!(
        detail.contains(
            "the repository's .ham/toolchains names 1 toolchain(s) and this stage has no toolchain store; update the stage (./setup.sh --update) or remove the file"
        ),
        "{detail}"
    );
}

// ---- the store's answers ------------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_record_the_store_does_not_hold_names_the_fill_command() {
    let store = Store::start().await;
    let a = "a".repeat(64);
    let d = Direct::start(opts_with(list_of(&[&a]))).await;
    let resp = run(&d, settings(&store)).await;
    let detail = stopped(&d, &resp);
    assert!(
        detail.contains(&format!(
            "the toolchain {} that .ham/toolchains names is not in this stage's toolchain store; an operator adds it with scripts/toolchain-store.sh fill --stage direct --archive <file> --name <name>, or remove the line",
            &a[..12]
        )),
        "{detail}"
    );
    assert_eq!(store.gets_of(&record_path(&a)), 1, "no try after a 404");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_403_names_the_status_and_the_check_command_and_is_not_tried_again() {
    let store = Store::start().await;
    let a = "a".repeat(64);
    store.answer(&record_path(&a), vec![Answer::status(403)]);
    let d = Direct::start(opts_with(list_of(&[&a]))).await;
    let resp = run(&d, settings(&store)).await;
    let detail = stopped(&d, &resp);
    assert!(detail.contains("403"), "{detail}");
    assert!(
        detail.contains("ask the operator to run scripts/toolchain-store.sh check --stage direct"),
        "{detail}"
    );
    assert_eq!(store.gets_of(&record_path(&a)), 1);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_malformed_record_is_refused_before_any_archive_is_asked_for() {
    let store = Store::start().await;
    let t = good();
    store.hold(&t);
    store.answer(
        &record_path(&t.sha),
        vec![Answer::ok(b"{\"schema\":1}\n".to_vec())],
    );
    let d = Direct::start(opts_with(list_of(&[&t.sha]))).await;
    let resp = run(&d, settings(&store)).await;
    let detail = stopped(&d, &resp);
    assert!(
        detail.contains(&t.sha[..12]) && detail.contains("record"),
        "{detail}"
    );
    assert_eq!(
        store.gets_of(&archive_path(&t.sha)),
        0,
        "an archive was asked for"
    );
    nothing_published(&d, &t.sha);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_record_that_names_another_digest_is_refused() {
    let store = Store::start().await;
    let t = good();
    let other = toolchain("other", &[], &six_member_tar(), 6, 3, 44);
    store.hold(&t);
    store.answer(&record_path(&t.sha), vec![Answer::ok(other.record.clone())]);
    let d = Direct::start(opts_with(list_of(&[&t.sha]))).await;
    let resp = run(&d, settings(&store)).await;
    let detail = stopped(&d, &resp);
    assert!(detail.contains(&t.sha[..12]), "{detail}");
    assert_eq!(store.gets_of(&archive_path(&t.sha)), 0);
    assert_eq!(store.gets_of(&archive_path(&other.sha)), 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_record_whose_archive_the_store_does_not_hold_names_the_check_command() {
    let store = Store::start().await;
    let t = good();
    store.answer(&record_path(&t.sha), vec![Answer::ok(t.record.clone())]);
    let d = Direct::start(opts_with(list_of(&[&t.sha]))).await;
    let resp = run(&d, settings(&store)).await;
    let detail = stopped(&d, &resp);
    assert!(
        detail.contains(&format!(
            "the store's record for {} names an archive the store does not hold; ask the operator to run scripts/toolchain-store.sh check --stage direct",
            &t.sha[..12]
        )),
        "{detail}"
    );
    nothing_published(&d, &t.sha);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_toolchain_that_does_not_fit_stops_before_any_download_with_the_numbers() {
    let store = Store::start().await;
    let t = good();
    store.hold(&t);
    let d = Direct::start(Opts {
        edit_cfg: Some(Box::new(|c: &mut agentd::config::Config| {
            c.direct.disk_low_mb = agentd::direct::disk::MAX_MB;
        })),
        ..opts_with(list_of(&[&t.sha]))
    })
    .await;
    let resp = run(&d, settings(&store)).await;
    let detail = stopped(&d, &resp);
    assert!(
        detail.ends_with("start the run with --compute instances for a larger disk"),
        "{detail}"
    );
    assert!(
        detail.contains(&t.zst.len().to_string()),
        "the archive's bytes: {detail}"
    );
    assert!(
        detail.contains(&t.counts.unpacked_bytes.to_string()),
        "the unpacked bytes: {detail}"
    );
    assert!(detail.contains("bytes free"), "{detail}");
    assert!(
        detail.contains(&agentd::direct::disk::MAX_MB.to_string()),
        "{detail}"
    );
    assert_eq!(store.gets_of(&archive_path(&t.sha)), 0, "no download");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_an_archive_of_another_sha256_is_refused_and_never_unpacked() {
    let store = Store::start().await;
    let t = good();
    store.hold(&t);
    let mut other = t.zst.clone();
    let last = other.len() - 1;
    other[last] ^= 0x55;
    store.answer(&archive_path(&t.sha), vec![Answer::ok(other)]);
    let d = Direct::start(opts_with(list_of(&[&t.sha]))).await;
    let unpacks = toolchains::unpacks_started();
    let resp = run(&d, settings(&store)).await;
    let detail = stopped(&d, &resp);
    assert!(
        detail.contains(&format!(
            "the toolchain {} from the store does not match its SHA-256; nothing was unpacked",
            &t.sha[..12]
        )),
        "{detail}"
    );
    assert_eq!(toolchains::unpacks_started(), unpacks, "the extractor ran");
    nothing_published(&d, &t.sha);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_an_archive_of_another_size_is_refused_and_never_unpacked() {
    let store = Store::start().await;
    let t = good();
    store.hold(&t);
    store.answer(
        &archive_path(&t.sha),
        vec![Answer::ok(t.zst[..t.zst.len() - 3].to_vec())],
    );
    let d = Direct::start(opts_with(list_of(&[&t.sha]))).await;
    let unpacks = toolchains::unpacks_started();
    let resp = run(&d, settings(&store)).await;
    let detail = stopped(&d, &resp);
    assert!(
        detail.contains("does not match its SHA-256; nothing was unpacked"),
        "{detail}"
    );
    assert_eq!(toolchains::unpacks_started(), unpacks, "the extractor ran");
    nothing_published(&d, &t.sha);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_503_is_tried_again_and_the_200_after_it_is_used() {
    let store = Store::start().await;
    let t = good();
    store.hold(&t);
    store.answer(
        &record_path(&t.sha),
        vec![Answer::status(503), Answer::ok(t.record.clone())],
    );
    let d = Direct::start(opts_with(list_of(&[&t.sha]))).await;
    let resp = run(&d, settings(&store)).await;
    assert_eq!(
        resp.outcome,
        TurnOutcome::Completed,
        "{resp:?} {:?}",
        d.summary().detail
    );
    assert_eq!(store.gets_of(&record_path(&t.sha)), 2);
    assert!(tc_dir(&d).join(&t.sha).join("bin/tool").is_file());
}

/// Issue 1525: S3 says a throttle with a 503; the store's operator can do nothing about it.
#[tokio::test(flavor = "multi_thread")]
async fn i1525_a_store_that_stays_throttled_says_so_and_sends_nobody_to_the_operator() {
    let store = Store::start().await;
    let t = good();
    store.hold(&t);
    store.answer(&record_path(&t.sha), vec![Answer::status(503)]);
    let d = Direct::start(opts_with(list_of(&[&t.sha]))).await;
    let resp = run(&d, settings(&store)).await;
    let detail = stopped(&d, &resp);
    assert!(
        detail.contains("the toolchain store asked to slow down") && !detail.contains("operator"),
        "{detail}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_redirect_is_not_followed() {
    let store = Store::start().await;
    let t = good();
    store.hold(&t);
    let elsewhere = format!("{}/elsewhere.json", store.url);
    store.answer(
        &record_path(&t.sha),
        vec![Answer {
            headers: vec![("Location".into(), elsewhere)],
            ..Answer::status(302)
        }],
    );
    let d = Direct::start(opts_with(list_of(&[&t.sha]))).await;
    let resp = run(&d, settings(&store)).await;
    let detail = stopped(&d, &resp);
    assert!(detail.contains("302"), "{detail}");
    assert_eq!(
        store.gets_of("/elsewhere.json"),
        0,
        "the redirect was followed"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_no_credential_and_no_cookie_is_sent_to_the_store() {
    let store = Store::start().await;
    let t = good();
    store.hold(&t);
    let d = Direct::start(opts_with(list_of(&[&t.sha]))).await;
    let resp = run(&d, settings(&store)).await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let requests = store.requests();
    assert_eq!(requests.len(), 2, "{requests:?}");
    for (_, head) in &requests {
        assert!(head[0].starts_with("GET "), "{head:?}");
        for line in &head[1..] {
            let name = line.split(':').next().unwrap().to_ascii_lowercase();
            assert!(
                ![
                    "authorization",
                    "cookie",
                    "x-amz-security-token",
                    "x-amz-date"
                ]
                .contains(&name.as_str()),
                "{line}"
            );
        }
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_transfer_that_moves_no_byte_ends_with_the_toolchain_and_the_seconds() {
    let store = Store::start().await;
    let t = good();
    store.hold(&t);
    store.answer(
        &archive_path(&t.sha),
        vec![Answer {
            stall_after: Some(10),
            ..Answer::ok(t.zst.clone())
        }],
    );
    let d = Direct::start(opts_with(list_of(&[&t.sha]))).await;
    let resp = run(
        &d,
        Settings {
            stall: Duration::from_secs(1),
            ..settings(&store)
        },
    )
    .await;
    let detail = stopped(&d, &resp);
    assert!(
        detail.contains(&t.sha[..12]) && detail.contains("no byte for 1 s"),
        "{detail}"
    );
    assert_eq!(
        store.gets_of(&archive_path(&t.sha)),
        1,
        "a stall is not tried again"
    );
    nothing_published(&d, &t.sha);
}

// ---- a good toolchain ----------------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_good_toolchain_is_unpacked_for_the_engine_and_its_bin_ends_the_path() {
    let store = Store::start().await;
    let t = good();
    store.hold(&t);
    let d = Direct::start(opts_with(list_of(&[&t.sha]))).await;
    let resp = run(&d, settings(&store)).await;
    assert_eq!(
        resp.outcome,
        TurnOutcome::Completed,
        "{resp:?} {:?}",
        d.summary().detail
    );
    assert_eq!(d.prompts_received(), [PROMPT.to_string()]);
    let dir = tc_dir(&d);
    let root = dir.join(&t.sha);
    // The members and their modes.
    let tool = root.join("bin/tool");
    let m = std::fs::metadata(&tool).unwrap();
    assert_eq!(m.permissions().mode() & 0o7777, 0o755);
    assert_eq!(m.mtime(), TOOL_MTIME as i64, "the file's time is kept");
    assert_ne!(m.uid(), 4242, "the owner is never the archive's");
    let mode_of = |p: PathBuf| std::fs::metadata(p).unwrap().permissions().mode() & 0o7777;
    assert_eq!(mode_of(root.join("lib/a.txt")), 0o644);
    assert_eq!(mode_of(root.join(long_name())), 0o644);
    assert_eq!(std::fs::read(root.join(long_name())).unwrap(), b"long\n");
    let (a, b) = (
        std::fs::metadata(root.join("lib/a.txt")).unwrap(),
        std::fs::metadata(root.join("lib/b.txt")).unwrap(),
    );
    assert_ne!(a.ino(), b.ino(), "a hard link is made as a copy");
    assert_eq!(
        std::fs::read(root.join("lib/b.txt")).unwrap(),
        b"hello world\n"
    );
    assert_eq!(
        std::fs::read_link(root.join("bin/link")).unwrap(),
        PathBuf::from("tool")
    );
    let bin = std::fs::metadata(root.join("bin")).unwrap();
    assert_eq!(bin.permissions().mode() & 0o7777, 0o755);
    assert_eq!(
        bin.mtime(),
        BIN_MTIME as i64,
        "the directory's time is set after its symlink"
    );
    // What the engine got.
    assert_eq!(
        env_of(&d, toolchains::ENV_DIR).unwrap(),
        dir.display().to_string()
    );
    let path = env_of(&d, "PATH").unwrap();
    let bin_dir = root.join("bin").display().to_string();
    assert!(path.ends_with(&format!(":{bin_dir}")), "{path}");
    let engine_path = std::env::join_paths(&d.app.cfg.engine_path).unwrap();
    assert!(path.starts_with(engine_path.to_str().unwrap()), "{path}");
    let index = std::fs::read_to_string(dir.join("INDEX.md")).unwrap();
    for want in [
        "demo",
        t.sha.as_str(),
        root.to_str().unwrap(),
        bin_dir.as_str(),
    ] {
        assert!(index.contains(want), "{want}: {index}");
    }
    // The executable runs through the engine's PATH.
    let out = std::process::Command::new("tool")
        .env_clear()
        .env("PATH", &path)
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&out.stdout), "toolchain-ran\n");
    // The event and the log line.
    let ev = d.aws.progress("toolchains");
    assert_eq!(ev.len(), 1, "{ev:?}");
    let v = &ev[0].1;
    assert_eq!(v["count"], 1);
    assert_eq!(v["bytes"], t.zst.len());
    assert_eq!(v["unpackedBytes"], t.counts.unpacked_bytes);
    assert_eq!(v["names"], serde_json::json!(["demo"]));
    assert_eq!(v["sha12s"], serde_json::json!([&t.sha[..12]]));
    assert!(v["seconds"].is_number(), "{v}");
    let lines: Vec<String> = d
        .log
        .lines()
        .into_iter()
        .filter(|l| l.contains("direct toolchains"))
        .collect();
    assert_eq!(lines.len(), 1, "{lines:?}");
    nothing_left(&d);
    let rec = std::fs::metadata(d.agent_data().join(toolchains::PUBLISHED)).unwrap();
    assert_eq!(rec.permissions().mode() & 0o777, 0o600);
    println!(
        "TOOLCHAINS TRIGGER PRESENT: one toolchain fetched, checked, unpacked and on the engine's PATH"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_two_toolchains_put_their_bin_directories_at_the_end_in_file_order() {
    let store = Store::start().await;
    let first = good();
    let second = toolchain("six", &["bin", "lib"], &six_member_tar(), 6, 3, 44);
    store.hold(&first);
    store.hold(&second);
    let d = Direct::start(opts_with(list_of(&[&second.sha, &first.sha]))).await;
    let resp = run(&d, settings(&store)).await;
    assert_eq!(
        resp.outcome,
        TurnOutcome::Completed,
        "{resp:?} {:?}",
        d.summary().detail
    );
    let dir = tc_dir(&d);
    let tail = [
        dir.join(&second.sha).join("bin"),
        dir.join(&second.sha).join("lib"),
        dir.join(&first.sha).join("bin"),
    ]
    .iter()
    .map(|p| p.display().to_string())
    .collect::<Vec<_>>()
    .join(":");
    let path = env_of(&d, "PATH").unwrap();
    assert!(path.ends_with(&format!(":{tail}")), "{path}");
    let v = &d.aws.progress("toolchains")[0].1;
    assert_eq!(v["count"], 2);
    assert_eq!(v["names"], serde_json::json!(["six", "demo"]));
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_the_owner_change_walks_the_tree_without_following_a_link() {
    // A change to another user needs root: NOT RUN in a session that runs as 65534. The same walk to this process's own ids runs here.
    let dir = common::scratch("i1188-owner");
    let root = dir.join("tree");
    std::fs::create_dir_all(root.join("a/b")).unwrap();
    std::fs::write(root.join("a/b/f"), "x").unwrap();
    let outside = dir.join("outside");
    std::fs::write(&outside, "o").unwrap();
    std::os::unix::fs::symlink(&outside, root.join("a/link")).unwrap();
    let (uid, gid) = (
        rustix::process::getuid().as_raw(),
        rustix::process::getgid().as_raw(),
    );
    // A session whose user has no mapping in its user namespace (uid 65534 in a ham session) cannot change an owner at all, not even to
    // its own ids: the kernel answers EINVAL. The walk is then not run here.
    if let Err(e) = rustix::fs::chown(
        &root,
        Some(rustix::fs::Uid::from_raw(uid)),
        Some(rustix::fs::Gid::from_raw(gid)),
    ) {
        eprintln!(
            "NOT RUN: the owner change: this session cannot change an owner, not even to its own ids (uid {uid}: {e}); the lead's live run proves it"
        );
        return;
    }
    let changed = toolchains::unpack::give_tree(&root, (uid, gid)).unwrap();
    assert_eq!(changed, 5, "the root, a, b, f and the link itself");
    assert_eq!(std::fs::metadata(root.join("a/b/f")).unwrap().uid(), uid);
    assert!(
        std::fs::symlink_metadata(root.join("a/link"))
            .unwrap()
            .file_type()
            .is_symlink()
    );
    if rustix::process::geteuid().as_raw() != 0 {
        eprintln!(
            "NOT RUN: the owner change to the engine's user needs root (this session runs as uid {uid}); the lead's live run proves it"
        );
    }
}

// ---- twice on one machine, planted folders ------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_second_invocation_on_one_machine_keeps_the_published_tree_and_reads_no_uncommitted_edit()
 {
    let store = Store::start().await;
    let t = good();
    store.hold(&t);
    let d = Direct::start(opts_with(list_of(&[&t.sha]))).await;
    let deps = Deps {
        hooks: Some(hook(settings(&store))),
        ..Deps::default()
    };
    let first = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    assert_eq!(first.outcome, TurnOutcome::Completed, "{first:?}");
    let tool = tc_dir(&d).join(&t.sha).join("bin/tool");
    let before = std::fs::metadata(&tool).unwrap();
    // An uncommitted edit names a toolchain the store does not hold: it is never read.
    let edited = "f".repeat(64);
    std::fs::write(d.worktree().join(".ham/toolchains"), format!("{edited}\n")).unwrap();
    let second = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    assert_eq!(
        second.stop_reason.as_deref(),
        Some("end_turn"),
        "the second invocation did not run its engine: {second:?} {:?}",
        d.log.lines()
    );
    assert_eq!(
        store.gets_of(&archive_path(&t.sha)),
        1,
        "the kept tree was fetched again"
    );
    assert_eq!(
        store.gets_of(&record_path(&edited)),
        0,
        "an uncommitted edit was read"
    );
    let after = std::fs::metadata(&tool).unwrap();
    assert_eq!(before.ino(), after.ino(), "the tree was replaced");
    assert_eq!(
        env_of(&d, toolchains::ENV_DIR).unwrap(),
        tc_dir(&d).display().to_string()
    );
    let bin = tc_dir(&d).join(&t.sha).join("bin");
    assert!(
        env_of(&d, "PATH")
            .unwrap()
            .ends_with(&format!(":{}", bin.display())),
        "{:?}",
        env_of(&d, "PATH")
    );
    assert!(tc_dir(&d).join("INDEX.md").is_file());
    nothing_left(&d);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_toolchain_tree_that_agentd_did_not_publish_is_refused_and_left_alone() {
    let store = Store::start().await;
    let t = good();
    store.hold(&t);
    let d = Direct::start(opts_with(list_of(&[&t.sha]))).await;
    std::fs::create_dir_all(tc_dir(&d).join(&t.sha)).unwrap();
    std::fs::write(tc_dir(&d).join(&t.sha).join("planted"), "p").unwrap();
    let resp = run(&d, settings(&store)).await;
    let detail = stopped(&d, &resp);
    assert!(detail.contains(toolchains::DIR_NAME), "{detail}");
    assert!(
        tc_dir(&d).join(&t.sha).join("planted").is_file(),
        "a tree that was there was touched"
    );
    nothing_left(&d);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_link_planted_at_the_toolchains_folder_sends_no_write_elsewhere() {
    let store = Store::start().await;
    let t = good();
    store.hold(&t);
    let d = Direct::start(opts_with(list_of(&[&t.sha]))).await;
    let elsewhere = d.dir.join("elsewhere");
    std::fs::create_dir_all(&elsewhere).unwrap();
    std::fs::create_dir_all(home(&d)).unwrap();
    std::os::unix::fs::symlink(&elsewhere, tc_dir(&d)).unwrap();
    let resp = run(&d, settings(&store)).await;
    let detail = stopped(&d, &resp);
    assert!(detail.contains(toolchains::DIR_NAME), "{detail}");
    assert_eq!(
        std::fs::read_dir(&elsewhere).unwrap().count(),
        0,
        "a write went through the link"
    );
    nothing_left(&d);
}

// ---- a later slice ------------------------------------------------------------------------------------------------------------

async fn second_slice_over(at_base: &str, later: &str) -> (Direct, Vec<u8>) {
    let mut d = Direct::start(opts_with(list_of(&[at_base]))).await;
    let repo = d.dir.join("python-calc");
    let base = common::git(&repo, &["rev-parse", "HEAD"]);
    std::fs::write(repo.join(".ham/toolchains"), format!("{later}\n")).unwrap();
    std::fs::write(repo.join("src/more.py"), "x = 1\n").unwrap();
    common::git(&repo, &["add", "-A"]);
    common::git(&repo, &["commit", "-q", "-m", "the work of slice 1"]);
    let head = common::git(&repo, &["rev-parse", "HEAD"]);
    let bundle = d.dir.join("slice1.bundle");
    common::git(
        &repo,
        &["bundle", "create", "-q", bundle.to_str().unwrap(), "--all"],
    );
    let bytes = std::fs::read(&bundle).unwrap();
    d.aws.put(&keys::bundle_key_t(RUN, 1), bytes.clone());
    d.req.turn = 2;
    d.req.runtime_session_id = format!("{RUN}-direct-g00000002");
    d.req.repo = RepoSource::S3Bundle {
        uri: keys::uri(BUCKET, &keys::bundle_key_t(RUN, 1)),
    };
    d.req.slice = Some(DirectSlice {
        last: true,
        base_sha: Some(base),
        restore_head: Some(head),
        sessions_before: Some(1),
        brief: None,
        secret_findings: Vec::new(),
        secret_findings_left_out: 0,
        report_only: false,
        report_session_ok: false,
    });
    (d, bytes)
}

fn summary_t2(d: &Direct) -> harness_protocol::direct::DirectSummary {
    serde_json::from_slice(&d.aws.get(&keys::summary_key_t(RUN, 2)).unwrap()).unwrap()
}

pub(crate) fn detail_t2(d: &Direct) -> String {
    match d.aws.get(&keys::summary_key_t(RUN, 2)) {
        Some(bytes) => format!(
            "{:?}",
            serde_json::from_slice::<harness_protocol::direct::DirectSummary>(&bytes)
                .map(|s| s.detail)
        ),
        None => format!(
            "no summary of slice 2 was stored; the log: {:?}",
            d.log.lines()
        ),
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_later_slice_reads_the_list_at_the_runs_original_base() {
    a_later_slice_reads_the_list_at_the_runs_original_base().await;
}

/// The scenario of [`i1188_a_later_slice_reads_the_list_at_the_runs_original_base`], which issue 1295 also runs where most ports are closed.
pub(crate) async fn a_later_slice_reads_the_list_at_the_runs_original_base() {
    let store = Store::start().await;
    let t = good();
    store.hold(&t);
    let edited = "e".repeat(64);
    let (d, _) = second_slice_over(&t.sha, &edited).await;
    let resp = run(&d, settings(&store)).await;
    assert_eq!(
        resp.outcome,
        TurnOutcome::Completed,
        "{resp:?} {}",
        detail_t2(&d)
    );
    assert_eq!(store.gets_of(&record_path(&t.sha)), 1);
    assert_eq!(
        store.gets_of(&record_path(&edited)),
        0,
        "the edit of slice 1 was read"
    );
    assert!(tc_dir(&d).join(&t.sha).join("bin/tool").is_file());
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_later_slice_that_fails_keeps_the_earlier_slices_work_as_it_is() {
    let store = Store::start().await;
    let missing = "c".repeat(64);
    let (d, bundle) = second_slice_over(&missing, &missing).await;
    let resp = run(&d, settings(&store)).await;
    assert_ne!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let s = summary_t2(&d);
    assert_eq!(s.outcome, DirectOutcome::StoppedSetupFailed, "{s:?}");
    assert!(
        s.detail
            .clone()
            .unwrap_or_default()
            .contains("is not in this stage's toolchain store"),
        "{s:?}"
    );
    assert!(d.prompts_received().is_empty());
    assert_eq!(
        d.aws.get(&keys::bundle_key_t(RUN, 1)).as_deref(),
        Some(bundle.as_slice()),
        "the earlier slice's bundle is as it was"
    );
    let restored = d.req.slice.as_ref().unwrap().restore_head.clone();
    if let Some(head) = s.git.head_sha {
        assert_eq!(Some(head), restored, "the work moved");
    }
    assert!(
        d.worktree().join("src/more.py").is_file(),
        "the earlier slice's file is there"
    );
}

// ---- the startup limit ------------------------------------------------------------------------------------------------------------

/// A module that takes its time in `on_startup`.
struct Slow(Duration);

impl DirectHook for Slow {
    fn name(&self) -> &'static str {
        "slow"
    }
    fn on_startup<'a, 'b: 'a>(
        &'a self,
        _ctx: &'a mut StartupCtx<'b>,
    ) -> BoxFuture<'a, Result<(), String>> {
        let pause = self.0;
        Box::pin(async move {
            tokio::time::sleep(pause).await;
            Ok(())
        })
    }
}

fn short_limits() -> Limits {
    Limits {
        startup: Duration::from_millis(50),
        ..Limits::default()
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_toolchains_setup_past_the_shared_startup_limit_still_completes() {
    let store = Store::start().await;
    let t = good();
    store.hold(&t);
    store.answer(
        &record_path(&t.sha),
        vec![Answer {
            delay: Duration::from_millis(400),
            ..Answer::ok(t.record.clone())
        }],
    );
    let d = Direct::start(opts_with(list_of(&[&t.sha]))).await;
    let resp = run_hooks(&d, hook(settings(&store)).with_limits(short_limits())).await;
    assert_eq!(
        resp.outcome,
        TurnOutcome::Completed,
        "{resp:?} {:?}",
        d.summary().detail
    );
    assert!(tc_dir(&d).join(&t.sha).join("bin/tool").is_file());
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_another_slow_module_is_still_cut_at_the_shared_startup_limit() {
    let d = Direct::start(Opts::default()).await;
    let hooks = Hooks::new(vec![
        Arc::new(Slow(Duration::from_millis(400))) as Arc<dyn DirectHook>
    ])
    .with_limits(short_limits());
    let resp = run_hooks(&d, hooks).await;
    let detail = stopped(&d, &resp);
    assert!(detail.contains("module slow no answer within"), "{detail}");
}

#[test]
fn i1188_the_toolchains_hook_asks_for_a_startup_limit_of_its_own() {
    let h = ToolchainsHook::new(Settings::default());
    let shared = Limits::default().startup;
    assert!(
        h.startup_limit(shared) > shared,
        "{:?}",
        h.startup_limit(shared)
    );
    assert_eq!(
        Slow(Duration::ZERO).startup_limit(shared),
        shared,
        "every other module keeps 60 s"
    );
}

// ---- the dialect --------------------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn i1188_an_absolute_path_is_refused() {
    let (detail, _) = refused_archive(with_tar(tar_of(&[M::Raw(
        tar::EntryType::Regular,
        b"/etc/passwd-of-the-archive".to_vec(),
        b"x".to_vec(),
    )])))
    .await;
    assert!(detail.contains("path"), "{detail}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_dot_dot_segment_is_refused() {
    let (detail, _) = refused_archive(with_tar(tar_of(&[M::Raw(
        tar::EntryType::Regular,
        b"bin/../../escape".to_vec(),
        b"x".to_vec(),
    )])))
    .await;
    assert!(detail.contains("path"), "{detail}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_path_below_a_symlink_is_refused() {
    // The record counts what the archive holds, as the fill writes it: a refusal of the counts would come first.
    let tar = tar_of(&[
        M::Dir("real/", 1),
        M::Symlink("lnk", "real"),
        file("lnk/x", 0o644, b"x", 1),
    ]);
    let (detail, _) = refused_archive(toolchain("bad", &[], &tar, 3, 1, 1)).await;
    assert!(detail.contains("symlink"), "{detail}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_symlink_that_leaves_the_root_is_refused() {
    let tar = tar_of(&[M::Dir("bin/", 1), M::Symlink("bin/out", "../../outside")]);
    let (detail, d) = refused_archive(toolchain("bad", &[], &tar, 2, 0, 0)).await;
    assert!(detail.contains("symlink"), "{detail}");
    assert!(!home(&d).join("outside").exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_chain_of_symlinks_that_leaves_the_root_is_refused() {
    // `d/l2` names `d` itself and stays inside; `d/l1` reads as inside by its text and leaves the root through `d/l2`.
    let tar = tar_of(&[
        M::Dir("d/", 1),
        M::Symlink("d/l2", "."),
        M::Symlink("d/l1", "l2/../../x"),
        file("x", 0o644, b"x", 1),
    ]);
    let (detail, _) = refused_archive(toolchain("bad", &[], &tar, 4, 1, 1)).await;
    assert!(detail.contains("symlink"), "{detail}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_dangling_symlink_is_refused() {
    let tar = tar_of(&[M::Dir("bin/", 1), M::Symlink("bin/gone", "nothing")]);
    let (detail, _) = refused_archive(toolchain("bad", &[], &tar, 2, 0, 0)).await;
    assert!(detail.contains("symlink"), "{detail}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_device_is_refused() {
    let (detail, _) = refused_archive(with_tar(tar_of(&[M::Raw(
        tar::EntryType::Char,
        b"dev-null".to_vec(),
        Vec::new(),
    )])))
    .await;
    assert!(detail.contains("kind"), "{detail}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_fifo_is_refused() {
    let (detail, _) = refused_archive(with_tar(tar_of(&[M::Raw(
        tar::EntryType::Fifo,
        b"pipe".to_vec(),
        Vec::new(),
    )])))
    .await;
    assert!(detail.contains("kind"), "{detail}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_sparse_member_is_refused() {
    let (detail, _) = refused_archive(with_tar(tar_of(&[M::Raw(
        tar::EntryType::GNUSparse,
        b"sparse.bin".to_vec(),
        Vec::new(),
    )])))
    .await;
    assert!(detail.contains("kind"), "{detail}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_path_seen_before_is_refused() {
    let tar = tar_of(&[
        file("a.txt", 0o644, b"one", 1),
        file("a.txt", 0o644, b"two", 1),
    ]);
    let (detail, _) = refused_archive(toolchain("dup", &[], &tar, 2, 2, 6)).await;
    assert!(detail.contains("more than once"), "{detail}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_window_of_two_to_the_28_is_refused() {
    let tar = tar_of(&[file("a.txt", 0o644, b"one", 1)]);
    let mut enc = zstd::stream::write::Encoder::new(Vec::new(), 3).unwrap();
    enc.window_log(28).unwrap();
    enc.write_all(&tar).unwrap();
    let z = enc.finish().unwrap();
    let (detail, _) =
        refused_archive(reframed(toolchain("wide", &[], &tar, 1, 1, 3), "wide", z)).await;
    assert!(detail.contains("zstd"), "{detail}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_bytes_after_the_last_frame_are_refused() {
    let tar = tar_of(&[file("a.txt", 0o644, b"one", 1)]);
    let mut z = zst(&tar);
    z.extend_from_slice(b"trailing bytes");
    let (detail, _) =
        refused_archive(reframed(toolchain("tail", &[], &tar, 1, 1, 3), "tail", z)).await;
    assert!(detail.contains("zstd"), "{detail}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_non_zero_bytes_after_the_tar_end_are_refused() {
    let mut tar = tar_of(&[file("a.txt", 0o644, b"one", 1)]);
    tar.extend_from_slice(&[0u8; 100]);
    tar.push(b'x');
    let (detail, _) = refused_archive(toolchain("after", &[], &tar, 1, 1, 3)).await;
    assert!(detail.contains("after the end"), "{detail}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_counts_that_differ_from_the_record_are_refused() {
    let tar = tar_of(&[
        file("a.txt", 0o644, b"one", 1),
        file("b.txt", 0o644, b"two", 1),
    ]);
    // The record says three members; the archive holds two.
    let (detail, _) = refused_archive(toolchain("count", &[], &tar, 3, 2, 6)).await;
    assert!(detail.contains("members"), "{detail}");
}

// ---- the dialect points the lead settled for the fill and the unpack (the root entry, raw names, PAX global headers) ----------------

/// One PAX record: `<len> <key>=<value>\n`, where the length counts the whole record, its own digits included.
pub(crate) fn pax_record(key: &str, value: &str) -> Vec<u8> {
    let body = format!(" {key}={value}\n");
    let mut n = body.len() + 1;
    while format!("{n}{body}").len() != n {
        n += 1;
    }
    format!("{n}{body}").into_bytes()
}

/// A global header (type `g`) with these records, as `git archive` writes one first.
fn global(records: &[(&str, &str)]) -> M {
    let body: Vec<u8> = records.iter().flat_map(|(k, v)| pax_record(k, v)).collect();
    M::Bytes(b'g', b"pax_global_header", b"", body)
}

/// Unpacks `tar` (as zstd) into a fresh staging folder against `want`.
pub(crate) fn unpack_tar(tar: &[u8], want: Counts) -> Result<Counts, String> {
    let dir = common::scratch("i1188-dialect");
    let archive = dir.join("t.tar.zst");
    std::fs::write(&archive, zst(tar)).unwrap();
    let stage = dir.join("stage");
    std::fs::create_dir(&stage).unwrap();
    toolchains::unpack::unpack_file(
        &archive,
        &stage,
        &want,
        &AtomicBool::new(false),
        &AtomicU64::new(0),
    )
}

/// The counts of `tar` with this many members, files and unpacked bytes.
pub(crate) fn counts(tar: &[u8], members: u64, files: u64, unpacked: u64) -> Counts {
    Counts {
        tar_bytes: tar.len() as u64,
        unpacked_bytes: unpacked,
        members,
        files,
    }
}

/// The fourth shared vector: a global header with only `comment`, the root entry `./`, a directory, a file and a hard link whose target is
/// spelled `./lib/a.txt`, as `tar --format=posix -C <dir> -cf - .` names its members.
fn fourth_vector() -> Vec<u8> {
    tar_of(&[
        global(&[("comment", "0123456789abcdef0123456789abcdef01234567")]),
        M::Bytes(b'5', b"./", b"", Vec::new()),
        M::Bytes(b'5', b"./lib/", b"", Vec::new()),
        M::Bytes(b'0', b"./lib/a.txt", b"", b"hello world\n".to_vec()),
        M::Bytes(b'1', b"./lib/b.txt", b"./lib/a.txt", Vec::new()),
    ])
}

#[test]
fn i1188_the_fourth_shared_vector_is_accepted_with_four_members_two_files_and_24_bytes() {
    let tar = fourth_vector();
    let want = counts(&tar, 4, 2, 24);
    assert_eq!(unpack_tar(&tar, want), Ok(want));
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_the_fourth_shared_vector_runs_through_a_whole_run() {
    let store = Store::start().await;
    let tar = fourth_vector();
    let t = toolchain("fourth", &["lib"], &tar, 4, 2, 24);
    store.hold(&t);
    let d = Direct::start(opts_with(list_of(&[&t.sha]))).await;
    let resp = run(&d, settings(&store)).await;
    assert_eq!(
        resp.outcome,
        TurnOutcome::Completed,
        "{resp:?} {:?}",
        d.summary().detail
    );
    let root = tc_dir(&d).join(&t.sha);
    assert_eq!(
        std::fs::read(root.join("lib/b.txt")).unwrap(),
        b"hello world\n"
    );
    assert_eq!(
        std::fs::read_dir(&root).unwrap().count(),
        1,
        "the root entry made nothing but its folder's own entries"
    );
}

#[test]
fn i1188_the_root_entry_is_one_member_and_no_file() {
    let tar = tar_of(&[
        M::Bytes(b'5', b"./", b"", Vec::new()),
        file("a.txt", 0o644, b"one", 1),
    ]);
    let want = counts(&tar, 2, 1, 3);
    assert_eq!(unpack_tar(&tar, want), Ok(want));
    let without_root = counts(&tar, 1, 1, 3);
    let err = unpack_tar(&tar, without_root).unwrap_err();
    assert!(err.contains("members"), "{err}");
}

#[test]
fn i1188_a_root_entry_that_is_not_the_first_member_is_refused() {
    let tar = tar_of(&[M::Dir("lib/", 1), M::Bytes(b'5', b"./", b"", Vec::new())]);
    let err = unpack_tar(&tar, counts(&tar, 2, 0, 0)).unwrap_err();
    assert!(err.contains("the root entry ./"), "{err}");
}

#[test]
fn i1188_a_second_root_entry_is_refused() {
    let tar = tar_of(&[
        M::Bytes(b'5', b"./", b"", Vec::new()),
        M::Bytes(b'5', b"./", b"", Vec::new()),
    ]);
    let err = unpack_tar(&tar, counts(&tar, 2, 0, 0)).unwrap_err();
    assert!(err.contains("the root entry ./"), "{err}");
}

#[test]
fn i1188_a_root_entry_that_is_not_a_directory_is_refused() {
    for kind in [b'0', 0u8, b'2'] {
        let tar = tar_of(&[M::Bytes(
            kind,
            b"./",
            if kind == b'2' { b"a" } else { b"" },
            Vec::new(),
        )]);
        let err = unpack_tar(&tar, counts(&tar, 1, 1, 0)).unwrap_err();
        assert!(err.contains("the root entry ./"), "type {kind}: {err}");
    }
}

#[test]
fn i1188_any_other_empty_segment_is_refused() {
    for (kind, name) in [
        (b'0', &b"a//b"[..]),
        (b'5', &b"a//"[..]),
        (b'5', &b"/"[..]),
        (b'5', &b"//"[..]),
        (b'5', &b".//"[..]),
        (b'0', &b"."[..]),
    ] {
        let tar = tar_of(&[M::Bytes(
            kind,
            Box::leak(name.to_vec().into_boxed_slice()),
            b"",
            Vec::new(),
        )]);
        let err = unpack_tar(&tar, counts(&tar, 1, u64::from(kind == b'0'), 0)).unwrap_err();
        assert!(
            err.contains("a path of the archive"),
            "{:?}: {err}",
            String::from_utf8_lossy(name)
        );
    }
}

#[test]
fn i1188_a_trailing_slash_is_allowed_only_on_a_directory_entry_as_the_header_carries_it() {
    // A directory with its slash is a directory.
    let ok = tar_of(&[M::Bytes(b'5', b"bin/", b"", Vec::new())]);
    assert!(unpack_tar(&ok, counts(&ok, 1, 0, 0)).is_ok());
    // An old-style regular entry (type NUL) and a regular entry (type 0) whose raw name ends in a slash are refused: no library turns them
    // into directories, as Python's tarfile does.
    for kind in [0u8, b'0'] {
        let tar = tar_of(&[M::Bytes(kind, b"bin/", b"", Vec::new())]);
        let err = unpack_tar(&tar, counts(&tar, 1, 1, 0)).unwrap_err();
        assert!(
            err.contains("ends in / and is not a directory"),
            "type {kind}: {err}"
        );
    }
    // A symlink and a hard link with a trailing slash are refused too.
    let tar = tar_of(&[M::Dir("d/", 1), M::Bytes(b'2', b"l/", b"d", Vec::new())]);
    let err = unpack_tar(&tar, counts(&tar, 2, 0, 0)).unwrap_err();
    assert!(err.contains("ends in / and is not a directory"), "{err}");
    let tar = tar_of(&[
        file("a", 0o644, b"x", 1),
        M::Bytes(b'1', b"b/", b"a", Vec::new()),
    ]);
    let err = unpack_tar(&tar, counts(&tar, 2, 2, 2)).unwrap_err();
    assert!(err.contains("ends in / and is not a directory"), "{err}");
    // The same rule holds for a name a PAX header gives.
    let tar = tar_of(&[
        M::Bytes(b'x', b"PaxHeaders/x", b"", pax_record("path", "bin/")),
        M::Bytes(b'0', b"x", b"", Vec::new()),
    ]);
    let err = unpack_tar(&tar, counts(&tar, 1, 1, 0)).unwrap_err();
    assert!(err.contains("ends in / and is not a directory"), "{err}");
}

#[test]
fn i1188_a_global_header_with_only_comment_is_allowed() {
    let tar = tar_of(&[
        global(&[("comment", "git archive"), ("comment", "twice")]),
        file("a.txt", 0o644, b"one", 1),
    ]);
    let want = counts(&tar, 1, 1, 3);
    assert_eq!(unpack_tar(&tar, want), Ok(want));
}

#[test]
fn i1188_a_global_header_with_any_other_key_is_refused() {
    for key in ["size", "linkpath", "path", "mtime", "uid", "commentary"] {
        let tar = tar_of(&[
            global(&[("comment", "fine"), (key, "5")]),
            file("a.txt", 0o644, b"one", 1),
        ]);
        let err = unpack_tar(&tar, counts(&tar, 1, 1, 3)).unwrap_err();
        assert!(
            err.contains("global header") && err.contains("comment"),
            "{key}: {err}"
        );
        assert!(
            !err.contains(key),
            "the sentence repeats the archive's key: {err}"
        );
    }
    // A global header that is no list of records is refused as well.
    let tar = tar_of(&[
        M::Bytes(b'g', b"pax_global_header", b"", b"not a record".to_vec()),
        file("a.txt", 0o644, b"one", 1),
    ]);
    assert!(unpack_tar(&tar, counts(&tar, 1, 1, 3)).is_err());
}

// ---- review findings of issue 1188: the names both sides refuse, the counts while streaming, the operator's command -----------------

/// A bin path as Python's json.dumps writes it with its default ensure_ascii: every character past ASCII as a \uXXXX escape.
fn ensure_ascii(s: &str) -> String {
    s.chars()
        .map(|c| {
            if c.is_ascii() {
                c.to_string()
            } else {
                format!("\\u{:04x}", c as u32)
            }
        })
        .collect()
}

#[test]
fn i1188_a_bin_path_that_is_not_ascii_or_holds_a_c1_control_is_refused_as_the_fill_refuses_it() {
    let c = Counts {
        tar_bytes: 10240,
        unpacked_bytes: 0,
        members: 1,
        files: 0,
    };
    for b in ["b\u{ef}n", "bin/\u{e9}", "b\u{85}", "b\u{9f}"] {
        assert!(!toolchains::record::valid_bin(b), "{b:?}");
        for spelled in [b.to_string(), ensure_ascii(b)] {
            let line = record_line("demo", &[spelled.as_str()], b"x", c);
            assert!(
                Record::parse(line.as_bytes(), &sha(b"x")).is_err(),
                "{line}"
            );
        }
    }
}

#[test]
fn i1188_a_member_name_that_is_not_ascii_or_holds_a_c1_control_is_refused_as_the_fill_refuses_it() {
    for name in [
        "caf\u{e9}",
        "lib/\u{e9}t\u{e9}.txt",
        "a\u{80}b",
        "a\u{85}b",
        "a\u{9f}b",
    ] {
        let tar = tar_of(&[M::Bytes(b'0', name.as_bytes(), b"", b"x".to_vec())]);
        let err = unpack_tar(&tar, counts(&tar, 1, 1, 1)).unwrap_err();
        assert!(err.contains("a path of the archive"), "{name:?}: {err}");
    }
    // A hard link whose target is not ASCII names no member either way; it is refused by the name rule.
    let tar = tar_of(&[
        file("a", 0o644, b"x", 1),
        M::Bytes(b'1', b"b", "\u{e9}".as_bytes(), Vec::new()),
    ]);
    let err = unpack_tar(&tar, counts(&tar, 2, 2, 2)).unwrap_err();
    assert!(err.contains("a path of the archive"), "{err}");
}

/// Unpacks `tar` (as zstd) against `want` and returns the result with the decoded bytes the reader had asked for when it ended.
pub(crate) fn unpack_tar_progress(tar: &[u8], want: Counts) -> (Result<Counts, String>, u64) {
    let dir = common::scratch("i1188-stream");
    let archive = dir.join("t.tar.zst");
    std::fs::write(&archive, zst(tar)).unwrap();
    let stage = dir.join("stage");
    std::fs::create_dir(&stage).unwrap();
    let progress = AtomicU64::new(0);
    let got = toolchains::unpack::unpack_file(
        &archive,
        &stage,
        &want,
        &AtomicBool::new(false),
        &progress,
    );
    (got, progress.load(std::sync::atomic::Ordering::SeqCst))
}

/// Two small files and then one of 4 MiB: a reader that compares the counts only after the last member reads the whole big file first.
pub(crate) fn small_small_big() -> (Vec<u8>, u64) {
    let big = vec![7u8; 4 << 20];
    let tar = tar_of(&[
        file("a.txt", 0o644, b"one", 1),
        file("b.txt", 0o644, b"two", 1),
        file("big.bin", 0o644, &big, 1),
    ]);
    (tar, 6 + big.len() as u64)
}

#[test]
fn i1188_members_above_the_records_count_are_refused_while_the_stream_is_read() {
    let (tar, unpacked) = small_small_big();
    let (got, read) = unpack_tar_progress(&tar, counts(&tar, 1, 3, unpacked));
    let err = got.unwrap_err();
    assert!(err.contains("members"), "{err}");
    assert!(
        read < (1 << 20),
        "the refusal came after {read} of {} decoded bytes",
        tar.len()
    );
}

#[test]
fn i1188_files_above_the_records_count_are_refused_while_the_stream_is_read() {
    let (tar, unpacked) = small_small_big();
    let (got, read) = unpack_tar_progress(&tar, counts(&tar, 3, 1, unpacked));
    let err = got.unwrap_err();
    assert!(err.contains("files"), "{err}");
    assert!(
        read < (1 << 20),
        "the refusal came after {read} of {} decoded bytes",
        tar.len()
    );
}

pub(crate) const CHECK_DIRECT: &str = "scripts/toolchain-store.sh check --stage direct";

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_size_or_sha256_mismatch_names_the_check_command() {
    let store = Store::start().await;
    let t = good();
    store.hold(&t);
    store.answer(
        &archive_path(&t.sha),
        vec![Answer::ok(t.zst[..t.zst.len() - 3].to_vec())],
    );
    let d = Direct::start(opts_with(list_of(&[&t.sha]))).await;
    let resp = run(&d, settings(&store)).await;
    let detail = stopped(&d, &resp);
    assert!(
        detail.contains("does not match its SHA-256; nothing was unpacked")
            && detail.contains(CHECK_DIRECT),
        "{detail}"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_a_dialect_refusal_names_the_check_command() {
    let (detail, _) = refused_archive(with_tar(tar_of(&[M::Raw(
        tar::EntryType::Fifo,
        b"pipe".to_vec(),
        Vec::new(),
    )])))
    .await;
    assert!(
        detail.contains("is not an archive of the store's dialect")
            && detail.contains(CHECK_DIRECT),
        "{detail}"
    );
}

#[test]
fn i1188_the_unpack_stall_sentence_names_the_check_command() {
    let s = toolchains::unpack_stalled(&"a".repeat(64), 60, "direct");
    assert!(
        s.contains("moved no byte for 60 s; nothing was published") && s.contains(CHECK_DIRECT),
        "{s}"
    );
}

// ---- the one byte fixture both suites read (review finding 2 of issue 1188) -----------------------------------------------------

/// `fixtures/toolchains/gnu-tar-root-long-name.tar.b64`: a tar written by GNU tar (`--format=gnu`, `-C <dir> -cf - .`), with the root entry
/// `./`, a name of 128 bytes in a GNU long-name header, a symlink, a hard link and the padding of one 10,240-byte record. It is kept as
/// base64 text because the repository tracks no archive (`scripts/lib/third_party_scan.py`). `scripts/tests/test_toolchain_store.py` reads
/// the same bytes; both compare them with `fixtures/toolchains/gnu-tar-root-long-name.json`.
const SHARED_TAR_B64: &str =
    include_str!("../../../fixtures/toolchains/gnu-tar-root-long-name.tar.b64");
const SHARED_COUNTS: &str =
    include_str!("../../../fixtures/toolchains/gnu-tar-root-long-name.json");

fn shared_tar() -> (Vec<u8>, serde_json::Value) {
    use base64::Engine as _;
    let text: String = SHARED_TAR_B64.split_whitespace().collect();
    let tar = base64::engine::general_purpose::STANDARD
        .decode(text)
        .unwrap();
    (tar, serde_json::from_str(SHARED_COUNTS).unwrap())
}

#[test]
fn i1188_the_shared_gnu_tar_fixture_unpacks_with_the_counts_the_fill_measures() {
    let (tar, want) = shared_tar();
    let n = |k: &str| want[k].as_u64().unwrap();
    let counts = Counts {
        tar_bytes: n("tarBytes"),
        unpacked_bytes: n("unpackedBytes"),
        members: n("members"),
        files: n("files"),
    };
    assert_eq!(tar.len() as u64, counts.tar_bytes, "the fixture's bytes");
    let dir = common::scratch("i1188-shared");
    let archive = dir.join("shared.tar.zst");
    std::fs::write(&archive, zst(&tar)).unwrap();
    let stage = dir.join("stage");
    std::fs::create_dir(&stage).unwrap();
    let got = toolchains::unpack::unpack_file(
        &archive,
        &stage,
        &counts,
        &AtomicBool::new(false),
        &AtomicU64::new(0),
    );
    assert_eq!(got, Ok(counts));
    let long = want["longName"].as_str().unwrap();
    assert!(long.len() > 100, "{long}");
    assert_eq!(
        std::fs::read(stage.join(long)).unwrap(),
        std::fs::read(stage.join("bin/same.olean")).unwrap()
    );
    assert_eq!(
        std::fs::read_link(stage.join("bin/run")).unwrap(),
        Path::new("tool")
    );
    for b in want["bin"].as_array().unwrap() {
        assert!(stage.join(b.as_str().unwrap()).is_dir());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn i1188_the_shared_gnu_tar_fixture_runs_through_a_whole_run() {
    let (tar, want) = shared_tar();
    let n = |k: &str| want[k].as_u64().unwrap();
    let store = Store::start().await;
    let t = toolchain(
        "shared",
        &["bin"],
        &tar,
        n("members"),
        n("files"),
        n("unpackedBytes"),
    );
    store.hold(&t);
    let d = Direct::start(opts_with(list_of(&[&t.sha]))).await;
    let resp = run(&d, settings(&store)).await;
    assert_eq!(
        resp.outcome,
        TurnOutcome::Completed,
        "{resp:?} {:?}",
        d.summary().detail
    );
    assert!(tc_dir(&d).join(&t.sha).join("bin/tool").is_file());
}
