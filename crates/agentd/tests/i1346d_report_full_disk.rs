//! Issue 1346: a command of the clean-checkout report that failed while the disk was full is told apart by measurement. The free bytes and the
//! free inodes of the volumes a command writes to are read before it, while it runs, when it fails and after it; the words "No space left on
//! device" count as a full disk only together with a volume below its mark, and as "may have" without one. The exit code stays
//! as the runner gave them.
//!
//! No test fills a disk: the figures come from a stand-in ([`Figures`]) that reads them from a file the test's own command writes, so a command
//! "fills the disk" by writing a small number.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::hooks::{DirectHook, Hooks};
use agentd::direct::report::plan::{Plan, plan};
use agentd::direct::report::progress::Progress;
use agentd::direct::report::run::RunEnv;
use agentd::direct::report::volumes::{DISK_RULE, DiskRule, Volume, VolumeKind, VolumeProbe};
use agentd::direct::report::{ReportHook, Settings, run_steps};
use agentd::events::EventRecorder;
use direct_support::{Direct, Opts, RUN};
use harness_protocol::direct::{
    TestReport, TestReportStatus, TestReportSummary, TestStep, s3 as keys,
};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Instant;

const MIB: u64 = 1 << 20;

/// The stand-in for the figures: `<free MiB> <free inodes>` in the file `file`, for every path of the volume the test's folders are on; `shm`
/// for `/dev/shm`. A volume of 8,000 MiB and 500,000 inodes.
#[derive(Debug)]
pub(crate) struct Figures {
    pub(crate) file: PathBuf,
    pub(crate) shm: Option<(u64, u64)>,
}

impl VolumeProbe for Figures {
    fn read(&self, path: &Path) -> Option<Volume> {
        let (device, (free, inodes)) = if path == Path::new("/dev/shm") {
            (2, self.shm?)
        } else {
            let text = std::fs::read_to_string(&self.file).ok()?;
            let mut n = text.split_whitespace().map(|n| n.parse::<u64>().unwrap());
            (1, (n.next()?, n.next()?))
        };
        Some(Volume {
            device,
            size: if device == 2 { 64 } else { 8_000 } * MIB,
            free: free * MIB,
            inodes: 500_000,
            free_inodes: inodes,
            kind: VolumeKind::Disk,
        })
    }
}

/// The room the volume has when a test starts: 5,000 MiB and 400,000 inodes.
const ROOM: &str = "5000 400000";

struct Rig {
    root: PathBuf,
    work: PathBuf,
    rule: DiskRule,
    /// The stage's variables of the report.
    vars: &'static [(&'static str, &'static str)],
}

impl Rig {
    /// A tree whose `.ham/test-command` is `commands`, with `$F` in it as the file of the figures.
    fn new(label: &str, start: &str, commands: &str) -> Self {
        Self::with_shm(label, start, commands, None)
    }

    fn with_shm(label: &str, start: &str, commands: &str, shm: Option<(u64, u64)>) -> Self {
        let base = common::scratch(label);
        let (root, work, figures) = (base.join("tree"), base.join("work"), base.join("figures"));
        std::fs::create_dir_all(root.join(".ham")).unwrap();
        std::fs::create_dir_all(&work).unwrap();
        std::fs::write(&figures, start).unwrap();
        std::fs::write(
            root.join(".ham/test-command"),
            commands.replace("$F", &figures.display().to_string()),
        )
        .unwrap();
        let probe = Arc::new(Figures { file: figures, shm });
        Self {
            root,
            work,
            rule: DiskRule { probe, low_mb: 512 },
            vars: &[],
        }
    }

