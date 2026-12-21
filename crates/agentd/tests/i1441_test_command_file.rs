//! Issue 1441: the coding session gets the run's own test command file (a run started with `--test-command <file>`, the request's
//! `testCommand`).
//!
//! A run started with `--test-command` got a clean-checkout test report made from that file's lines, but the session never received the
//! file: it rebuilt the commands with another setup, printed its own passing line, and the report failed a command for a package the
//! file's `setup:` line installs. agentd now keeps the request's text, byte for byte, in `test-command` of the context directory (outside
//! the work tree, files 0644, so nothing of it reaches a commit, a copy of the work or the zip), names it in the engine variable
//! `HAMH_TEST_COMMAND_FILE`, and, unless the stage switched the texts off (`AGENTD_DIRECT_TEST_COMMAND_LINE`), says where it is in the
//! first prompt of every session, in the prompt of a fresh session and in the note after a compaction. A run without the file is the run
//! of before: no file, no variable, no text.
#![allow(clippy::unwrap_used)]
#![cfg(target_os = "linux")]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::config::Config;
use agentd::direct::kept_request;
use agentd::direct::report::plan::{Plan, plan_for_run};
use common::git;
use direct_support::{BUCKET, CfgEdit, Direct, Opts, PROMPT, RUN, checkout_of_copy, sha};
use harness_protocol::api::v1::ContinueSettings;
use harness_protocol::direct::{DirectSlice, TestStepRole, s3 as keys};
use harness_protocol::runtime::{RepoSource, TurnOutcome};
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The engine variable that names the kept file.
const VAR: &str = "HAMH_TEST_COMMAND_FILE";
/// The stage switch of the texts that name the file.
const SWITCH: &str = "AGENTD_DIRECT_TEST_COMMAND_LINE";
/// The stage switch of the paragraph that names the kept request (issue 1301), on in the first-session test for the order of the two.
const TASK_LINE: &str = "AGENTD_DIRECT_TASK_LINE";

/// A test command file with what a byte-for-byte copy and the reader of the file must keep: CRLF line ends, a comment, a blank line,
/// `setup:` without and with a space, a setup line between two test lines, and no final newline.
const TEXT: &str = "# the run's own checks\r\nsetup:echo one-setup\r\n\r\nsetup: echo two-setup\r\necho first-test\r\nsetup: echo middle-setup\r\necho second-test";

/// The paragraph before the user's text in the first prompt of a session, for the kept file at `path`.
fn paragraph(path: &str) -> String {
    format!(
        "This run was started with a test command file of its own. The harness keeps it, byte for byte, in {path} (the variable \
{VAR} names it), outside the repository; after the run the clean-checkout test report runs the same text in place of .ham/test-command. \
Run it the same way from the repository's top folder: trim each line, skip blank lines and lines that start with #; a line that starts \
with setup: is a setup step whose command is the rest of the line, every other line is one test command. Run the setup lines that come \
first before any command of your own, then the lines in the file's order; when a setup line fails, the report skips every later line. \
Run the file's own lines, not a copy you rewrote: a rewritten copy can differ from what the report runs."
    )
}

/// The sentence at the end of the prompt of a fresh session.
fn fresh_sentence(path: &str) -> String {
    format!(
        "The run's own test command file is kept, byte for byte, in {path} (the variable {VAR} names it): run its lines in order as \
the clean-checkout test report does, setup lines first."
    )
}

/// The sentence of the note after a compaction.
fn compaction_sentence(path: &str) -> String {
    format!(
        "The run's own test command file is still kept, byte for byte, in {path}: run its own lines, not a copy you rewrote, in order \
as the clean-checkout test report does, setup lines first."
    )
}

fn mode(p: &Path) -> u32 {
    std::fs::metadata(p).unwrap().permissions().mode() & 0o777
}

fn env_of(d: &Direct, name: &str) -> Option<String> {
    d.engine_probe()
        .lines()
        .find_map(|l| l.strip_prefix(&format!("{name}=")))
        .map(str::to_string)
}

fn kept_file(d: &Direct) -> PathBuf {
    d.agent_data().join("context").join("test-command")
}

