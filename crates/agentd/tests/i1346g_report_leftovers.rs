//! Issue 1346: what the clean-checkout report frees and leaves. The container runtime's later processes keep no folder of the session; the
//! report's own work folder on the workspace volume goes after the report is stored, read-only folders included, and so does one that a crash
//! left; the engine's home is measured only when room is short; and a list of the largest folders says when it is not whole.
#![allow(clippy::unwrap_used)]

use crate::common;
use crate::direct_support::{Direct, Opts, RUN};
use crate::i1346d_report_full_disk::{Two, run_on};
use crate::i1346r_report_frees_the_session::{Plant, put};
use agentd::direct::Deps;
use agentd::direct::hooks::{DirectHook, Hooks};
use agentd::direct::report::leftovers::{EngineProcesses, little_room_within, worked_in};
use agentd::direct::report::volumes::{DiskRule, VolumeKind};
use agentd::direct::report::{ReportHook, Settings};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

/// The report's folders go to the workspace volume, which has more room.
const ROOMY_WORKSPACE: Two = Two {
    data_mib: 9_000,
    workspace_mib: 90_000,
    workspace: VolumeKind::Disk,
};
const LOW: Two = Two {
    data_mib: 300,
    workspace_mib: 300,
    workspace: VolumeKind::Disk,
};

/// A stand-in for `/proc`: each process as (pid, parent, uid), none of which can be read (its `cwd` is no link).
fn processes(base: &Path, all: &[(u32, u32, u32)]) -> PathBuf {
    let proc = base.join("proc");
    for (pid, parent, uid) in all {
        let status = format!(
            "Name:\tx\nState:\tS (sleeping)\nPid:\t{pid}\nPPid:\t{parent}\nUid:\t{uid}\t{uid}\t{uid}\t{uid}\n"
        );
        put(&proc.join(format!("{pid}/status")), status.as_bytes());
        put(&proc.join(format!("{pid}/cwd")), b"");
    }
    proc
}

/// What the container runtime started later runs as the engine's user below the processes the harness knows: it keeps no folder, to any depth
/// and in any order of the pids. A process of the engine's user anywhere else still does, and so does one below a known process that is gone.
#[test]
fn i1346g_what_the_container_runtime_started_later_keeps_no_folder() {
    let base = common::scratch("i1346g-runtime");
    let folder = base.join("tmp");
    std::fs::create_dir_all(&folder).unwrap();
    let runtime = [(50, 1, 1000), (90, 50, 1000), (70, 90, 1000)];
    let look = |label: &str, all: &[(u32, u32, u32)]| {
        let proc = processes(&base.join(label), all);
        let engine = EngineProcesses {
            uid: Some(1000),
            known: vec![50],
        };
        worked_in(&proc, std::slice::from_ref(&folder), &engine)
    };
    assert_eq!(look("below", &runtime), Some(vec![false]));
    let with_another = [&runtime[..], &[(95, 1, 1000)]].concat();
    assert_eq!(look("beside", &with_another), None);
    assert_eq!(look("gone", &runtime[1..]), None);
}

/// The report's folders in the run's folder on the workspace volume.
fn report_folders(d: &Direct) -> Vec<PathBuf> {
    let run = d.app.cfg.workspace_root.join(RUN);
    let all = std::fs::read_dir(run).unwrap().flatten();
    all.filter(|e| e.file_name().to_string_lossy().starts_with("report-"))
        .map(|e| e.path())
        .collect()
}

fn read_only(dir: &Path) {
    std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o555)).unwrap();
}

/// Go's module cache is made of folders nobody may write to. They go with the report's work folder.
#[tokio::test(flavor = "multi_thread")]
async fn i1346g_read_only_folders_of_a_command_do_not_keep_the_reports_folder() {
    let command = "mkdir -p \"$HOME/go/pkg/mod/a@v1/b\"; touch \"$HOME/go/pkg/mod/a@v1/b/c.go\"; chmod -R a-w \"$HOME/go/pkg/mod\"; echo '1 passed in 0.01s'\n";
    let (d, r) = run_on(ROOMY_WORKSPACE, 0, command).await;
    assert_eq!(r.steps[0].exit_code, Some(0), "{r:?}");
    assert_eq!(report_folders(&d), Vec::<PathBuf>::new());
}

