//! Issue 1294: a clean-checkout report gives its commands a temp folder whose path is short, so a Unix socket made in `TMPDIR` fits the 107 bytes
//! of `sun_path`. The report ran the agentd suite under `<data>/<run>/direct/report-<id>/tmp`, and eleven credential-socket tests failed with
//! "path must be shorter than SUN_LEN" that pass in a session. The whole run goes through the module as the product runs it, with agentd's data
//! folder at the rig's deep path; the test command binds a socket in `$TMPDIR`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::hooks::{DirectHook, Hooks};
use agentd::direct::report::{ReportHook, Settings};
use direct_support::{Direct, Opts, RUN};
use harness_protocol::direct::{TestReport, TestReportStatus, s3 as keys};
use std::sync::Arc;

/// A command that makes a socket in `$TMPDIR` as the credential socket tests do, and prints where it did.
const BIND: &str = "python3 -c \"import os,socket; d=os.environ['TMPDIR']; print('tmpdir=' + d); s=socket.socket(socket.AF_UNIX); s.bind(d+'/creds.sock'); print('1 passed in 0.01s')\"\n";

/// The same command followed by one that fails: a report with a command that did not pass says where its commands ran (a report whose commands all
/// passed is word for word what it was).
const BIND_THEN_FAIL: &str = "python3 -c \"import os,socket; d=os.environ['TMPDIR']; print('tmpdir=' + d); s=socket.socket(socket.AF_UNIX); s.bind(d+'/creds.sock'); print('1 passed in 0.01s')\"\necho \"1 passed, 1 failed in 0.01s\"; exit 1\n";

async fn report_of_run() -> TestReport {
    report_of(BIND).await
}