fn switch(on: bool) -> (&'static str, String) {
    (SWITCH, if on { "on" } else { "off" }.to_string())
}

/// The options of a run that sends [`TEXT`] with the stage switch `on` or off (a real `agentd serve` reads it).
fn with_text(on: bool) -> Opts {
    Opts {
        test_command: Some(TEXT.to_string()),
        agentd_env: vec![switch(on)],
        ..Opts::default()
    }
}

/// The files a clone of the delivered bundle tracks on the run's branch.
fn delivered_clone(bundle: &Path, into: &Path) -> String {
    git(
        into.parent().unwrap(),
        &[
            "clone",
            "-q",
            "-b",
            &format!("harness/{RUN}/direct"),
            bundle.to_str().unwrap(),
            into.to_str().unwrap(),
        ],
    );
    git(into, &["ls-files"])
}

/// The names of the entries of a zip file, read from its central directory (as `i1301_kept_request.rs` reads them).
fn zip_entries(path: &Path) -> Vec<String> {
    let data = std::fs::read(path).unwrap();
    let u16_at = |i: usize| u16::from_le_bytes([data[i], data[i + 1]]) as usize;
    let u32_at = |i: usize| u32::from_le_bytes(data[i..i + 4].try_into().unwrap()) as usize;
    let end = (0..=data.len() - 22)
        .rev()
        .find(|&i| data[i..i + 4] == *b"PK\x05\x06")
        .expect("the end of the central directory");
    let (count, mut at) = (u16_at(end + 10), u32_at(end + 16));
    let mut names = Vec::with_capacity(count);
    for _ in 0..count {
        assert_eq!(
            &data[at..at + 4],
            b"PK\x01\x02",
            "a central directory entry"
        );
        let (name, extra, comment) = (u16_at(at + 28), u16_at(at + 30), u16_at(at + 32));
        names.push(String::from_utf8(data[at + 46..at + 46 + name].to_vec()).unwrap());
        at += 46 + name + extra + comment;
    }
    names
}

/// The attributes the packager writes into the repository it archives (`crates/delivery/src/git.rs`, `VERBATIM_ATTRIBUTES`), so that
/// no attribute of the project changes what `src/` holds.
const VERBATIM_ATTRIBUTES: &str =
    "* -export-ignore -export-subst -text -eol -ident -filter -working-tree-encoding\n";

/// The zip's `src/`, made by the packager's own steps (`crates/delivery/src/packager.rs` `package_all`) from the bundle this run uploaded
/// and the head its summary names: a bare repository that fetches the run's branch from the bundle (`bundle::load_downloaded`), the
/// verbatim attributes (`Git::verbatim_archives`), and `git archive --format=zip` of that head under `<top>/src/` (`Git::archive_zip`,
/// `top_dir`). It reads the uploaded bundle, not a clone's checkout. The packager reads the validator's copy of that bundle, which points
/// `harness/<runId>` at the same `headSha` (`validator.rs` `build_verified`), so `src/` is the tree of the same commit. The delivery
/// crate is no dependency of this crate's tests, so the packager's steps run here, not its code; the zip's other entries are the
/// delivery crate's renderings of the summary.
fn packaged_src_zip(d: &Direct, bundle: &Path) -> PathBuf {
    let head = d
        .summary()
        .git
        .head_sha
        .expect("the head the delivery names");
    let work = d.dir.join("i1441-package");
    let repo = work.join("repo.git");
    std::fs::create_dir_all(&repo).unwrap();
    git(
        &repo,
        &["init", "-q", "--bare", "--initial-branch=main", "."],
    );
    let branch = format!("refs/heads/harness/{RUN}/direct");
    let heads = git(&repo, &["bundle", "list-heads", bundle.to_str().unwrap()]);
    assert!(
        heads.lines().any(|l| l == format!("{head} {branch}")),
        "the uploaded bundle holds the run's branch at the summary's head: {heads}"
    );
    git(
        &repo,
        &[
            "fetch",
            "-q",
            "--no-tags",
            bundle.to_str().unwrap(),
            &format!("+{branch}:{branch}"),
        ],
    );
    std::fs::create_dir_all(repo.join("info")).unwrap();
    std::fs::write(repo.join("info").join("attributes"), VERBATIM_ATTRIBUTES).unwrap();
    let top = format!("calc-{RUN}-{}", &head[..7]);
    let zip = work.join("src.zip");
    git(
        &repo,
        &[
            "archive",
            "--format=zip",
            &format!("--prefix={top}/src/"),
            &format!("--output={}", zip.display()),
            &head,
        ],
    );
    let entries = zip_entries(&zip);
    assert!(
        entries
            .iter()
            .all(|e| e.starts_with(&format!("{top}/src/"))),
        "{entries:?}"
    );
    zip
}