    async fn steps(&self) -> Vec<TestStep> {
        let env = RunEnv {
            sandbox: None,
            work: self.work.clone(),
            run_as: None,
            path: vec![PathBuf::from("/usr/bin"), PathBuf::from("/bin")],
            engine_env: BTreeMap::new(),
            engine_home: None,
            cargo_config: None,
            tmp: None,
        };
        let Plan::Steps(planned) = plan(&self.root) else {
            panic!("no steps");
        };
        let progress = Progress::new(EventRecorder::new("R1", "direct"));
        let var = |k: &str| self.vars.iter().find(|(name, _)| *name == k);
        let settings = Settings::from_vars(&|k: &str| var(k).map(|(_, v)| v.to_string()));
        let steps = run_steps(
            &env,
            &planned,
            &self.root,
            &settings,
            Instant::now(),
            &progress,
            &[],
            &[],
        );
        DISK_RULE.scope(self.rule.clone(), steps).await.0
    }
}

fn summary_of(steps: Vec<TestStep>) -> TestReportSummary {
    let report = TestReport {
        schema_version: 1,
        run_id: "R1".into(),
        head_sha: "a".repeat(40),
        status: TestReportStatus::Ran,
        reason: None,
        started_at: None,
        duration_ms: 1,
        steps,
        summary: None,
    };
    report.validate("R1", &"a".repeat(40)).unwrap();
    report.summary()
}

// ---- a runner that reports failed tests on a full disk ------------------------------------------------------------------------------------

/// The ruling's case: the runner reports failed tests, the output names the full disk and the volume is below its mark. The exit code
/// stays, and the sentence and the details say that the disk was full, with the volume, the bytes and the inodes.
#[tokio::test(flavor = "multi_thread")]
async fn i1346d_failed_tests_on_a_full_disk_say_that_the_disk_was_full() {
    let rig = Rig::new(
        "i1346d-failed",
        ROOM,
        "echo '0 400000' > $F; echo 'OSError: [Errno 28] No space left on device'; echo '1 passed, 2 failed in 0.01s'; exit 1\n",
    );
    let done = rig.steps().await;
    assert_eq!(done[0].exit_code, Some(1));
    assert_eq!(done[0].counts, None, "{:?}", done[0]);
    let s = summary_of(done);
    assert_eq!(s.claim(), None);
    let sentence = s.sentence();
    let full = "room on the disk (it was full when the command failed, with 0 of 8000 MiB and 400000 of 500000 inodes free on the report's volume)";
    assert!(sentence.contains(full), "{sentence}");
    assert!(
        sentence.contains("exited 1") && sentence.contains("test counts could not be read"),
        "{sentence}"
    );
    assert!(s.details[0].contains(full), "{:?}", s.details);
    assert!(
        s.details[0].contains("before it 5000 MiB and 400000 inodes were free"),
        "{:?}",
        s.details
    );
}

/// A disk with bytes and no inode left is full too.
#[tokio::test(flavor = "multi_thread")]
async fn i1346d_a_volume_without_inodes_is_full() {
    let rig = Rig::new(
        "i1346d-inodes",
        ROOM,
        "echo '4000 3' > $F; echo 'mkdir: No space left on device'; echo '1 passed, 2 failed in 0.01s'; exit 1\n",
    );
    let sentence = summary_of(rig.steps().await).sentence();
    assert!(
        sentence.contains(
            "it was full when the command failed, with 4000 of 8000 MiB and 3 of 500000 inodes free"
        ),
        "{sentence}"
    );
}

/// By measurement and not by its text: no word about the disk in the output, and the volume has nothing left when the command fails.
#[tokio::test(flavor = "multi_thread")]
async fn i1346d_a_full_disk_the_output_does_not_name_is_named_by_measurement() {
    let rig = Rig::new(
        "i1346d-silent",
        ROOM,
        "echo '0 400000' > $F; echo '1 passed, 2 failed in 0.01s'; exit 1\n",
    );
    let sentence = summary_of(rig.steps().await).sentence();
    assert!(
        sentence.contains("it was full when the command failed"),
        "{sentence}"
    );
}

