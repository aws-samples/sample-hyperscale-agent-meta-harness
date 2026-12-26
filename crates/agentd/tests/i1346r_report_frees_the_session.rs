//! Issue 1346: before the clean-checkout report makes its checkout, it frees what belongs to the finished session and nothing can need any
//! more: the session's temp folder, the npm cache, cargo's downloads in the cargo home the harness placed and the cargo target folder the
//! harness placed. Everything else of the engine's home stays, and its size is named. The work tree and the saved copies are never touched.
//!
//! The whole-run tests go through the module as the product runs it, with a module in front of it that plants files where a session leaves
//! them. No test fills a disk.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::BoxFuture;
use agentd::direct::Deps;
use agentd::direct::hooks::{DirectHook, Hooks, StartupCtx};
use agentd::direct::report::volumes::{Statvfs, VolumeProbe};
use agentd::direct::report::{ReportHook, Settings};
use direct_support::{Direct, Opts, RUN};
use harness_protocol::direct::{TestReport, TestReportStatus, s3 as keys};
use std::collections::BTreeMap;
use std::path::Path;
use std::sync::Arc;

pub(crate) type Planter = Box<dyn Fn(&Path, &Path, &mut BTreeMap<String, String>) + Send + Sync>;

/// A module that plants files in the session's home and temp folder at startup.
pub(crate) struct Plant(pub(crate) Planter);

impl DirectHook for Plant {
    fn name(&self) -> &'static str {
        "plant"
    }

    fn on_startup<'a, 'b: 'a>(
        &'a self,
        ctx: &'a mut StartupCtx<'b>,
    ) -> BoxFuture<'a, Result<(), String>> {
        Box::pin(async move {
            (self.0)(ctx.home, ctx.tmp, ctx.engine_env);
            Ok(())
        })
    }
}

/// A whole run whose report ran `test_command` over what `plant` left, and the report.
async fn run_planted(plant: Planter, test_command: Option<&str>) -> (Direct, TestReport) {
    run_planted_on(Arc::new(Statvfs), plant, test_command).await
}