// ---- the first session: the file, the variable, the paragraph ---------------------------------------------------------------------

/// The first session of a run that sends a test command file (a real `agentd serve`, both lines on): the context directory holds the
/// request's text byte for byte, mode 0644, outside the work tree; the engine's environment names it; the first prompt is the task
/// paragraph, then the paragraph that names the file, then the user's text.
#[tokio::test(flavor = "multi_thread")]
async fn i1441_the_first_session_keeps_the_test_command_file_and_names_it() {
    let d = Direct::start_process(Opts {
        agentd_env: vec![switch(true), (TASK_LINE, "on".to_string())],
        ..with_text(true)
    })
    .await;
    let (_, resp) = d.invoke().await;
    let file = kept_file(&d);
    assert!(
        file.is_file(),
        "the session kept no {}: {resp:?}",
        file.display()
    );
    assert_eq!(
        std::fs::read(&file).unwrap(),
        TEXT.as_bytes(),
        "the request's text, byte for byte"
    );
    assert_eq!(mode(&file), 0o644);
    assert_eq!(mode(file.parent().unwrap()), 0o755);
    assert!(!file.starts_with(d.worktree()), "outside the work tree");
    let shown = file.display().to_string();
    assert_eq!(env_of(&d, VAR).as_deref(), Some(shown.as_str()));
    let task = d.agent_data().join("context").join("task.md");
    let prompts = d.prompts_received();
    assert!(!prompts.is_empty(), "no prompt reached the engine");
    assert_eq!(
        prompts[0],
        format!(
            "{}\n\n{}\n\n{PROMPT}",
            agentd::direct::kept_request::first_prompt_line(&task),
            paragraph(&shown)
        ),
        "the task paragraph, the test command paragraph, the user's text"
    );
}

/// The steps the report plans from the kept file are the steps it plans from the request's text: the setup lines with and without a
/// space, the setup line between the test lines and the order of the file.
#[tokio::test(flavor = "multi_thread")]
async fn i1441_the_kept_file_plans_the_steps_the_report_plans_from_the_request() {
    let d = Direct::start(with_text(true)).await;
    d.invoke().await;
    let kept = std::fs::read_to_string(kept_file(&d)).unwrap_or_default();
    let tree = d.worktree();
    let (from_kept, _) = plan_for_run(&tree, Some(&kept), None);
    let (from_request, _) = plan_for_run(&tree, Some(TEXT), None);
    assert_eq!(from_kept, from_request);
    let Plan::Steps(steps) = from_kept else {
        panic!("the kept file plans no steps: {from_kept:?}");
    };
    let got: Vec<(TestStepRole, &str)> =
        steps.iter().map(|s| (s.role, s.command.as_str())).collect();
    assert_eq!(
        got,
        [
            (TestStepRole::Setup, "echo one-setup"),
            (TestStepRole::Setup, "echo two-setup"),
            (TestStepRole::Test, "echo first-test"),
            (TestStepRole::Setup, "echo middle-setup"),
            (TestStepRole::Test, "echo second-test"),
        ]
    );
}