/// A command that filled the disk and tidied up before it ended: the reading at its words, or while it ran, counts.
#[tokio::test(flavor = "multi_thread")]
async fn i1346d_a_disk_that_was_full_only_while_the_command_ran_is_named() {
    let rig = Rig::new(
        "i1346d-while",
        ROOM,
        "echo '0 400000' > $F; echo 'No space left on device'; sleep 2.5; echo '5000 400000' > $F; echo '1 passed, 2 failed in 0.01s'; exit 1\n",
    );
    let sentence = summary_of(rig.steps().await).sentence();
    assert!(
        sentence.contains("it was full while the command ran, with 0 of 8000 MiB"),
        "{sentence}"
    );
}

/// The words alone say "may have", with the figures that speak against it.
#[tokio::test(flavor = "multi_thread")]
async fn i1346d_the_words_with_room_on_every_volume_say_may_have() {
    let rig = Rig::new(
        "i1346d-words",
        ROOM,
        "echo 'No space left on device'; echo '1 passed, 2 failed in 0.01s'; exit 1\n",
    );
    let done = rig.steps().await;
    assert_eq!(done[0].counts, None);
    let sentence = summary_of(done).sentence();
    assert!(
        sentence.contains("it may have been full, by the command's words alone, with 5000 of 8000 MiB and 400000 of 500000 inodes free on the report's volume"),
        "{sentence}"
    );
    assert!(!sentence.contains("was full"), "{sentence}");
}

/// Another volume than the report's own is named by its folder: a full `/dev/shm`, whose mark is an eighth of its size.
#[tokio::test(flavor = "multi_thread")]
async fn i1346d_a_full_shared_memory_folder_is_named() {
    let rig = Rig::with_shm(
        "i1346d-shm",
        ROOM,
        "echo 'No space left on device'; echo '1 passed, 2 failed in 0.01s'; exit 1\n",
        Some((1, 400_000)),
    );
    let sentence = summary_of(rig.steps().await).sentence();
    assert!(
        sentence.contains(
            "with 1 of 64 MiB and 400000 of 500000 inodes free on the volume of /dev/shm"
        ),
        "{sentence}"
    );
}

/// Guards (green at the base too): a failure with room and no words, or with a volume that is low and not empty, is the repository's own; and
/// a command that passes is a pass whatever the volume shows.
#[tokio::test(flavor = "multi_thread")]
async fn i1346d_a_failure_with_room_and_a_pass_read_as_before() {
    for (label, figures) in [("i1346d-plain", ROOM), ("i1346d-lowish", "400 400000")] {
        let rig = Rig::new(
            label,
            figures,
            "echo '1 passed, 2 failed in 0.01s'; exit 1\n",
        );
        let done = rig.steps().await;
        assert_eq!(done[0].output_tail, "1 passed, 2 failed in 0.01s\n");
        assert!(!summary_of(done).sentence().contains("disk"));
    }
    let rig = Rig::new(
        "i1346d-pass",
        "0 0",
        "echo 'handled: No space left on device'; echo '2 passed in 0.01s'\n",
    );
    let s = summary_of(rig.steps().await);
    assert_eq!((s.claim(), s.all_exit_zero), (None, true));
}

// ---- the commands behind it, and a setup line ---------------------------------------------------------------------------------------------

/// The commands behind a failure on a disk that is still full are not started; on a disk that has room again they run.
#[tokio::test(flavor = "multi_thread")]
async fn i1346d_the_commands_behind_it_run_only_when_the_disk_has_room_again() {
    let fails = "echo '0 400000' > $F; echo 'No space left on device'; echo '1 passed, 2 failed in 0.01s'; exit 1";
    let still = Rig::new(
        "i1346d-still",
        ROOM,
        &format!("{fails}\necho '3 passed in 0.01s'\n"),
    );
    let done = still.steps().await;
    assert_eq!(
        done[1].not_run_reason(),
        Some("skipped: the session ran out of disk in an earlier command")
    );
    let again = fails.replace("exit 1", "sleep 1; echo '5000 400000' > $F; exit 1");
    let room = Rig::new(
        "i1346d-again",
        ROOM,
        &format!("{again}\necho '3 passed in 0.01s'\n"),
    );
    assert_eq!(room.steps().await[1].counts, None);
}

