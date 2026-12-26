//! Issue 1346: the clean-checkout report leaves room for a JavaScript install. A report marked the install of a package's libraries `NOT RUN`
//! with `No space left on device` under `node_modules`: the engine's own installs had left their npm cache in its home (`$HOME/.npm`, on the
//! root volume beside the report's checkout) and the report's installs filled a second one in the commands' home. The report now removes the
//! engine's npm cache before its first command, gives its commands an npm cache of its own that it empties after each command, and a command
//! that runs out of disk says how much room the volume had and which folders of the run held it.
//!
//! The whole-run tests go through the module as the product runs it, with a module in front of it that plants the engine's cache in the
//! engine's home at startup; the step tests run the module's own `run_steps`. No test fills a disk: the line of a full disk is printed by the
//! command, and the figures of a full volume are a stand-in's (`common::FullDisk`).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::BoxFuture;
use agentd::direct::Deps;
use agentd::direct::hooks::{DirectHook, Hooks, StartupCtx};
use agentd::direct::report::plan::{Plan, PlannedStep, plan};
use agentd::direct::report::progress::Progress;
use agentd::direct::report::run::RunEnv;
use agentd::direct::report::{ReportHook, Settings, run_steps};
use agentd::events::EventRecorder;
use direct_support::{Direct, Opts, RUN};
use harness_protocol::direct::{TestReport, TestReportStatus, TestStep, s3 as keys};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Instant;

// ---- the engine's npm cache, in a whole run ----------------------------------------------------------------------------------------------

/// What a module in front of the report does at startup: it is given the engine's home, its temp folder and its environment.
type Planter = Box<dyn Fn(&Path, &Path, &mut BTreeMap<String, String>) + Send + Sync>;

/// A module that plants files in the engine's home before the engine starts, as an engine's `npm ci` leaves its cache there, and keeps the two
/// folders it was given.
struct Plant {
    plant: Planter,
    seen: Mutex<Option<(PathBuf, PathBuf)>>,
}

impl DirectHook for Plant {
    fn name(&self) -> &'static str {
        "plant"
    }

    fn on_startup<'a, 'b: 'a>(
        &'a self,
        ctx: &'a mut StartupCtx<'b>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            (self.plant)(ctx.home, ctx.tmp, ctx.engine_env);
            *self.seen.lock().unwrap() = Some((ctx.home.to_path_buf(), ctx.tmp.to_path_buf()));
            Ok(())
        })
    }
}

/// The report's first command looks for the engine's npm cache from the clean checkout: the checkout is `<agent data>/report-<id>/checkout` and
/// the engine's home is `<agent data>/home`. It then passes.
const LOOK: &str = "if test -e ../../home/.npm || test -L ../../home/.npm; then echo engine-cache=there; else echo engine-cache=gone; fi; echo \"1 passed in 0.01s\"\n";

/// The engine's home and temp folder after a whole run whose report ran `test_command`, and the report. `report_tests` is the request's switch
/// of the report.
async fn run_planted(
    plant: Planter,
    test_command: &str,
    report_tests: Option<bool>,
) -> (PathBuf, PathBuf, Option<TestReport>) {
    let d = Direct::start(Opts {
        test_command: Some(test_command.to_string()),
        report_tests,
        timeout_s: 3600,
        ..Opts::default()
    })
    .await;
    let planter = Arc::new(Plant {
        plant,
        seen: Mutex::new(None),
    });
    let report = Arc::new(ReportHook::new(Settings::from_vars(&|_: &str| None)));
    let hooks = Hooks::new(vec![
        planter.clone() as Arc<dyn DirectHook>,
        report as Arc<dyn DirectHook>,
    ]);
    let deps = Deps {
        hooks: Some(hooks),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    let (home, tmp) = planter
        .seen
        .lock()
        .unwrap()
        .clone()
        .expect("the module was started");
    let report = d
        .aws
        .get(&keys::test_report_key(RUN))
        .map(|bytes| serde_json::from_slice(&bytes).unwrap());
    (home, tmp, report)
}

/// A cache as npm leaves it: `_cacache` with an index entry and a content file.
fn npm_cache_in(dir: &Path) {
    std::fs::create_dir_all(dir.join("_cacache/index-v5/ab/cd")).unwrap();
    std::fs::create_dir_all(dir.join("_cacache/content-v2/sha512/ab")).unwrap();
    std::fs::write(dir.join("_cacache/index-v5/ab/cd/entry"), "index entry\n").unwrap();
    std::fs::write(
        dir.join("_cacache/content-v2/sha512/ab/blob"),
        vec![7u8; 64 * 1024],
    )
    .unwrap();
}

/// The engine's other files: the ones the report must leave as they are, each with its bytes.
const OTHER_FILES: [(&str, &str); 4] = [
    (".m2/settings.xml", "<settings><mirrors/></settings>\n"),
    (".config/tool/settings.json", "{\"kept\": true}\n"),
    (".npmrc-notes.txt", "not the cache\n"),
    ("work/notes.txt", "the engine's own notes\n"),
];

fn plant_other_files(home: &Path, tmp: &Path) {
    for (name, text) in OTHER_FILES {
        let p = home.join(name);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, text).unwrap();
    }
    std::fs::write(tmp.join("runtime-state.txt"), "a file the session left\n").unwrap();
}