/// The delivered commit, the copy of the end and the zip's `src/` as the packager makes it from the uploaded bundle hold no file of the
/// context directory; a project's own `.ham/test-command` stays byte for byte in the work tree and in the delivered commit.
#[tokio::test(flavor = "multi_thread")]
async fn i1441_no_commit_copy_or_zip_holds_the_kept_file_and_the_projects_own_file_is_unchanged() {
    const OWN: &str = "setup: python3 -m pip install -q pytest\npython3 -m pytest -q\n";
    let d = Direct::start(Opts {
        snapshot_every_s: Some(0),
        repo_files: vec![(".ham/test-command", OWN)],
        ..with_text(true)
    })
    .await;
    d.invoke().await;
    assert!(kept_file(&d).is_file(), "the session keeps the file");
    assert_eq!(
        std::fs::read(d.worktree().join(".ham/test-command")).unwrap(),
        OWN.as_bytes(),
        "the project's own file in the work tree"
    );
    let bundle = d.bundle_file().expect("the bundle of the end");
    let delivered = d.dir.join("i1441-delivered");
    let tracked = delivered_clone(&bundle, &delivered);
    assert_eq!(
        std::fs::read(delivered.join(".ham/test-command")).unwrap(),
        OWN.as_bytes(),
        "the project's own file in the delivered commit"
    );
    let copy = checkout_of_copy(
        &d.aws,
        &d.dir,
        &keys::snapshot_bundle_key(RUN),
        "i1441-copy",
    );
    let copied = git(&copy, &["ls-files"]);
    let zip = packaged_src_zip(&d, &bundle);
    let zipped = zip_entries(&zip).join("\n");
    for (what, files) in [
        ("the delivered commit", &tracked),
        ("the copy", &copied),
        ("the zip", &zipped),
    ] {
        assert!(files.contains("src/calc.py"), "{what}: {files}");
        assert!(
            files
                .lines()
                .filter(|l| l.ends_with("test-command"))
                .all(|l| l.ends_with(".ham/test-command")),
            "{what} holds a kept file: {files}"
        );
        assert!(!files.contains("context/"), "{what}: {files}");
    }
}

// ---- a later session: restored, fresh, after a compaction ------------------------------------------------------------------------

/// A second slice of the run, from the bundle of the first.
async fn second_slice(d2: &mut Direct, bundle: Vec<u8>, base: &str, head: &str) {
    d2.aws.put(&keys::bundle_key_t(RUN, 1), bundle);
    d2.req.turn = 2;
    d2.req.runtime_session_id = format!("{RUN}-direct-g00000002");
    d2.req.repo = RepoSource::S3Bundle {
        uri: keys::uri(BUCKET, &keys::bundle_key_t(RUN, 1)),
    };
    d2.req.slice = Some(DirectSlice {
        last: true,
        base_sha: Some(base.to_string()),
        restore_head: Some(head.to_string()),
        sessions_before: Some(1),
        brief: Some("The first slice wrote work.txt.".to_string()),
        secret_findings: Vec::new(),
        secret_findings_left_out: 0,
        report_only: false,
        report_session_ok: false,
    });
    d2.invoke().await;
}

/// A restored session (a slice after the first) keeps the file again in its new machine, and its first prompt opens with the paragraph,
/// before the harness's prompt of a later session.
#[tokio::test(flavor = "multi_thread")]
async fn i1441_a_restored_session_keeps_the_file_and_its_first_prompt_names_it() {
    let d1 = Direct::start(with_text(true)).await;
    let (_, resp) = d1.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let s = d1.summary();
    let (base, head) = (s.git.base_sha.unwrap(), s.git.head_sha.unwrap());
    let bundle = d1.aws.get(&keys::bundle_key(RUN)).unwrap();
    let mut d2 = Direct::start_process(with_text(true)).await;
    second_slice(&mut d2, bundle, &base, &head).await;
    let file = kept_file(&d2);
    assert_eq!(std::fs::read(&file).unwrap_or_default(), TEXT.as_bytes());
    let shown = file.display().to_string();
    assert_eq!(env_of(&d2, VAR).as_deref(), Some(shown.as_str()));
    let prompts = d2.prompts_received();
    assert!(!prompts.is_empty());
    assert!(
        prompts[0].starts_with(&format!("{}\n\n", paragraph(&shown))),
        "{}",
        prompts[0]
    );
    assert!(
        prompts[0].contains("and the full task in"),
        "the harness's prompt of a later session follows: {}",
        prompts[0]
    );
}