/// An ordinary failure in front of it does not hide it: the sentence speaks of the first failed command, and says that a later one had no room.
#[tokio::test(flavor = "multi_thread")]
async fn i1346d_an_earlier_failure_does_not_hide_the_full_disk_of_a_later_command() {
    for (label, end) in [
        ("i1346d-later", "echo '1 passed, 2 failed in 0.01s'; exit 1"),
        (
            "i1346d-later-not-run",
            "echo 'No space left on device'; exit 1",
        ),
    ] {
        let commands =
            format!("echo '4 passed, 1 failed in 0.01s'; exit 1\necho '0 400000' > $F; {end}\n");
        let done = Rig::new(label, ROOM, &commands).steps().await;
        assert_eq!((done[0].exit_code, done[0].counts), (Some(1), None));
        let sentence = summary_of(done).sentence();
        assert!(
            sentence.contains("room on the disk for the later command `echo '0 400000'")
                && sentence.contains("0 of 8000 MiB and 400000 of 500000 inodes free"),
            "{sentence}"
        );
    }
}

/// A setup line that ends on a full disk is not run with the volume, the bytes and the inodes in its reason, so the sentence has them, also
/// when its output does not name the disk.
#[tokio::test(flavor = "multi_thread")]
async fn i1346d_a_setup_line_on_a_full_disk_names_the_figures() {
    for words in [
        "cp: write failed: No space left on device",
        "install failed",
    ] {
        let rig = Rig::new(
            "i1346d-setup",
            ROOM,
            &format!(
                "setup: echo '7 400000' > $F; echo '{words}'; exit 1\necho '3 passed in 0.01s'\n"
            ),
        );
        let done = rig.steps().await;
        assert_eq!(done[0].exit_code, Some(1));
        assert!(done[1].is_not_run(), "{:?}", done[1]);
        assert!(done[0].output_tail.lines().any(|l| l.starts_with("DISK: ")));
        let sentence = summary_of(done).sentence();
        assert!(
            sentence.contains("(ran out of disk (7 of 8000 MiB and 400000 of 500000 inodes free on the report's volume)"),
            "{sentence}"
        );
    }
}

/// A setup line whose words alone name the disk: "may have", and the commands that need it do not run.
#[tokio::test(flavor = "multi_thread")]
async fn i1346d_a_setup_line_with_the_words_alone_may_have_run_out_of_disk() {
    let rig = Rig::new(
        "i1346d-setup-words",
        ROOM,
        "setup: echo 'No space left on device'; exit 1\necho '3 passed in 0.01s'\n",
    );
    let done = rig.steps().await;
    assert!(done[1].is_not_run(), "{:?}", done[1]);
    let sentence = summary_of(done).sentence();
    assert!(
        sentence.contains("(may have run out of disk (exit 1; 5000 of 8000 MiB and 400000 of 500000 inodes free on the report's volume)"),
        "{sentence}"
    );
}

// ---- the room before the first command, and where the report's folders go -----------------------------------------------------------------

/// The figures of a whole run's volumes: the workspace volume (`mnt-workspace`) and every other path.
#[derive(Debug)]
pub(crate) struct Two {
    pub(crate) data_mib: u64,
    pub(crate) workspace_mib: u64,
    pub(crate) workspace: VolumeKind,
}

impl VolumeProbe for Two {
    fn read(&self, path: &Path) -> Option<Volume> {
        let on_workspace = path.components().any(|c| c.as_os_str() == "mnt-workspace");
        let (device, free, kind) = if on_workspace {
            (2, self.workspace_mib, self.workspace)
        } else {
            (1, self.data_mib, VolumeKind::Disk)
        };
        Some(Volume {
            device,
            size: 100_000 * MIB,
            free: free * MIB,
            inodes: 500_000,
            free_inodes: 400_000,
            kind,
        })
    }
}