fn first_output(report: Option<&TestReport>) -> String {
    let r = report.expect("a report was uploaded");
    assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
    r.steps[0].output_tail.clone()
}

#[tokio::test(flavor = "multi_thread")]
async fn i1346_the_engines_npm_cache_is_gone_before_the_first_command_and_its_other_home_files_stay()
 {
    let (home, tmp, report) = run_planted(
        Box::new(|home, tmp, _| {
            npm_cache_in(&home.join(".npm"));
            plant_other_files(home, tmp);
        }),
        LOOK,
        None,
    )
    .await;
    let out = first_output(report.as_ref());
    assert!(
        out.contains("engine-cache=gone"),
        "the engine's npm cache was still there when the first command ran: {out}"
    );
    assert!(std::fs::symlink_metadata(home.join(".npm")).is_err());
    for (name, text) in OTHER_FILES {
        assert_eq!(
            std::fs::read_to_string(home.join(name)).unwrap(),
            text,
            "{name} of the engine's home changed"
        );
    }
    // The finished session's temp folder is emptied too (the maintainers' ruling on issue 1346; `i1346r_report_frees_the_session.rs`): the
    // container runtime keeps its files in folders of its own.
    assert!(
        tmp.is_dir() && !tmp.join("runtime-state.txt").exists(),
        "the finished session's temp folder was not emptied"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1346_a_link_in_place_of_the_engines_npm_cache_is_removed_as_a_link_and_its_target_stays()
{
    let outside = common::scratch("i1346-link-target");
    npm_cache_in(&outside);
    let target = outside.clone();
    let (home, _, report) = run_planted(
        Box::new(move |home, _, _| {
            std::os::unix::fs::symlink(&target, home.join(".npm")).unwrap();
        }),
        LOOK,
        None,
    )
    .await;
    let out = first_output(report.as_ref());
    assert!(out.contains("engine-cache=gone"), "{out}");
    assert!(
        std::fs::symlink_metadata(home.join(".npm")).is_err(),
        "the link is removed"
    );
    assert_eq!(
        std::fs::read_to_string(outside.join("_cacache/index-v5/ab/cd/entry")).unwrap(),
        "index entry\n"
    );
    assert_eq!(
        std::fs::read(outside.join("_cacache/content-v2/sha512/ab/blob")).unwrap(),
        vec![7u8; 64 * 1024],
        "the link's target stays byte for byte"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1346_links_inside_the_engines_npm_cache_are_removed_as_links_and_their_targets_stay() {
    let outside = common::scratch("i1346-inner-targets");
    std::fs::create_dir_all(outside.join("dir")).unwrap();
    std::fs::write(outside.join("dir/kept.txt"), "kept in a folder\n").unwrap();
    std::fs::write(outside.join("file.txt"), "kept file\n").unwrap();
    let target = outside.clone();
    let (home, _, report) = run_planted(
        Box::new(move |home, _, _| {
            let cache = home.join(".npm");
            npm_cache_in(&cache);
            std::os::unix::fs::symlink(target.join("dir"), cache.join("_cacache/linked-dir"))
                .unwrap();
            std::os::unix::fs::symlink(target.join("file.txt"), cache.join("linked-file")).unwrap();
        }),
        LOOK,
        None,
    )
    .await;
    let out = first_output(report.as_ref());
    assert!(out.contains("engine-cache=gone"), "{out}");
    assert!(std::fs::symlink_metadata(home.join(".npm")).is_err());
    assert_eq!(
        std::fs::read_to_string(outside.join("dir/kept.txt")).unwrap(),
        "kept in a folder\n"
    );
    assert_eq!(
        std::fs::read_to_string(outside.join("file.txt")).unwrap(),
        "kept file\n"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1346_an_npm_cache_the_engines_environment_names_inside_its_home_is_removed_too() {
    let (home, _, report) = run_planted(
        Box::new(|home, _, env| {
            let named = home.join(".cache/npm-named");
            npm_cache_in(&named);
            env.insert("npm_config_cache".to_string(), named.display().to_string());
        }),
        "if test -e ../../home/.cache/npm-named; then echo named-cache=there; else echo named-cache=gone; fi; echo \"1 passed in 0.01s\"\n",
        None,
    )
    .await;
    let out = first_output(report.as_ref());
    assert!(out.contains("named-cache=gone"), "{out}");
    assert!(
        home.join(".cache").is_dir(),
        "only the named folder goes, not the folder above it"
    );
}

/// Guard (green at the base too): a cache the engine's environment names outside the engine's home is never removed.
#[tokio::test(flavor = "multi_thread")]
async fn i1346_an_npm_cache_named_outside_the_engines_home_stays() {
    let outside = common::scratch("i1346-named-outside");
    npm_cache_in(&outside);
    let named = outside.clone();
    let (_, _, report) = run_planted(
        Box::new(move |_, _, env| {
            env.insert("npm_config_cache".to_string(), named.display().to_string());
        }),
        LOOK,
        None,
    )
    .await;
    first_output(report.as_ref());
    assert_eq!(
        std::fs::read_to_string(outside.join("_cacache/index-v5/ab/cd/entry")).unwrap(),
        "index entry\n"
    );
}

/// Guard (green at the base too): a report that is off removes nothing.
#[tokio::test(flavor = "multi_thread")]
async fn i1346_a_report_that_is_off_removes_nothing() {
    let (home, _, report) = run_planted(
        Box::new(|home, _, _| npm_cache_in(&home.join(".npm"))),
        LOOK,
        Some(false),
    )
    .await;
    assert!(report.is_none(), "no report is made: {report:?}");
    assert_eq!(
        std::fs::read_to_string(home.join(".npm/_cacache/index-v5/ab/cd/entry")).unwrap(),
        "index entry\n"
    );
}

// ---- the commands' own npm cache, and the line of a full disk ---------------------------------------------------------------------------

fn tree(label: &str, test_command: &str) -> PathBuf {
    let root = common::scratch(label).join("tree");
    let p = root.join(".ham/test-command");
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, test_command).unwrap();
    root
}

fn steps(root: &Path) -> Vec<PlannedStep> {
    match plan(root) {
        Plan::Steps(s) => s,
        Plan::NoCommand(why) => panic!("no steps: {why}"),
    }
}

fn env(work: &Path) -> RunEnv {
    RunEnv {
        sandbox: None,
        work: work.to_path_buf(),
        run_as: None,
        path: vec![PathBuf::from("/usr/bin"), PathBuf::from("/bin")],
        engine_env: BTreeMap::new(),
        engine_home: None,
        cargo_config: None,
        tmp: None,
    }
}

async fn steps_of(env: &RunEnv, root: &Path) -> Vec<TestStep> {
    let planned = steps(root);
    let progress = Progress::new(EventRecorder::new("R1", "direct"));
    let settings = Settings::from_vars(&|_: &str| None);
    let (done, _, _) = run_steps(
        env,
        &planned,
        root,
        &settings,
        Instant::now(),
        &progress,
        &[],
        &[],
    )
    .await;
    done
}

/// Three commands: the first fills the cache and fails, the second says what it found there and fills it again, the third says what it found.
const CACHE_USERS: &str = "echo \"cache=$npm_config_cache\"; mkdir -p \"$npm_config_cache/_cacache/index-v5\" && echo blob > \"$npm_config_cache/_cacache/index-v5/x\"; echo \"1 passed, 1 failed in 0.01s\"; exit 1\n\
test -d \"$npm_config_cache\" && echo \"left=$(ls -A \"$npm_config_cache\" | wc -l)\"; echo again > \"$npm_config_cache/second\"; echo \"1 passed in 0.01s\"\n\
test -d \"$npm_config_cache\" && echo \"left=$(ls -A \"$npm_config_cache\" | wc -l)\"; echo \"1 passed in 0.01s\"\n";

#[tokio::test(flavor = "multi_thread")]
async fn i1346_the_commands_npm_cache_is_the_reports_own_folder_and_is_empty_after_each_command() {
    let root = tree("i1346-cache", CACHE_USERS);
    let work = common::scratch("i1346-cache-work");
    let mut env = env(&work);
    // The session's package variables reach the commands; a cache folder the engine's environment names does not.
    env.engine_env = [
        ("npm_config_registry", "http://127.0.0.1:3128/npm/"),
        ("npm_config_cache", "/engine/home/.npm"),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v.to_string()))
    .collect();
    let done = steps_of(&env, &root).await;
    assert_eq!(done.len(), 3, "{done:?}");
    let own = work.join("npm-cache");
    assert!(
        done[0]
            .output_tail
            .lines()
            .any(|l| l == format!("cache={}", own.display())),
        "the commands' npm cache is the report's own folder: {}",
        done[0].output_tail
    );
    for (i, step) in done.iter().enumerate().skip(1) {
        assert!(
            step.output_tail.lines().any(|l| l == "left=0"),
            "command {} found what the command before it left in the cache: {}",
            i + 1,
            step.output_tail
        );
    }
    assert_eq!(done[1].exit_code, Some(0), "{}", done[1].output_tail);
    assert!(own.is_dir(), "the folder stays for the next command");
    assert_eq!(
        std::fs::read_dir(&own).unwrap().count(),
        0,
        "the cache is empty after the last command"
    );
}

/// The size of the volume that holds `dir`, in MiB, as `statvfs` reads it.
fn size_mib(dir: &Path) -> u64 {
    let s = rustix::fs::statvfs(dir).unwrap();
    s.f_blocks.saturating_mul(s.f_frsize) >> 20
}

/// The number between `before` and `after` in `text`.
fn number(text: &str, before: &str, after: &str) -> u64 {
    text.split_once(before)
        .and_then(|(_, rest)| rest.split_once(after))
        .and_then(|(n, _)| n.trim().parse().ok())
        .unwrap_or_else(|| panic!("no number between {before:?} and {after:?} in {text}"))
}

#[tokio::test(flavor = "multi_thread")]
async fn i1346_a_command_that_runs_out_of_disk_names_the_room_of_the_reports_volume_and_the_folders_that_hold_it()
 {
    let root = tree(
        "i1346-disk",
        "echo 'npm error nospc write failed: No space left on device' 1>&2; exit 1\necho \"1 passed in 0.01s\"\n",
    );
    let work = common::scratch("i1346-disk-work");
    // The engine's home and temp folder side by side, as the driver makes them in the run's agent data folder.
    let agent = common::scratch("i1346-disk-agent");
    std::fs::create_dir_all(agent.join("home/.npm")).unwrap();
    std::fs::write(agent.join("home/.npm/blob"), vec![1u8; 3 << 20]).unwrap();
    std::fs::create_dir_all(agent.join("tmp")).unwrap();
    let mut env = env(&work);
    env.engine_home = Some(agent.join("home"));
    let done = common::on_a_full_disk(steps_of(&env, &root)).await;
    assert_eq!(done.len(), 2, "{done:?}");
    let step = &done[0];
    assert!(step.is_not_run(), "{step:?}");
    assert_eq!(step.exit_code, Some(1));
    assert_eq!(
        step.not_run_reason(),
        Some(
            format!(
                "{}npm error nospc write failed: No space left on device",
                common::FULL_DISK
            )
            .as_str()
        ),
        "the reason holds the figures and the tool's words"
    );
    let disk = step.output_tail.lines().nth(1).unwrap_or_default();
    assert!(
        disk.starts_with("DISK: "),
        "the line after the reason names the disk: {}",
        step.output_tail
    );
    let free = number(disk, "DISK: ", " MiB free of ");
    let size = number(disk, " MiB free of ", " MiB");
    assert_eq!((free, size), (0, 8000), "{disk}");
    for folder in [
        "the checkout ",
        "the commands' home ",
        "the commands' npm cache ",
        "the commands' temp folder ",
        "the engine's home ",
        "the engine's temp folder ",
    ] {
        assert!(disk.contains(folder), "{folder:?} is not measured: {disk}");
    }
    assert!(
        number(disk, "the engine's home ", " MiB") >= 3,
        "the engine's home holds its 3 MiB: {disk}"
    );
    assert!(
        step.output_tail.contains("npm error nospc"),
        "what the attempt printed stays: {}",
        step.output_tail
    );
    assert_eq!(
        done[1].not_run_reason(),
        Some("skipped: the session ran out of disk in an earlier command")
    );
}

/// The machine's own figures are the ones `statvfs` gives for the volume of the folder.
#[test]
fn i1346_the_machines_figures_are_those_of_statvfs() {
    use agentd::direct::report::volumes::{Statvfs, VolumeProbe};
    let dir = common::scratch("i1346-statvfs");
    let read = Statvfs.read(&dir).unwrap();
    assert_eq!(read.size >> 20, size_mib(&dir));
    assert!(read.free <= read.size && read.free_inodes <= read.inodes);
    assert_eq!(Statvfs.read(&dir.join("missing")), None);
}

/// Guard (green at the base too): a report whose commands all pass reads word for word as before.
#[tokio::test(flavor = "multi_thread")]
async fn i1346_a_report_whose_commands_all_pass_reads_as_before() {
    let root = tree(
        "i1346-green",
        "echo \"2 passed in 0.01s\"\necho \"3 passed in 0.01s\"\n",
    );
    let work = common::scratch("i1346-green-work");
    let done = steps_of(&env(&work), &root).await;
    assert_eq!(done.len(), 2, "{done:?}");
    assert_eq!(done[0].output_tail, "2 passed in 0.01s\n");
    assert_eq!(done[1].output_tail, "3 passed in 0.01s\n");
    for step in &done {
        assert_eq!(step.exit_code, Some(0));
        assert!(!step.is_not_run());
        assert!(!step.output_truncated);
    }
    let report = TestReport {
        schema_version: 1,
        run_id: "R1".into(),
        head_sha: "a".repeat(40),
        status: TestReportStatus::Ran,
        reason: None,
        started_at: None,
        duration_ms: 1,
        steps: done,
        summary: None,
    };
    assert_eq!(
        report.summary().claim().as_deref(),
        Some("repository tests pass in a clean checkout: 3 of 3"),
        "the claim as the base writes it for these two commands"
    );
}

// ---- the line of a full disk survives agentd's later head lines (review of issue 1346) -----------------------------------------------------

const DISK_REASON: &str = "NOT RUN: ran out of disk: write failed: No space left on device";
const DISK_LINE: &str = "DISK: 0 MiB free of 100 MiB on the report's volume; the checkout 90 MiB";

/// A step that ran out of disk as `run_step_files` leaves it, with an output that fills the whole tail of `cap` bytes.
fn full_disk_step(
    command: &str,
    source: harness_protocol::direct::TestCommandSource,
    cap: usize,
) -> TestStep {
    let head = format!("{DISK_REASON}\n{DISK_LINE}\n");
    let filler = "npm error some long line of a failed install\n".repeat(cap / 40);
    let mut tail = format!("{head}{filler}");
    tail.truncate(cap);
    TestStep {
        role: harness_protocol::direct::TestStepRole::Test,
        source,
        command: command.into(),
        exit_code: Some(101),
        timed_out: false,
        duration_ms: 1,
        limit_s: None,
        counts: None,
        counts_from: Some(harness_protocol::direct::NOT_RUN_MARK.into()),
        output_tail: tail,
        output_truncated: true,
        logged: None,
    }
}

fn assert_disk_line_kept(step: &TestStep, cap: usize) {
    assert_eq!(
        step.not_run_reason(),
        Some("ran out of disk: write failed: No space left on device")
    );
    assert!(
        step.output_tail.lines().any(|l| l == DISK_LINE),
        "the DISK line is gone: {}",
        step.output_tail
    );
    assert!(step.output_tail.len() <= cap, "{}", step.output_tail.len());
}

#[test]
fn i1346_the_disk_line_stays_when_the_plan_note_of_a_cargo_workspace_is_written() {
    use agentd::direct::report::run::set_plan_note;
    use harness_protocol::direct::TestCommandSource;
    let cap = 4096;
    let mut step = full_disk_step("cargo test", TestCommandSource::Detected, cap);
    set_plan_note(&mut step, Some(14), cap);
    assert_eq!(step.plan_note_members(), Some(14), "{}", step.output_tail);
    assert_disk_line_kept(&step, cap);
}

#[test]
fn i1346_the_disk_line_stays_when_the_lines_about_the_plan_are_written() {
    use agentd::direct::report::run::set_plan_lines;
    use harness_protocol::direct::{TestCommandSource, in_place_line};
    let cap = 4096;
    let mut step = full_disk_step("npm test", TestCommandSource::Detected, cap);
    set_plan_lines(&mut step, &[in_place_line("npm test -- a.test.js", 0)], cap);
    assert!(step.in_place_of().is_some(), "{}", step.output_tail);
    assert_disk_line_kept(&step, cap);
}

#[test]
fn i1346_the_disk_line_stays_when_the_services_without_a_stand_in_are_listed() {
    use agentd::direct::report::services::set_no_stand_in_lines;
    use harness_protocol::direct::TestCommandSource;
    let cap = 4096;
    let mut step = full_disk_step("npm ci", TestCommandSource::TestCommandFile, cap);
    set_no_stand_in_lines(
        &mut step,
        &[
            "NO STAND-IN: compose service cache (redis:7 in compose.yaml) was not started: w"
                .into(),
        ],
        cap,
    );
    assert_eq!(step.no_stand_ins().len(), 1, "{}", step.output_tail);
    assert_disk_line_kept(&step, cap);
}