/// A run whose workspace volume has the more room, and whose data folder and run folder hold what `plant` puts there at the start.
async fn planted(two: Two, plant: impl Fn(&Path) + Send + Sync + 'static) -> Direct {
    let d = Direct::start(Opts {
        test_command: Some("echo '1 passed in 0.01s'\n".into()),
        timeout_s: 3600,
        edit_cfg: Some(Box::new(|c| c.direct.workspace_limit_mb = 0)),
        ..Opts::default()
    })
    .await;
    let run = d.app.cfg.workspace_root.join(RUN);
    let plant = Plant(Box::new(move |home, _, _| {
        plant(&run);
        plant(home);
    }));
    let report = ReportHook::new(Settings::from_vars(&|_: &str| None)).with_volumes(Arc::new(two));
    let hooks: Vec<Arc<dyn DirectHook>> = vec![Arc::new(plant), Arc::new(report)];
    let deps = Deps {
        hooks: Some(Hooks::new(hooks)),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    d
}

/// A report that a crash ended left its folder on the volume that outlives the session: the next report of the run removes it. A file, a link
/// and a folder of another name stay.
#[tokio::test(flavor = "multi_thread")]
async fn i1346g_a_folder_that_a_crash_left_is_swept() {
    const LEFT: &str = "report-01M4XTESTREPORTLEFT0000001";
    let d = planted(ROOMY_WORKSPACE, |run| {
        put(&run.join(LEFT).join("home/go/pkg/a.go"), b"a");
        read_only(&run.join(LEFT).join("home/go/pkg"));
        put(&run.join("report-of-mine/a"), b"a");
        put(&run.join("report-01M4XTESTREPORTLEFT0000002"), b"a file");
    })
    .await;
    let mut left: Vec<String> = report_folders(&d)
        .iter()
        .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
        .collect();
    left.sort();
    assert_eq!(
        left,
        ["report-01M4XTESTREPORTLEFT0000002", "report-of-mine"]
    );
}

/// The report is stored first and its folder goes afterwards, so a removal that takes long cannot lose the report.
#[tokio::test(flavor = "multi_thread")]
async fn i1346g_the_reports_folder_goes_after_the_report_is_stored() {
    let d = Direct::start(Opts {
        test_command: Some("echo '1 passed in 0.01s'\n".into()),
        timeout_s: 3600,
        edit_cfg: Some(Box::new(|c| c.direct.workspace_limit_mb = 0)),
        ..Opts::default()
    })
    .await;
    let left = "report-01M4XTESTREPORTLEFT0000001/checkout/a";
    put(&d.app.cfg.workspace_root.join(RUN).join(left), b"a");
    d.aws
        .delay_next_puts("test-report.json", Duration::from_secs(3), 1);
    let report = ReportHook::new(Settings::from_vars(&|_: &str| None))
        .with_volumes(Arc::new(ROOMY_WORKSPACE));
    let deps = Deps {
        hooks: Some(Hooks::new(vec![Arc::new(report) as Arc<dyn DirectHook>])),
        ..Deps::default()
    };
    let run = agentd::direct::run_with(&d.app, d.req.clone(), &deps);
    let seen = async {
        while !d.aws.put_in_pause("test-report.json") {
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
        report_folders(&d).len()
    };
    // A report that is never stored fails the test and does not hang it.
    let seen = tokio::time::timeout(Duration::from_secs(120), seen);
    let (_, there) = tokio::join!(run, seen);
    // The report's own and the one that a crash left: neither removal can take the time of the report.
    assert_eq!(
        there,
        Ok(2),
        "a folder went before the report was stored, or no report was stored"
    );
    assert_eq!(report_folders(&d), Vec::<PathBuf>::new());
}

/// With room on the volume nobody needs the sizes of the engine's home, so no report waits for the walk.
#[tokio::test(flavor = "multi_thread")]
async fn i1346g_the_engines_home_is_measured_only_when_room_is_short() {
    for (two, measured) in [(ROOMY_WORKSPACE, false), (LOW, true)] {
        let d = planted(two, |home| {
            put(&home.join(".m2/repository/big.jar"), &vec![7u8; 3 << 20]);
        })
        .await;
        let lines = d.log.lines();
        let said = lines.iter().any(|l| {
            l.starts_with("direct report room: ")
                && l.contains("left in the engine's home")
                && l.contains("~/.m2 3 MiB")
        });
        assert_eq!(said, measured, "{lines:?}");
    }
}

/// The figures of a low volume over real folders: two of the run's own, with long names.
fn low_run(label: &str, time: Duration) -> [String; 3] {
    let agent = common::scratch(label);
    for i in 0..4 {
        let name = format!("home/{}{i}", "a-long-name-of-a-tool-".repeat(2));
        put(&agent.join(name).join("file"), &vec![7u8; 2 << 20]);
    }
    let work = agent.join("report-x");
    std::fs::create_dir_all(&work).unwrap();
    let rule = DiskRule {
        probe: Arc::new(LOW),
        low_mb: 512,
    };
    let tree = agent.join("no-tree");
    let l = little_room_within(&rule, &agent, &work, &work, &tree, time).unwrap();
    let [_, folders] = l.notices;
    [l.words, l.line, folders]
}

/// The walks have a time for all of them together: the folders whose turn never came are counted, in the line and in the notice.
#[test]
fn i1346g_a_list_of_folders_that_was_cut_short_says_so() {
    for text in low_run("i1346g-no-time", Duration::ZERO) {
        assert!(text.contains("not measured in time"), "{text}");
        assert!(!text.contains(": ,") && !text.contains(": ."), "{text}");
    }
    let whole = low_run("i1346g-time", Duration::from_secs(10));
    assert!(whole.iter().all(|t| !t.contains("not measured")));
    // The notice holds fewer names than the line, and says how many it left out. The line's first figure is the volume's.
    let (line, notice) = (&whole[1], &whole[2]);
    let left_out = line.matches(" MiB").count() - 1 - notice.matches(" MiB").count();
    assert!(notice.chars().count() <= 160, "{notice}");
    assert!(left_out > 0, "{line}");
    assert!(
        notice.ends_with(&format!(" and {left_out} more.")),
        "{notice}"
    );
}