/// A whole run on `volumes`, whose stage has `limit_mb` as its workspace limit, and its report.
pub(crate) async fn run_on(
    volumes: Two,
    limit_mb: u64,
    test_command: &str,
) -> (Direct, TestReport) {
    let d = Direct::start(Opts {
        test_command: Some(test_command.to_string()),
        timeout_s: 3600,
        edit_cfg: Some(Box::new(move |c| {
            c.direct.workspace_limit_mb = limit_mb;
        })),
        ..Opts::default()
    })
    .await;
    let report =
        ReportHook::new(Settings::from_vars(&|_: &str| None)).with_volumes(Arc::new(volumes));
    let deps = Deps {
        hooks: Some(Hooks::new(vec![Arc::new(report) as Arc<dyn DirectHook>])),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    let bytes = d
        .aws
        .get(&keys::test_report_key(RUN))
        .expect("a report was uploaded");
    let report = serde_json::from_slice(&bytes).unwrap();
    (d, report)
}

/// Below the mark before the first command: the report says so first (an event before the event of the first command, the log and the first
/// step), with the five largest folders and their sizes, and then tries anyway.
#[tokio::test(flavor = "multi_thread")]
async fn i1346d_little_room_before_the_first_command_is_said_first_and_the_commands_run() {
    let low = Two {
        data_mib: 300,
        workspace_mib: 300,
        workspace: VolumeKind::Disk,
    };
    let (d, r) = run_on(low, 960, "setup: true\necho '3 passed in 0.01s'\n").await;
    assert_eq!(r.steps[1].counts, None, "it tries anyway: {r:?}");
    let events = d.aws.events();
    let said: Vec<(usize, String)> = events
        .iter()
        .enumerate()
        .filter(|(_, (_, v))| v["reason"] == "disk_low")
        .map(|(i, (_, v))| (i, v["detail"].as_str().unwrap().to_string()))
        .collect();
    let report_rows: Vec<&(usize, String)> = said
        .iter()
        .filter(|(_, t)| t.contains("test report"))
        .collect();
    assert_eq!(report_rows.len(), 2, "{said:?}");
    let first_command = events
        .iter()
        .position(|(_, v)| v["kind"] == "report" && v["state"] == "running")
        .unwrap();
    assert!(report_rows.iter().all(|(i, _)| *i < first_command));
    assert!(
        report_rows[0]
            .1
            .contains("300 of 100000 MiB and 400000 of 500000 inodes free"),
        "{said:?}"
    );
    // The run screen cuts a notice at 160 characters.
    assert!(
        report_rows.iter().all(|(_, t)| t.chars().count() <= 160),
        "{said:?}"
    );
    let line = r.steps[0]
        .output_tail
        .lines()
        .find(|l| l.starts_with("DISK: before the first command"))
        .unwrap_or_else(|| panic!("no line on the first step: {r:?}"));
    assert_eq!(line.matches(" MiB").count(), 1 + 5, "five folders: {line}");
    assert!(d.log.lines().iter().any(|l| l.contains(line)));
}

/// Where the first command ran.
const WHERE: &str = "echo \"dir=$PWD\"; echo \"tmp=$TMPDIR\"; echo '1 passed in 0.01s'\n";

fn said_of<'a>(r: &'a TestReport, key: &str) -> &'a str {
    let tail = &r.steps[0].output_tail;
    tail.lines()
        .find_map(|l| l.strip_prefix(key))
        .unwrap_or_else(|| panic!("no {key} in {tail}"))
}

/// A stage whose workspace is a volume with a real figure (its workspace limit is 0): the report's folders go where more room is, and what
/// the report made on the workspace volume is gone when it ends.
#[tokio::test(flavor = "multi_thread")]
async fn i1346d_the_reports_folders_go_to_the_volume_with_more_room() {
    let roomy = Two {
        data_mib: 9_000,
        workspace_mib: 90_000,
        workspace: VolumeKind::Disk,
    };
    let (d, r) = run_on(roomy, 0, WHERE).await;
    let dir = PathBuf::from(said_of(&r, "dir="));
    let run_folder = d.app.cfg.workspace_root.join(RUN);
    assert!(dir.starts_with(&run_folder), "{}", dir.display());
    assert!(!dir.exists(), "left behind: {}", dir.display());
    assert!(
        run_folder.join("direct/repo/.git").exists(),
        "the work tree stays"
    );
}