/// [`run_planted`] with `volumes` as the figures of the volumes.
async fn run_planted_on(
    volumes: Arc<dyn VolumeProbe>,
    plant: Planter,
    test_command: Option<&str>,
) -> (Direct, TestReport) {
    let d = Direct::start(Opts {
        test_command: test_command.map(str::to_string),
        timeout_s: 3600,
        // The base tree's plain pytest file is a layout the report runs: a run with no test command has it under another name.
        scenario: match test_command {
            Some(_) => Opts::default().scenario,
            None => "report_none",
        },
        repo_moved: match test_command {
            Some(_) => Vec::new(),
            None => vec![("tests/test_calc.py", "tests/calc_check.py")],
        },
        ..Opts::default()
    })
    .await;
    let settings = Settings::from_vars(&|_: &str| None);
    let hooks = Hooks::new(vec![
        Arc::new(Plant(plant)) as Arc<dyn DirectHook>,
        Arc::new(ReportHook::new(settings).with_volumes(volumes)) as Arc<dyn DirectHook>,
    ]);
    let deps = Deps {
        hooks: Some(hooks),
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

pub(crate) fn put(path: &Path, bytes: &[u8]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, bytes).unwrap();
}

/// The log line about the room the report made.
pub(crate) fn room_line(d: &Direct) -> String {
    let lines = d.log.lines();
    lines
        .iter()
        .find(|l| l.starts_with("direct report room: "))
        .unwrap_or_else(|| panic!("no line about the room: {lines:?}"))
        .clone()
}

/// What a session leaves in the folders the report frees, relative to the run's agent data folder.
const FREED: [&str; 5] = [
    "tmp/build/output.o",
    "home/.npm/_cacache/blob",
    "home/.cargo/registry/cache/index/crate.crate",
    "home/.cargo/git/db/repo/pack",
    "cargo-target/debug/deps/app",
];

/// What stays: files of the harness and of the engine's or the user's commands in the home, relative to the same folder.
const STAYS: [&str; 5] = [
    "home/.cargo/config.toml",
    "home/.cargo/bin/tool",
    "home/.m2/repository/a/b.jar",
    "home/.hamh-toolchains/tree/bin/x",
    "home/work/notes.txt",
];

fn plant_all(home: &Path) {
    let agent = home.parent().unwrap();
    for name in FREED.iter().chain(&STAYS) {
        put(&agent.join(name), name.as_bytes());
    }
}

/// The report's command lists what is left of [`FREED`], seen from the checkout `<agent data>/report-<id>/checkout`.
fn look() -> String {
    let tests: Vec<String> = FREED
        .iter()
        .map(|f| format!("if test -e ../../{f}; then echo 'left={f}'; fi"))
        .collect();
    format!("{}; echo '1 passed in 0.01s'\n", tests.join("; "))
}

#[tokio::test(flavor = "multi_thread")]
async fn i1346r_the_finished_sessions_temp_folder_and_caches_are_gone_before_the_first_command() {
    let (d, r) = run_planted(Box::new(|home, _, _| plant_all(home)), Some(&look())).await;
    assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
    let out = &r.steps[0].output_tail;
    assert!(!out.contains("left="), "still there: {out}");
    let agent = d.agent_data();
    for name in FREED {
        assert!(!agent.join(name).exists(), "{name} is still there");
    }
    for name in STAYS {
        assert_eq!(
            std::fs::read_to_string(agent.join(name)).unwrap(),
            name,
            "{name} changed"
        );
    }
    assert!(agent.join("home/.gitconfig").is_file(), "no git identity");
    // The two folders themselves stay: a later start on this machine finds them as it made them.
    assert!(agent.join("tmp").is_dir() && agent.join("cargo-target").is_dir());
}

/// The room is made before the checkout: a tree with no test command, whose report ends right behind the checkout, is freed too.
#[tokio::test(flavor = "multi_thread")]
async fn i1346r_the_room_is_made_before_the_checkout_and_the_plan() {
    let (d, r) = run_planted(Box::new(|home, _, _| plant_all(home)), None).await;
    assert_eq!(r.status, TestReportStatus::NoCommand, "{r:?}");
    for name in FREED {
        assert!(!d.agent_data().join(name).exists(), "{name} is still there");
    }
}

/// The log names what was freed and, on a volume that is short of room, the size of each folder of the home that stays.
#[tokio::test(flavor = "multi_thread")]
async fn i1346r_the_log_names_what_was_freed_and_the_size_of_what_stays() {
    let (d, _) = run_planted_on(
        Arc::new(common::FullDisk),
        Box::new(|home, _, _| {
            plant_all(home);
            put(&home.join(".m2/repository/big.jar"), &vec![7u8; 3 << 20]);
        }),
        Some("echo '1 passed in 0.01s'\n"),
    )
    .await;
    let line = room_line(&d);
    for freed in [
        "the session's temp folder",
        "cargo's downloads",
        "the cargo target folder",
    ] {
        assert!(line.contains(freed), "{freed:?} is not named: {line}");
    }
    assert!(line.contains("~/.m2 3 MiB"), "{line}");
    assert!(line.contains("~/.hamh-toolchains "), "{line}");
}

/// Links are removed as links, in the temp folder and in place of a cache; what they lead to stays.
#[tokio::test(flavor = "multi_thread")]
async fn i1346r_links_are_removed_as_links_and_their_targets_stay() {
    let outside = common::scratch("i1346r-outside");
    put(&outside.join("kept.txt"), b"kept");
    let target = outside.clone();
    let (d, _) = run_planted(
        Box::new(move |home, tmp, _| {
            std::fs::create_dir_all(home.join(".cargo")).unwrap();
            std::os::unix::fs::symlink(&target, tmp.join("link")).unwrap();
            std::os::unix::fs::symlink(&target, home.join(".cargo/registry")).unwrap();
        }),
        Some("echo '1 passed in 0.01s'\n"),
    )
    .await;
    let agent = d.agent_data();
    for link in ["tmp/link", "home/.cargo/registry"] {
        assert!(
            std::fs::symlink_metadata(agent.join(link)).is_err(),
            "{link} is still there"
        );
    }
    assert_eq!(std::fs::read(outside.join("kept.txt")).unwrap(), b"kept");
}

/// A process that still works in the temp folder keeps it: the folder is left and its size is named.
#[tokio::test(flavor = "multi_thread")]
async fn i1346r_a_temp_folder_a_process_works_in_is_left_and_its_size_is_named() {
    let child = Arc::new(std::sync::Mutex::new(None));
    let slot = child.clone();
    let (d, _) = run_planted(
        Box::new(move |_, tmp, _| {
            put(&tmp.join("data/file"), &vec![1u8; 2 << 20]);
            let c = std::process::Command::new("sleep")
                .arg("600")
                .current_dir(tmp.join("data"))
                .spawn()
                .unwrap();
            *slot.lock().unwrap() = Some(c);
        }),
        Some("echo '1 passed in 0.01s'\n"),
    )
    .await;
    let mut c = child.lock().unwrap().take().unwrap();
    let there = d.agent_data().join("tmp/data/file").exists();
    let _ = c.kill();
    let _ = c.wait();
    assert!(there, "the folder of a live process was emptied");
    let line = room_line(&d);
    assert!(
        line.contains("the session's temp folder 2 MiB (a process still works in it)"),
        "{line}"
    );
}

/// A variable the report hands to its commands names a file in the temp folder: the folder is left.
#[tokio::test(flavor = "multi_thread")]
async fn i1346r_a_temp_folder_the_commands_are_pointed_at_is_left() {
    let (d, r) = run_planted(
        Box::new(|_, tmp, env| {
            put(&tmp.join("pip.conf"), b"[global]\n");
            env.insert(
                "PIP_CONFIG_FILE".into(),
                tmp.join("pip.conf").display().to_string(),
            );
        }),
        Some("test -f \"$PIP_CONFIG_FILE\" && echo '1 passed in 0.01s'\n"),
    )
    .await;
    assert_eq!(r.steps[0].exit_code, Some(0), "{r:?}");
    let line = room_line(&d);
    assert!(
        line.contains("(a setting of the report's commands names it)"),
        "{line}"
    );
}

/// Guard (green at the base too): the work tree, the private repository of the saved copies and the bundle of the end are what they were.
#[tokio::test(flavor = "multi_thread")]
async fn i1346r_the_work_tree_and_the_saved_copies_are_not_touched() {
    let (d, r) = run_planted(
        Box::new(|home, _, _| {
            plant_all(home);
            let copies = home.parent().unwrap().join("snapshot.git/planted");
            put(&copies, b"a copy's object");
        }),
        Some("echo '1 passed in 0.01s'\n"),
    )
    .await;
    let agent = d.agent_data();
    assert_eq!(
        std::fs::read(agent.join("snapshot.git/planted")).unwrap(),
        b"a copy's object"
    );
    assert!(agent.join("turns/1/bundle").is_file());
    let repo = d.app.cfg.workspace_root.join(RUN).join("direct/repo");
    let head = common::git(&repo, &["rev-parse", "HEAD"]);
    assert_eq!(head.trim(), r.head_sha);
    let status = common::git(&repo, &["status", "--porcelain"]);
    assert_eq!(status.trim(), "", "the work tree is as the end left it");
}

/// A container the session left running can have a folder of the temp folder mounted: no open file of its shows that, its mount table does. The
/// table names the source by its path inside its file system, so the run's own part of the path is looked for.
#[test]
fn i1346r_a_folder_mounted_into_a_running_container_counts_as_worked_in() {
    use agentd::direct::report::leftovers::mounted_from;
    let folder = Path::new("/var/lib/agentd/01M4XTESTRUNDIRECT00000001/direct/tmp");
    let line =
        |root: &str| format!("612 590 259:1 {root} /etc/app ro,relatime - xfs /dev/root rw\n");
    for root in [
        "/var/lib/agentd/01M4XTESTRUNDIRECT00000001/direct/tmp/conf",
        "/01M4XTESTRUNDIRECT00000001/direct/tmp",
    ] {
        assert!(mounted_from(&line(root), folder), "{root}");
    }
    for root in [
        "/",
        "/var/lib/agentd/01M4XTESTRUNDIRECT00000001/direct/tmp-of-another",
        "/var/lib/agentd/01M4XTESTRUNDIRECT00000001/direct/home",
    ] {
        assert!(!mounted_from(&line(root), folder), "{root}");
    }
}

/// A process of the engine's user whose links agentd may not read keeps the folders: nothing shows that it does not work in them. A process of
/// another user, and one that ended meanwhile, keep nothing. The process table is a stand-in: a `cwd` that is no link cannot be read as one.
#[test]
fn i1346r_a_process_of_the_engines_user_that_cannot_be_read_keeps_the_folders() {
    use agentd::direct::report::leftovers::{EngineProcesses, worked_in};
    let base = common::scratch("i1346r-proc");
    let (proc, folder) = (base.join("proc"), base.join("tmp"));
    std::fs::create_dir_all(&folder).unwrap();
    put(
        &proc.join("71/status"),
        b"Name:\tsh\nUid:\t1001\t1001\t1001\t1001\n",
    );
    put(&proc.join("71/cwd"), b"");
    put(
        &proc.join("72/status"),
        b"Name:\tgone\nUid:\t1000\t1000\t1000\t1000\n",
    );
    let known = |uid, known: &[u32]| {
        let engine = EngineProcesses {
            uid,
            known: known.to_vec(),
        };
        worked_in(&proc, std::slice::from_ref(&folder), &engine)
    };
    let look = |uid| known(uid, &[]);
    assert_eq!(look(Some(1000)), Some(vec![false]));
    assert_eq!(look(None), Some(vec![false]));
    assert_eq!(look(Some(1001)), None);
    // The container runtime's own process runs as the engine's user for the whole session: it keeps nothing, and neither does a dead one.
    assert_eq!(known(Some(1001), &[71]), Some(vec![false]));
    put(
        &proc.join("71/status"),
        b"State:\tZ (zombie)\nUid:\t1001\t1001\t1001\t1001\n",
    );
    assert_eq!(look(Some(1001)), Some(vec![false]));
}

/// The report hands the engine's user and the container runtime's processes to the look: a process of that user that agentd may not read keeps
/// the temp folder, and the runtime's own does not. The process makes itself unreadable (`prctl(PR_SET_DUMPABLE, 0)`) and works elsewhere.
#[tokio::test(flavor = "multi_thread")]
async fn i1346r_the_report_looks_for_the_engines_user_and_passes_the_runtime_over() {
    use agentd::direct::report::leftovers::{EngineProcesses, worked_in};
    use std::os::unix::fs::MetadataExt;
    let script = "import ctypes,time; ctypes.CDLL(None).prctl(4,0,0,0,0); print('ready', flush=True); time.sleep(600)";
    let mut child = std::process::Command::new("python3")
        .args(["-c", script])
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    let mut ready = String::new();
    let out = child.stdout.take().unwrap();
    std::io::BufRead::read_line(&mut std::io::BufReader::new(out), &mut ready).unwrap();
    let own = std::fs::metadata(common::scratch("i1346r-own")).unwrap();
    let owner = (own.uid(), own.gid());
    let pid = child.id();
    // As root every process can be read, and nothing is left to tell.
    let engine = EngineProcesses {
        uid: Some(owner.0),
        known: Vec::new(),
    };
    let unread = worked_in(Path::new("/proc"), &[], &engine).is_none();
    let without = room_line(&run_as_engine(owner, Vec::new()).await);
    // Every process of this user that cannot be read now, the child too, stands for the runtime's. Another test can start one between the look
    // and the report, so the run is made again then.
    let mut with = String::new();
    for _ in 0..10 {
        let known = unreadable();
        assert!(!unread || known.contains(&pid), "{known:?}");
        with = room_line(&run_as_engine(owner, known).await);
        if with.contains("freed the session's temp folder") {
            break;
        }
    }
    let _ = child.kill();
    let _ = child.wait();
    assert!(with.contains("freed the session's temp folder"), "{with}");
    if common::not_run(
        unread
            .then_some(())
            .ok_or("this user can read every process".into()),
    ) {
        return;
    }
    let why = "the session's temp folder 0 MiB (whether a process works in it could not be read)";
    assert!(without.contains(why), "{without}");
}

/// The processes whose working directory this process may not read.
fn unreadable() -> Vec<u32> {
    let entries = std::fs::read_dir("/proc").unwrap().flatten();
    entries
        .filter_map(|e| Some((e.file_name().to_str()?.parse().ok()?, e.path())))
        .filter(|(_, p)| {
            std::fs::read_link(p.join("cwd"))
                .is_err_and(|e| e.kind() == std::io::ErrorKind::PermissionDenied)
        })
        .map(|(pid, _)| pid)
        .collect()
}

/// A whole run whose modules are told that the engine runs as `owner` and that the container runtime's processes are `known`.
async fn run_as_engine(owner: (u32, u32), known: Vec<u32>) -> Direct {
    struct As((u32, u32), Vec<u32>);
    impl DirectHook for As {
        fn name(&self) -> &'static str {
            "as"
        }
        fn on_startup<'a, 'b: 'a>(
            &'a self,
            ctx: &'a mut StartupCtx<'b>,
        ) -> BoxFuture<'a, Result<(), String>> {
            Box::pin(async move {
                put(&ctx.tmp.join("left/file"), b"left");
                ctx.engine_uid = Some(self.0);
                ctx.runtime_pids.clone_from(&self.1);
                Ok(())
            })
        }
    }
    let d = Direct::start(Opts {
        test_command: Some("true\n".to_string()),
        timeout_s: 3600,
        ..Opts::default()
    })
    .await;
    let settings = Settings::from_vars(&|_: &str| None);
    let deps = Deps {
        hooks: Some(Hooks::new(vec![
            Arc::new(As(owner, known)) as Arc<dyn DirectHook>,
            Arc::new(ReportHook::new(settings)) as Arc<dyn DirectHook>,
        ])),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    d
}