/// The settings of a real `agentd serve` for a run with a fresh session: no margin and a short window, as the in-process tests set them.
fn fresh_env(on: bool) -> Vec<(&'static str, String)> {
    vec![
        switch(on),
        ("AGENTD_DIRECT_INPUT_MARGIN_S", "0".to_string()),
        ("AGENTD_DIRECT_INPUT_MIN_WINDOW_S", "1".to_string()),
        ("AGENTD_DIRECT_RETRY_PAUSE_MS", "10".to_string()),
    ]
}

/// A run whose provider rejects the saved conversation, so the harness starts its one automatic fresh session.
fn fresh_opts(test_command: Option<&str>, on: bool) -> Opts {
    Opts {
        scenario: "replay_rejected_then_fresh_done",
        engine_env: vec![
            ("FAKE_ACP_NEW_SESSION_SCENARIO", "fresh_session_done".into()),
            ("FAKE_ACP_RESTART_SCENARIO", "fresh_session_done".into()),
        ],
        test_command: test_command.map(str::to_string),
        agentd_env: fresh_env(on),
        ..Opts::default()
    }
}

/// The prompt the fresh session started from.
fn fresh_prompt(d: &Direct) -> String {
    let prompts = d.prompts_received();
    prompts
        .iter()
        .find(|p| p.contains("Why the earlier session stopped (written by the harness):"))
        .unwrap_or_else(|| panic!("the engine received no prompt of a fresh session: {prompts:?}"))
        .clone()
}

/// The prompt of a fresh session ends with the sentence that names the kept file, after the sentence that names the notes and the task.
#[tokio::test(flavor = "multi_thread")]
async fn i1441_a_fresh_sessions_prompt_names_the_kept_file() {
    let d = Direct::start_process(fresh_opts(Some(TEXT), true)).await;
    d.invoke().await;
    let shown = kept_file(&d).display().to_string();
    let prompt = fresh_prompt(&d);
    assert!(
        prompt.ends_with(&format!(
            "(outside the repository; read them if you can).\n{}\n",
            fresh_sentence(&shown)
        )),
        "{prompt}"
    );
}

/// The `nudge_done` scenario with a compaction reported in the answer of its first prompt (the data of issue 1289's run), in a folder of
/// its own: the fake engine replays the scenario its variable names, and an absolute path names this folder.
fn compaction_scenario() -> PathBuf {
    let from = common::repo_root().join("fixtures/engines/fake-acp/transcripts/direct/nudge_done");
    let to = common::scratch("i1441-scenario").join("compacted_then_nudged");
    std::fs::create_dir_all(&to).unwrap();
    for name in ["handshake.jsonl", "turn-2.jsonl"] {
        std::fs::copy(from.join(name), to.join(name)).unwrap();
    }
    let turn = std::fs::read_to_string(from.join("turn-1.jsonl")).unwrap();
    let mut lines: Vec<String> = turn.lines().map(str::to_string).collect();
    let last = lines.last_mut().unwrap();
    let mut answer: Value = serde_json::from_str(last).unwrap();
    answer["message"]["result"]["_meta"] = json!({"harness": {
        "compactions": [{"mode": "auto", "tokensBefore": 83_795, "tokensAfter": 40_236, "messagesBefore": 89, "messagesAfter": 34}],
        "compaction": {"enabled": true, "strategy": "agentic", "thresholdRatio": 0.1, "windowTokens": 920_000}
    }});
    *last = answer.to_string();
    std::fs::write(to.join("turn-1.jsonl"), lines.join("\n") + "\n").unwrap();
    to
}

const NUDGE: &str = "Go on.";

/// A run whose engine compacts the conversation in its first prompt and is nudged once.
fn compaction_opts(on: bool) -> Opts {
    Opts {
        scenario: "nudge_done",
        engine_env: vec![(
            "FAKE_ACP_SCENARIO",
            compaction_scenario().display().to_string(),
        )],
        nudge: Some(ContinueSettings {
            text: NUDGE.into(),
            sha256: sha(NUDGE.as_bytes()),
            max_nudges: 1,
        }),
        ..with_text(on)
    }
}