/// Guards (green at the base too): the data folder keeps the report when it has more room, when the workspace is the session storage with its
/// own limit, and when it is a network file system.
#[tokio::test(flavor = "multi_thread")]
async fn i1346d_the_data_folder_keeps_the_report_when_the_workspace_is_not_allowed_or_smaller() {
    for (workspace_mib, workspace, limit_mb) in [
        (5_000, VolumeKind::Disk, 0),
        (90_000, VolumeKind::Disk, 960),
        (90_000, VolumeKind::Network, 0),
    ] {
        let volumes = Two {
            data_mib: 9_000,
            workspace_mib,
            workspace,
        };
        let (d, r) = run_on(volumes, limit_mb, WHERE).await;
        let dir = PathBuf::from(said_of(&r, "dir="));
        assert!(dir.starts_with(d.agent_data()), "{}", dir.display());
    }
}

// ---- the edges ----------------------------------------------------------------------------------------------------------------------------

/// A command that fails with failed tests on a full disk.
const FAILS_FULL: &str = "echo '0 400000' > $F; echo 'No space left on device'; echo '1 passed, 2 failed in 0.01s'; exit 1\n";

fn report_with(steps: Vec<TestStep>) -> TestReport {
    TestReport {
        schema_version: 1,
        run_id: "R1".into(),
        head_sha: "a".repeat(40),
        status: TestReportStatus::Ran,
        reason: None,
        started_at: None,
        duration_ms: 1,
        steps,
        summary: None,
    }
}

/// A report that is stored without the commands' output (the store refused the whole one, which a full disk makes likely) still says it.
#[tokio::test(flavor = "multi_thread")]
async fn i1346d_a_report_stored_without_the_output_still_names_the_full_disk() {
    use agentd::direct::report::store::without_outputs;
    let setup = format!(
        "setup: {}echo '3 passed in 0.01s'\n",
        FAILS_FULL.replace("1 passed, 2 failed", "install")
    );
    for (label, commands) in [("i1346d-short", FAILS_FULL), ("i1346d-short-setup", &setup)] {
        let whole = report_with(Rig::new(label, ROOM, commands).steps().await);
        let short = without_outputs(&whole);
        assert_eq!(short.summary().sentence(), whole.summary().sentence());
        assert!(short.summary().sentence().contains("0 of 8000 MiB"));
        assert!(
            !short.steps[0]
                .output_tail
                .contains("No space left on device'; echo")
        );
        assert!(short.steps[0].output_truncated);
    }
}

/// A module in front of the report that takes the bundle away, so the clean checkout fails.
struct NoBundle;

impl DirectHook for NoBundle {
    fn name(&self) -> &'static str {
        "no-bundle"
    }

    fn on_report<'a>(
        &'a self,
        r: &'a agentd::direct::hooks::Report<'a>,
    ) -> agentd::BoxFuture<'a, ()> {
        Box::pin(async move { std::fs::remove_file(r.bundle).unwrap() })
    }
}