async fn report_of(test_command: &str) -> TestReport {
    let d = Direct::start(Opts {
        test_command: Some(test_command.to_string()),
        timeout_s: 3600,
        ..Opts::default()
    })
    .await;
    let settings = Settings::from_vars(&|_: &str| None);
    let hooks = Hooks::new(vec![
        Arc::new(ReportHook::new(settings)) as Arc<dyn DirectHook>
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
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn i1294_a_report_step_that_binds_a_socket_in_its_tmpdir_passes_with_a_deep_data_folder() {
    let r = report_of_run().await;
    let step = &r.steps[0];
    assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
    assert_eq!(step.exit_code, Some(0), "{}", step.output_tail);
    assert!(
        step.output_tail.contains(&format!("{} passed", 1)),
        "{}",
        step.output_tail
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1294_the_report_says_where_its_commands_ran() {
    let r = report_of(BIND_THEN_FAIL).await;
    let tmp = r.steps[0]
        .output_tail
        .lines()
        .find_map(|l| l.strip_prefix("tmpdir="))
        .expect("the command printed its TMPDIR")
        .to_string();
    assert!(
        tmp.len() <= 48,
        "a short folder, {} bytes: {tmp}",
        tmp.len()
    );
    let line = r
        .summary()
        .details
        .into_iter()
        .find(|l| l.contains("ran in"))
        .expect("a detail line says where the commands ran");
    assert!(line.contains(&tmp), "{line} does not name {tmp}");
    assert!(line.contains("/report-"), "the work folder: {line}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1294_a_report_whose_commands_all_passed_is_word_for_word_what_it_was() {
    // Green on the base too: no head line and no detail line is added when every command passed.
    let r = report_of_run().await;
    assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
    assert!(!r.steps[0].output_tail.contains("RAN IN:"), "{r:?}");
    let details = r.summary().details;
    assert!(!details.iter().any(|l| l.contains("ran in")), "{details:?}");
}

#[tokio::test(flavor = "multi_thread")]
async fn i1294_the_short_folder_is_new_private_to_the_report_and_gone_when_it_ends() {
    use std::os::unix::fs::PermissionsExt as _;
    let r = report_of_run().await;
    let tmp = r.steps[0]
        .output_tail
        .lines()
        .find_map(|l| l.strip_prefix("tmpdir="))
        .unwrap()
        .to_string();
    // The folder was made for this report and removed with it: no other report finds it, and nothing is left in a shared folder.
    assert!(!std::path::Path::new(&tmp).exists(), "{tmp} is still there");
    // A folder made by `make_scratch` is new and private: mode 0700, never one that was there.
    // `/tmp` is the folder the report falls back to when the data folder is too deep; every mode lets the test steps write there.
    let base = std::path::PathBuf::from("/tmp");
    let made = agentd::direct::report::make_scratch(&[base.as_path()], None);
    let made = made.expect("a folder is made when the base has room");
    assert_eq!(
        std::fs::metadata(&made).unwrap().permissions().mode() & 0o777,
        0o700
    );
    assert!(made.starts_with(&base), "{}", made.display());
    let again = agentd::direct::report::make_scratch(&[base.as_path()], None).unwrap();
    assert_ne!(made, again);
    // No base with room for a short path: none is made, and the commands keep the folder of the work folder.
    let long = std::path::PathBuf::from(format!("/tmp/{}", "x".repeat(60)));
    assert_eq!(
        agentd::direct::report::make_scratch(&[long.as_path()], None),
        None
    );
    let _ = std::fs::remove_dir(&made);
    let _ = std::fs::remove_dir(&again);
}

#[tokio::test(flavor = "multi_thread")]
async fn i1294_a_report_the_driver_cuts_off_leaves_no_temp_folder_behind() {
    use agentd::direct::hooks::Limits;
    // The driver's ceiling is 15 s, the report's own overall time 90 s and the command sleeps 120 s: the driver drops the report while its
    // command runs, before the report's own time could stop the command. The short folder was made by then (it is in the command's
    // environment), and dropping the report removes it. The ceiling leaves a loaded host time to start the command and write the marker.
    // Review of issue 1296: the test watches only its own folder. The command writes its `TMPDIR` to a file before it sleeps, and that exact path
    // must be gone; it has a new ULID name, so the folders other report tests make in `/tmp` meanwhile never count here.
    let marker = common::scratch("i1294-cut-off").join("tmpdir.txt");
    let command = format!("echo \"$TMPDIR\" > {}; sleep 120\n", marker.display());
    let d = Direct::start(Opts {
        test_command: Some(command),
        timeout_s: 3600,
        ..Opts::default()
    })
    .await;
    let settings =
        Settings::from_vars(&|k: &str| (k == "AGENTD_REPORT_BUDGET_S").then(|| "90".to_string()));
    let limits = Limits {
        report: std::time::Duration::from_secs(15),
        ..Limits::default()
    };
    let hooks = Hooks::new(vec![
        Arc::new(ReportHook::new(settings)) as Arc<dyn DirectHook>
    ])
    .with_limits(limits);
    let deps = Deps {
        hooks: Some(hooks),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    assert!(
        d.aws.get(&keys::test_report_key(RUN)).is_none(),
        "the driver cut the report off, so none was uploaded"
    );
    let tmp = std::fs::read_to_string(&marker).unwrap_or_else(|e| {
        panic!(
            "the command did not write its TMPDIR to {}: {e}",
            marker.display()
        )
    });
    let tmp = std::path::PathBuf::from(tmp.trim());
    assert!(
        tmp.file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.len() == 9 && n.starts_with('r')),
        "the command ran in the report's short folder: {}",
        tmp.display()
    );
    assert!(
        !tmp.exists(),
        "the folder of the report is left behind: {}",
        tmp.display()
    );
}

/// The engine's sandbox as `direct::mod` builds it for a run whose data folder is deep (the test rig's, or a stage's long `AGENTD_DATA_ROOT`).
fn engine_sandbox(data: &std::path::Path) -> agentd::sandbox::Sandbox {
    let cfg = agentd::config::Config::from_vars(|k| match k {
        "AGENTD_LISTEN" => Some("0.0.0.0:8080".to_string()),
        "AGENTD_EXE" => Some("/opt/harness/bin/agentd".to_string()),
        _ => None,
    });
    let policy = agentd::sandbox::Policy::for_config(&cfg, None).with_read_write(data);
    agentd::sandbox::Sandbox {
        launcher: std::path::PathBuf::from("/opt/harness/bin/agentd"),
        policy: Arc::new(policy),
        identity_helper: None,
    }
}

fn writable(sb: &agentd::sandbox::Sandbox) -> Vec<std::path::PathBuf> {
    sb.policy
        .read_write
        .iter()
        .map(|g| g.path.clone())
        .collect()
}

// Review of issue 1296, finding 4: with a data folder too deep for a socket the report's short folder falls back to `/tmp`. The steps keep `/tmp`
// (and the other shared folders) writable, as a session has them; the folder under `/tmp` is no grant of its own that would take `/tmp` away.
#[test]
fn d1296fix_the_fallback_under_tmp_keeps_tmp_writable_for_the_steps() {
    let deep =
        std::path::Path::new("/var/lib/agentd-of-a-stage-whose-data-root-is-long/01M9RUN/direct");
    let work = deep.join("report-01M9REPORT");
    let scratch = std::path::Path::new("/tmp/rABCDEFGH");
    let steps = agentd::direct::report::steps_sandbox(&engine_sandbox(deep), &work, Some(scratch));
    let w = writable(&steps);
    for shared in ["/tmp", "/var/tmp", "/dev/shm"] {
        assert!(
            w.iter().any(|p| p == std::path::Path::new(shared)),
            "{shared} is not writable: {w:?}"
        );
    }
    assert!(w.contains(&work), "{w:?}");
    assert!(
        !w.iter().any(|p| p.starts_with(deep) && p != &work),
        "{w:?}"
    );
}

// Guard, green on the base too: a short folder under the data folder (the stage's `/var/lib/agentd`) is a grant of its own, and `/tmp` stays.
#[test]
fn d1296fix_a_short_folder_under_the_data_folder_is_its_own_grant() {
    let data = std::path::Path::new("/var/lib/agentd/01M9RUN/direct");
    let work = data.join("report-01M9REPORT");
    let scratch = std::path::Path::new("/var/lib/agentd/rABCDEFGH");
    let w = writable(&agentd::direct::report::steps_sandbox(
        &engine_sandbox(data),
        &work,
        Some(scratch),
    ));
    assert!(w.iter().any(|p| p == scratch), "{w:?}");
    assert!(w.iter().any(|p| p == std::path::Path::new("/tmp")), "{w:?}");
}

// Maintainer review of the issue 1296 fixes: when `/tmp` itself is left out of the steps' sandbox (the report's work folder lies inside it, as for a
// data folder under a build host's scratch folder in `/tmp`), a short folder under `/tmp` is a writable grant of its own, so the steps can still
// write their `TMPDIR`.
#[test]
fn d1296fix_a_short_folder_under_tmp_is_its_own_grant_when_tmp_is_left_out() {
    let deep = std::path::Path::new(
        "/tmp/a-build-host-scratch-folder-of-some-length/var-lib-agentd/01M9RUN/direct",
    );
    let work = deep.join("report-01M9REPORT");
    let scratch = std::path::Path::new("/tmp/rABCDEFGH");
    let steps = agentd::direct::report::steps_sandbox(&engine_sandbox(deep), &work, Some(scratch));
    let w = writable(&steps);
    assert!(
        !w.iter().any(|p| p == std::path::Path::new("/tmp")),
        "/tmp holds the work folder and is no grant: {w:?}"
    );
    assert!(
        w.iter().any(|p| p == scratch),
        "the steps' TMPDIR is writable through no grant: {w:?}"
    );
}