/// After an answer that reports a compaction, the next prompt (the nudge) carries the note that names the kept request and then the
/// sentence that names the kept test command file.
#[tokio::test(flavor = "multi_thread")]
async fn i1441_after_a_compaction_the_note_names_the_kept_file() {
    let d = Direct::start_process(compaction_opts(true)).await;
    d.invoke().await;
    let prompts = d.prompts_received();
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    let shown = kept_file(&d).display().to_string();
    assert!(prompts[1].starts_with(NUDGE), "{}", prompts[1]);
    assert!(
        prompts[1].contains("The conversation was shortened in the last prompt."),
        "the note of issue 1301 is there: {}",
        prompts[1]
    );
    assert!(
        prompts[1].ends_with(&format!("\n\n{}", compaction_sentence(&shown))),
        "{}",
        prompts[1]
    );
}

// ---- the switch, a run without the file, a file that breaks the check, a failed task.md -----------------------------------------

/// With the stage switch off the file and the variable are there and no prompt names the file: not the first prompt, not the prompt of a
/// fresh session, not the note after a compaction.
#[tokio::test(flavor = "multi_thread")]
async fn i1441_with_the_switch_off_the_file_and_variable_stay_and_no_prompt_names_it() {
    for (what, opts) in [
        ("a fresh session", fresh_opts(Some(TEXT), false)),
        ("a compaction", compaction_opts(false)),
    ] {
        let d = Direct::start_process(opts).await;
        d.invoke().await;
        let file = kept_file(&d);
        assert_eq!(
            std::fs::read(&file).unwrap_or_default(),
            TEXT.as_bytes(),
            "{what}"
        );
        let shown = file.display().to_string();
        assert_eq!(env_of(&d, VAR).as_deref(), Some(shown.as_str()), "{what}");
        let prompts = d.prompts_received();
        assert!(prompts.len() >= 2, "{what}: {prompts:?}");
        for p in &prompts {
            assert!(!p.contains(&shown), "{what}: a prompt names the file: {p}");
            assert!(!p.contains("test command file"), "{what}: {p}");
        }
    }
}

/// A guard, green at the base too: a run without a test command keeps no file, sets no variable, and with the switch on sends the prompts
/// of before byte for byte: the first prompt is the user's text, and a fresh session's prompts are those of a run with the switch off.
#[tokio::test(flavor = "multi_thread")]
async fn i1441_a_run_without_a_test_command_keeps_nothing_and_its_prompts_are_as_before() {
    let d = Direct::start_process(Opts {
        agentd_env: vec![switch(true)],
        ..Opts::default()
    })
    .await;
    d.invoke().await;
    assert!(!kept_file(&d).exists());
    assert!(!d.engine_probe().is_empty(), "the engine wrote no probe");
    assert_eq!(env_of(&d, VAR), None);
    assert_eq!(d.prompts_received(), [PROMPT.to_string()]);
    let shown = |d: &Direct| {
        d.prompts_received()
            .iter()
            .map(|p| p.replace(&d.dir.display().to_string(), "<DIR>"))
            .collect::<Vec<_>>()
    };
    let on = Direct::start_process(fresh_opts(None, true)).await;
    on.invoke().await;
    let off = Direct::start_process(fresh_opts(None, false)).await;
    off.invoke().await;
    assert!(!kept_file(&on).exists());
    assert_eq!(env_of(&on, VAR), None);
    let (on_prompts, off_prompts) = (shown(&on), shown(&off));
    assert!(on_prompts.len() >= 2, "{on_prompts:?}");
    assert!(
        on_prompts
            .iter()
            .any(|p| p.contains("Why the earlier session stopped")),
        "{on_prompts:?}"
    );
    assert_eq!(on_prompts, off_prompts);
}