/// A clean checkout that fails on a volume below its mark says so with the figures and the largest folders.
#[tokio::test(flavor = "multi_thread")]
async fn i1346d_a_checkout_that_fails_without_room_names_the_figures() {
    let d = Direct::start(Opts {
        test_command: Some("echo '3 passed in 0.01s'\n".to_string()),
        timeout_s: 3600,
        ..Opts::default()
    })
    .await;
    let low = Two {
        data_mib: 3,
        workspace_mib: 3,
        workspace: VolumeKind::Disk,
    };
    let report = ReportHook::new(Settings::from_vars(&|_: &str| None)).with_volumes(Arc::new(low));
    let hooks: Vec<Arc<dyn DirectHook>> = vec![Arc::new(NoBundle), Arc::new(report)];
    let deps = Deps {
        hooks: Some(Hooks::new(hooks)),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    let bytes = d.aws.get(&keys::test_report_key(RUN)).unwrap();
    let r: TestReport = serde_json::from_slice(&bytes).unwrap();
    assert_eq!(r.status, TestReportStatus::NotRun);
    let sentence = r.summary().sentence();
    assert!(
        sentence.contains("the clean checkout failed: ")
            && sentence.contains(
                "3 of 100000 MiB and 400000 of 500000 inodes free on the report's volume"
            )
            && sentence.contains("the largest folders: "),
        "{sentence}"
    );
}

/// An install that failed in front of it for a reason of its own leads the sentence, which then speaks of the commands that ran:
/// a command whose tests failed on a full disk is one of them, and the sentence and its line in the details name the disk.
#[tokio::test(flavor = "multi_thread")]
async fn i1346d_a_failed_install_in_front_does_not_turn_it_into_plain_failed_tests() {
    use agentd::direct::report::run::tell_full_disks;
    use harness_protocol::direct::TestStepRole;
    let mut steps = Rig::new("i1346d-install", ROOM, FAILS_FULL).steps().await;
    let mut install = steps[0].clone();
    install.role = TestStepRole::Setup;
    install.command = "npm ci".into();
    install.counts = None;
    install.output_tail = "npm error 404\n".into();
    steps.insert(0, install);
    tell_full_disks(&mut steps, 4096);
    assert_eq!((steps[1].exit_code, steps[1].counts), (Some(1), None));
    let s = summary_of(steps);
    let sentence = s.sentence();
    assert!(
        sentence.contains("test counts could not be read")
            && sentence.contains(" The disk was full when `"),
        "{sentence}"
    );
    assert!(
        s.details
            .iter()
            .any(|d| d
                .contains("exit 1, counts not read; it ran without room on the disk (it was full")),
        "{:?}",
        s.details
    );
}

/// A shared folder that is full counts only when the output names the full disk: whether the command writes there is not known, so a failure
/// that says nothing about the disk stays the repository's own.
#[tokio::test(flavor = "multi_thread")]
async fn i1346d_a_full_shared_folder_the_output_does_not_name_explains_nothing() {
    let rig = Rig::with_shm(
        "i1346d-shm-silent",
        ROOM,
        "echo '1 passed, 2 failed in 0.01s'; exit 1\n",
        Some((0, 400_000)),
    );
    let done = rig.steps().await;
    assert_eq!(done[0].output_tail, "1 passed, 2 failed in 0.01s\n");
}

// ---- the maintainer review ----------------------------------------------------------------------------------------------------------------

/// `step`, a test command's result, behind an install that failed for a reason of its own.
fn behind_a_failed_install(step: TestStep) -> Vec<TestStep> {
    let mut install = step.clone();
    install.role = harness_protocol::direct::TestStepRole::Setup;
    install.command = "npm ci".into();
    install.counts = None;
    install.output_tail = "npm error 404\n".into();
    vec![install, step]
}

/// The words alone hide no failed test: behind a failed install the command stays one that ran.
#[tokio::test(flavor = "multi_thread")]
async fn i1346d_the_words_alone_turn_no_failed_tests_into_not_run() {
    use agentd::direct::report::run::tell_full_disks;
    let commands = "echo 'No space left on device'; echo '1 passed, 2 failed in 0.01s'; exit 1\n";
    let done = Rig::new("i1346d-words-behind", ROOM, commands)
        .steps()
        .await;
    let mut steps = behind_a_failed_install(done[0].clone());
    tell_full_disks(&mut steps, 4096);
    assert!(!steps[1].is_not_run(), "{}", steps[1].output_tail);
    assert_eq!(steps[1].counts, None);
}

/// A command whose tests failed on a full disk keeps its exit code in the line EVIDENCE.md prints, beside the figures.
#[tokio::test(flavor = "multi_thread")]
async fn i1346d_the_details_keep_the_exit_code_of_a_command_on_a_full_disk() {
    use agentd::direct::report::run::tell_full_disks;
    let done = Rig::new("i1346d-kept-counts", ROOM, FAILS_FULL)
        .steps()
        .await;
    let mut steps = behind_a_failed_install(done[0].clone());
    tell_full_disks(&mut steps, 4096);
    let details = summary_of(steps).details;
    assert!(
        details
            .iter()
            .any(|d| d.contains("exit 1, counts not read;") && d.contains("with 0 of 8000 MiB")),
        "{details:?}"
    );
}

/// Failed tests that only the runner's file tells, and no line of the output, keep the command one that ran, with its exit code and its counts.
#[tokio::test(flavor = "multi_thread")]
async fn i1346d_the_details_keep_the_exit_code_and_the_counts_of_a_command_on_a_full_disk() {
    use agentd::direct::report::run::tell_full_disks;
    let rig = Rig::new("i1346d-kept-file", ROOM, "./cargo nextest run\n");
    common::nextest_stand_in(
        &rig.root,
        &common::nextest_results(&[[3, 0, 0, 2]]),
        "echo '0 400000' > ../figures; echo 'No space left on device'; exit 1\n",
    );
    let mut steps = behind_a_failed_install(rig.steps().await.remove(0));
    tell_full_disks(&mut steps, 4096);
    assert!(!steps[1].is_not_run(), "{:?}", steps[1]);
    let details = summary_of(steps).details;
    assert!(
        details
            .iter()
            .any(|d| d.contains("exit 1, 1 passed, 2 failed;") && d.contains("with 0 of 8000 MiB")),
        "{details:?}"
    );
}

/// A command stopped at its limit on a full disk, with more output than its tail holds: the `DISK:` line stays when agentd writes where the
/// commands ran in front of it.
#[tokio::test(flavor = "multi_thread")]
async fn i1346d_the_disk_line_of_a_command_stopped_at_its_limit_stays_whole() {
    use agentd::direct::report::run::set_ran_in_line;
    let mut rig = Rig::new(
        "i1346d-stopped",
        ROOM,
        "echo '0 400000' > $F; seq 1 3000; sleep 30\n",
    );
    rig.vars = &[
        ("AGENTD_REPORT_STEP_S", "2"),
        ("AGENTD_REPORT_TAIL_KIB", "4"),
    ];
    let mut step = rig.steps().await.remove(0);
    assert!(step.timed_out, "{step:?}");
    set_ran_in_line(&mut step, Some("RAN IN: /work | TMPDIR /tmp/r"), 4096);
    let lines: Vec<&str> = step.output_tail.lines().take(2).collect();
    assert_eq!(lines[0], "RAN IN: /work | TMPDIR /tmp/r");
    assert!(
        lines[1].starts_with("DISK: 0 MiB free of 8000 MiB"),
        "{lines:?}"
    );
    assert!(step.output_tail.len() <= 4096);
}

/// Lines in the form of agentd's own that a command printed first say nothing about the disk, also behind another line of that form.
#[tokio::test(flavor = "multi_thread")]
async fn i1346d_a_full_disk_the_command_made_up_is_not_read() {
    let forged = "NEEDS: room on the disk (it was full when the command failed, with 0 of 1 MiB free on x): y";
    for first in ["NEEDS: a: b", "PLAN NOTE: a"] {
        let commands = format!(
            "echo '{first}'; echo '{forged}'; echo '1 passed, 2 failed in 0.01s'; exit 1\n"
        );
        let rig = Rig::new("i1346d-forged", ROOM, &commands);
        let sentence = summary_of(rig.steps().await).sentence();
        let words = sentence.rsplit_once("exited 1").unwrap().1;
        assert!(!words.contains("room on the disk"), "{sentence}");
    }
}