/// A request whose test command file breaks the one check of `ham`, control-api and the worker (a file with no test command) keeps no
/// file, sets no variable, and the run's log says why in one line that names the rule and not the text.
#[tokio::test(flavor = "multi_thread")]
async fn i1441_a_test_command_that_breaks_the_check_keeps_no_file_and_logs_the_line() {
    let d = Direct::start(Opts {
        test_command: Some("setup: npm ci\n".to_string()),
        ..Opts::default()
    })
    .await;
    d.invoke().await;
    assert!(!kept_file(&d).exists());
    assert!(!d.engine_probe().is_empty(), "the engine wrote no probe");
    assert_eq!(env_of(&d, VAR), None);
    let lines = d.log.lines();
    let said: Vec<&String> = lines
        .iter()
        .filter(|l| l.starts_with("direct turn test command not kept: "))
        .collect();
    assert_eq!(said.len(), 1, "{lines:?}");
    assert!(said[0].contains("no test command"), "{}", said[0]);
    assert!(!said[0].contains("npm ci"), "{}", said[0]);
}

/// A `task.md` that cannot be written (a folder of that name with a file in it) costs the run the kept request, not the kept test command
/// file: the two writes are steps of their own.
#[tokio::test(flavor = "multi_thread")]
async fn i1441_a_failed_write_of_task_md_still_keeps_the_test_command_file() {
    let d = Direct::start(with_text(true)).await;
    let blocked = d.agent_data().join("context").join("task.md");
    std::fs::create_dir_all(&blocked).unwrap();
    std::fs::write(blocked.join("keep"), "a folder in the way").unwrap();
    d.invoke().await;
    assert!(
        d.log
            .lines()
            .iter()
            .any(|l| l.starts_with("direct turn request not kept: ")),
        "{:?}",
        d.log.lines()
    );
    assert_eq!(env_of(&d, "HAMH_TASK_FILE"), None);
    let file = kept_file(&d);
    assert_eq!(std::fs::read(&file).unwrap_or_default(), TEXT.as_bytes());
    assert_eq!(
        env_of(&d, VAR).as_deref(),
        Some(file.display().to_string().as_str())
    );
}

// ---- in process: the same texts and the failed write where a coverage run counts them ----------------------------------------------

/// The settings of an in-process run (`Direct::start`) with the texts that name the kept file on, as `agentd_env` switches them on for a
/// real `agentd serve`. A coverage run counts only the lines the test's own process runs, and the tests above that read the prompts
/// start `agentd serve` as a process of its own.
fn lines_on(more: impl FnOnce(&mut Config) + 'static) -> Option<CfgEdit> {
    Some(Box::new(move |c: &mut Config| {
        c.direct.test_command_line = true;
        more(c);
    }))
}

/// An in-process run that sends [`TEXT`], with the texts on and the kept request's paragraph on.
fn in_process() -> Opts {
    Opts {
        test_command: Some(TEXT.to_string()),
        edit_cfg: lines_on(|c| c.direct.task_line = true),
        ..Opts::default()
    }
}

/// Coverage of existing behaviour (green at the base, no red possible: the code is there): in process, the first prompt is the task
/// paragraph, then the paragraph that names the kept file (`kept_test_command::first_prompt_line`), then the user's text.
#[tokio::test(flavor = "multi_thread")]
async fn d1441qfix_in_process_the_first_prompt_holds_the_paragraph_after_the_task_paragraph() {
    let d = Direct::start(in_process()).await;
    d.invoke().await;
    let file = kept_file(&d);
    assert_eq!(std::fs::read(&file).unwrap_or_default(), TEXT.as_bytes());
    let shown = file.display().to_string();
    assert_eq!(env_of(&d, VAR).as_deref(), Some(shown.as_str()));
    let task = d.agent_data().join("context").join("task.md");
    let prompts = d.prompts_received();
    assert!(!prompts.is_empty(), "no prompt reached the engine");
    assert_eq!(
        prompts[0],
        format!(
            "{}\n\n{}\n\n{PROMPT}",
            kept_request::first_prompt_line(&task),
            paragraph(&shown)
        )
    );
}

/// Coverage of existing behaviour (green at the base): in process, the prompt of the automatic fresh session ends with the sentence that
/// names the kept file (`input::new_session_prompt_with` with `Some`, `kept_test_command::fresh_session_sentence`).
#[tokio::test(flavor = "multi_thread")]
async fn d1441qfix_in_process_a_fresh_sessions_prompt_names_the_kept_file() {
    let d = Direct::start(Opts {
        edit_cfg: lines_on(|c| {
            c.direct.provider_retries = 3;
            c.direct.engine_stop_resumes = 1;
            c.direct.provider_retry_pause = Duration::from_millis(10);
            c.direct.input_margin = Duration::ZERO;
            c.direct.input_min_window = Duration::from_secs(1);
        }),
        ..fresh_opts(Some(TEXT), true)
    })
    .await;
    d.invoke().await;
    let shown = kept_file(&d).display().to_string();
    let prompt = fresh_prompt(&d);
    assert!(
        prompt.ends_with(&format!(
            "(outside the repository; read them if you can).\n{}\n",
            fresh_sentence(&shown)
        )),
        "{prompt}"
    );
}

/// Coverage of existing behaviour (green at the base): in process, the nudge after an answer that reports a compaction ends with the
/// sentence that names the kept file (`kept_test_command::after_compaction_sentence`).
#[tokio::test(flavor = "multi_thread")]
async fn d1441qfix_in_process_after_a_compaction_the_note_names_the_kept_file() {
    let d = Direct::start(Opts {
        edit_cfg: lines_on(|_| {}),
        ..compaction_opts(true)
    })
    .await;
    d.invoke().await;
    let prompts = d.prompts_received();
    assert_eq!(prompts.len(), 2, "{prompts:?}");
    let shown = kept_file(&d).display().to_string();
    assert!(prompts[1].starts_with(NUDGE), "{}", prompts[1]);
    assert!(
        prompts[1].ends_with(&format!("\n\n{}", compaction_sentence(&shown))),
        "{}",
        prompts[1]
    );
}

/// Coverage of existing behaviour that no test ran (green at the base, no red possible: the branch is there): a kept file that cannot be
/// written (a folder of that name with a file in it) is one log line `direct turn test command not kept: <reason>` that names the error
/// and not the text; the run goes on without the variable and without the paragraph, and the kept request, a step of its own, is still
/// kept and named. The error of this case (`context: Is a directory (os error 21)`) holds nothing that `scrub_detail` changes, so no
/// test of this file shows the scrub of either log line of the step: a mutant that drops it passes here and in
/// `i1441_a_test_command_that_breaks_the_check_keeps_no_file_and_logs_the_line`.
#[tokio::test(flavor = "multi_thread")]
async fn d1441qfix_a_failed_write_of_the_kept_file_logs_one_line_and_the_run_goes_on() {
    let d = Direct::start(in_process()).await;
    let blocked = kept_file(&d);
    std::fs::create_dir_all(&blocked).unwrap();
    std::fs::write(blocked.join("keep"), "a folder in the way").unwrap();
    let (_, resp) = d.invoke().await;
    assert_eq!(resp.outcome, TurnOutcome::Completed, "{resp:?}");
    let lines = d.log.lines();
    let said: Vec<&String> = lines
        .iter()
        .filter(|l| l.starts_with("direct turn test command not kept: "))
        .collect();
    assert_eq!(said.len(), 1, "{lines:?}");
    assert!(
        said[0].starts_with("direct turn test command not kept: context: "),
        "{}",
        said[0]
    );
    assert!(!said[0].chars().any(char::is_control), "{:?}", said[0]);
    assert!(!said[0].contains("echo first-test"), "{}", said[0]);
    assert!(
        blocked.join("keep").is_file(),
        "the folder in the way stays"
    );
    assert_eq!(env_of(&d, VAR), None);
    let task = d.agent_data().join("context").join("task.md");
    assert_eq!(
        env_of(&d, "HAMH_TASK_FILE").as_deref(),
        Some(task.display().to_string().as_str())
    );
    let prompts = d.prompts_received();
    assert!(!prompts.is_empty(), "no prompt reached the engine");
    assert_eq!(
        prompts[0],
        format!("{}\n\n{PROMPT}", kept_request::first_prompt_line(&task)),
        "the task paragraph and the user's text, no paragraph that names the kept file"
    );
}
