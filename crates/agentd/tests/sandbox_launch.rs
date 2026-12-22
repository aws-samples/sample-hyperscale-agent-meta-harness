//! The launcher's flow with its collaborators given: no engine process unless the kernel says the whole policy is in force.
#![allow(clippy::unwrap_used)]

use crate::common;
use agentd::sandbox::{
    Enforcer, Execer, FdSource, NOT_STARTED_PREFIX, Policy, REFUSED_EXIT, RealExecer, Report,
    SandboxError, exec_cause, main_sandbox_exec, not_started_line, parse_args, run, verify,
};
use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::Rc;

type Calls = Rc<RefCell<Vec<String>>>;

struct FakeEnforcer {
    result: Result<Report, SandboxError>,
    ipc: Result<(), SandboxError>,
    calls: Calls,
}

impl Enforcer for FakeEnforcer {
    fn enforce(&self, _policy: &Policy) -> Result<Report, SandboxError> {
        self.calls.borrow_mut().push("enforce".to_string());
        self.result.clone()
    }
    fn preflight(&self) -> Result<(), SandboxError> {
        Ok(())
    }
    fn deny_sysv_ipc(&self) -> Result<(), SandboxError> {
        self.calls.borrow_mut().push("ipc".to_string());
        self.ipc.clone()
    }
}

/// The table of descriptors: closing one removes it, unless it is one that cannot be closed or one that comes back.
struct FakeFds {
    open: RefCell<Vec<i32>>,
    calls: Calls,
    stubborn: Option<i32>,
    refuses_close: bool,
}

impl FakeFds {
    fn new(open: Vec<i32>, calls: &Calls) -> Self {
        FakeFds {
            open: RefCell::new(open),
            calls: calls.clone(),
            stubborn: None,
            refuses_close: false,
        }
    }
}

impl FdSource for FakeFds {
    fn open_fds(&self) -> Result<Vec<i32>, SandboxError> {
        self.calls.borrow_mut().push("fds".to_string());
        Ok(self.open.borrow().clone())
    }
    fn close(&self, fd: i32) -> Result<(), SandboxError> {
        self.calls.borrow_mut().push(format!("close {fd}"));
        if self.refuses_close {
            return Err(SandboxError::InheritedFd(fd));
        }
        if self.stubborn != Some(fd) {
            self.open.borrow_mut().retain(|f| *f != fd);
        }
        Ok(())
    }
}

struct FakeExec(Calls);

impl Execer for FakeExec {
    fn exec(&self, program: &Path, args: &[String]) -> Result<(), SandboxError> {
        self.0
            .borrow_mut()
            .push(format!("exec {} {}", program.display(), args.join(" ")));
        Ok(())
    }
}

fn good() -> Report {
    Report {
        fully_enforced: true,
        abi: 7,
        no_new_privs: true,
    }
}

fn policy_json() -> String {
    Policy::for_config(&agentd::config::Config::from_vars(|_| None), None).to_json()
}

fn args(program: &str, rest: &[&str]) -> Vec<String> {
    let mut v = vec![
        "--policy-json".to_string(),
        policy_json(),
        "--".to_string(),
        program.to_string(),
    ];
    v.extend(rest.iter().map(|s| s.to_string()));
    v
}

fn go(
    a: &[String],
    result: Result<Report, SandboxError>,
    fds: Vec<i32>,
) -> (Result<(), SandboxError>, Vec<String>) {
    let calls: Calls = Rc::default();
    go_with(a, result, FakeFds::new(fds, &calls), &calls)
}

fn go_with(
    a: &[String],
    result: Result<Report, SandboxError>,
    fds: FakeFds,
    calls: &Calls,
) -> (Result<(), SandboxError>, Vec<String>) {
    go_ipc(a, result, Ok(()), fds, calls)
}

fn go_ipc(
    a: &[String],
    result: Result<Report, SandboxError>,
    ipc: Result<(), SandboxError>,
    fds: FakeFds,
    calls: &Calls,
) -> (Result<(), SandboxError>, Vec<String>) {
    let out = run(
        a,
        &FakeEnforcer {
            result,
            ipc,
            calls: calls.clone(),
        },
        &fds,
        &FakeExec(calls.clone()),
    );
    let seen = calls.borrow().clone();
    (out, seen)
}

#[test]
fn the_whole_policy_in_force_executes_the_program_after_the_checks_in_order() {
    let (out, seen) = go(
        &args("/usr/bin/engine", &["--acp", "--", "x"]),
        Ok(good()),
        vec![0, 1, 2],
    );
    out.unwrap();
    assert_eq!(
        seen,
        vec![
            "fds".to_string(),
            "enforce".to_string(),
            "ipc".to_string(),
            "exec /usr/bin/engine --acp -- x".to_string()
        ],
        "descriptors, then the domain, then the program, with its arguments untouched"
    );
}

#[test]
fn a_failed_installation_executes_nothing() {
    for stage in ["handle", "create", "add_rule", "restrict_self"] {
        let err = SandboxError::Enforce {
            stage: stage.to_string(),
            detail: "injected".to_string(),
        };
        let (out, seen) = go(
            &args("/usr/bin/engine", &[]),
            Err(err.clone()),
            vec![0, 1, 2],
        );
        assert_eq!(out.unwrap_err(), err, "{stage}");
        assert!(
            !seen.iter().any(|c| c.starts_with("exec")),
            "{stage}: {seen:?}"
        );
    }
}

#[test]
fn an_abi_below_six_executes_nothing() {
    for abi in 0..=5u8 {
        let report = Report { abi, ..good() };
        let (out, seen) = go(&args("/usr/bin/engine", &[]), Ok(report), vec![0, 1, 2]);
        assert_eq!(
            out.unwrap_err(),
            SandboxError::AbiTooLow {
                found: abi,
                need: 6
            },
            "abi {abi}"
        );
        assert!(
            !seen.iter().any(|c| c.starts_with("exec")),
            "abi {abi}: {seen:?}"
        );
    }
}

#[test]
fn partial_enforcement_executes_nothing() {
    let report = Report {
        fully_enforced: false,
        ..good()
    };
    let (out, seen) = go(&args("/usr/bin/engine", &[]), Ok(report), vec![0, 1, 2]);
    assert_eq!(out.unwrap_err(), SandboxError::NotFullyEnforced);
    assert!(!seen.iter().any(|c| c.starts_with("exec")), "{seen:?}");
}

#[test]
fn no_new_privs_missing_executes_nothing() {
    let report = Report {
        no_new_privs: false,
        ..good()
    };
    let (out, seen) = go(&args("/usr/bin/engine", &[]), Ok(report), vec![0, 1, 2]);
    assert_eq!(out.unwrap_err(), SandboxError::NoNewPrivs);
    assert!(!seen.iter().any(|c| c.starts_with("exec")), "{seen:?}");
}

#[test]
fn a_policy_that_asks_for_more_than_the_kernel_has_executes_nothing() {
    let mut p = Policy::for_config(&agentd::config::Config::from_vars(|_| None), None);
    p.min_abi = 99;
    let report = good();
    let err = verify(&report, &p).unwrap_err();
    assert_eq!(err, SandboxError::AbiTooLow { found: 7, need: 99 });
}

#[test]
fn an_inherited_descriptor_is_closed_before_the_domain_is_installed() {
    let (out, seen) = go(
        &args("/usr/bin/engine", &["x"]),
        Ok(good()),
        vec![0, 1, 2, 7, 9],
    );
    out.unwrap();
    assert_eq!(
        seen,
        vec![
            "fds".to_string(),
            "close 7".to_string(),
            "close 9".to_string(),
            "fds".to_string(),
            "enforce".to_string(),
            "ipc".to_string(),
            "exec /usr/bin/engine x".to_string()
        ],
        "close, look again, then the domain, the IPC filter, then the program"
    );
}

#[test]
fn a_descriptor_that_cannot_be_closed_or_comes_back_ends_the_launch_before_the_domain() {
    let calls: Calls = Rc::default();
    let mut fds = FakeFds::new(vec![0, 1, 2, 7], &calls);
    fds.refuses_close = true;
    let (out, seen) = go_with(&args("/usr/bin/engine", &[]), Ok(good()), fds, &calls);
    assert_eq!(out.unwrap_err(), SandboxError::InheritedFd(7));
    assert!(
        !seen.iter().any(|c| c == "enforce" || c.starts_with("exec")),
        "{seen:?}"
    );

    let calls: Calls = Rc::default();
    let mut fds = FakeFds::new(vec![0, 1, 2, 7], &calls);
    fds.stubborn = Some(7);
    let (out, seen) = go_with(&args("/usr/bin/engine", &[]), Ok(good()), fds, &calls);
    assert_eq!(
        out.unwrap_err(),
        SandboxError::InheritedFd(7),
        "still there after the close"
    );
    assert!(
        !seen.iter().any(|c| c == "enforce" || c.starts_with("exec")),
        "{seen:?}"
    );
}

#[test]
fn the_real_table_lists_and_closes_a_descriptor_and_leaves_the_standard_ones() {
    use std::os::fd::IntoRawFd;
    let fd = std::fs::File::open("/dev/null").unwrap().into_raw_fd();
    let table = agentd::sandbox::ProcFds;
    assert!(table.open_fds().unwrap().contains(&fd));
    table.close(fd).unwrap();
    let after = table.open_fds().unwrap();
    assert!(!after.contains(&fd), "{after:?}");
    table.close(fd).unwrap();
}

#[test]
fn a_relative_program_is_refused() {
    let (out, seen) = go(&args("engine", &[]), Ok(good()), vec![0, 1, 2]);
    assert_eq!(
        out.unwrap_err(),
        SandboxError::Program("engine".to_string())
    );
    assert!(seen.is_empty(), "refused before any check ran: {seen:?}");
}

#[test]
fn the_arguments_are_parsed_strictly() {
    let (policy, program, rest) = parse_args(&args("/usr/bin/engine", &["a", "--", "b"])).unwrap();
    assert_eq!(policy.min_abi, 6);
    assert_eq!(program, PathBuf::from("/usr/bin/engine"));
    assert_eq!(
        rest,
        vec!["a".to_string(), "--".to_string(), "b".to_string()]
    );
    for bad in [
        vec![],
        vec!["--".to_string(), "/x".to_string()],
        vec!["--policy-json".to_string()],
        vec!["--policy-json".to_string(), policy_json()],
        vec!["--policy-json".to_string(), policy_json(), "--".to_string()],
        vec![
            "--policy-json".to_string(),
            "{}".to_string(),
            "--".to_string(),
            "/x".to_string(),
        ],
        vec![
            "--policy".to_string(),
            policy_json(),
            "--".to_string(),
            "/x".to_string(),
        ],
    ] {
        assert!(
            matches!(
                parse_args(&bad),
                Err(SandboxError::Usage(_) | SandboxError::Policy(_))
            ),
            "{bad:?}"
        );
    }
}

#[test]
fn verify_accepts_exactly_a_full_report_at_or_above_the_required_abi() {
    let p = Policy::for_config(&agentd::config::Config::from_vars(|_| None), None);
    verify(&good(), &p).unwrap();
    verify(&Report { abi: 6, ..good() }, &p).unwrap();
    verify(&Report { abi: 9, ..good() }, &p).unwrap();
    assert!(verify(&Report { abi: 5, ..good() }, &p).is_err());
}

fn ipc_error() -> SandboxError {
    SandboxError::Enforce {
        stage: "seccomp".to_string(),
        detail: "injected: the filter was refused".to_string(),
    }
}

#[test]
fn the_ipc_filter_is_installed_once_the_domain_is_checked_and_before_the_program_starts() {
    let calls: Calls = Rc::default();
    let (out, seen) = go_ipc(
        &args("/usr/bin/engine", &[]),
        Ok(good()),
        Ok(()),
        FakeFds::new(vec![0, 1, 2], &calls),
        &calls,
    );
    out.unwrap();
    let pos = |what: &str| seen.iter().position(|c| c.starts_with(what)).unwrap();
    assert!(pos("enforce") < pos("ipc"), "{seen:?}");
    assert!(pos("ipc") < pos("exec"), "{seen:?}");
}

#[test]
fn a_filter_the_kernel_refuses_ends_the_launch_and_no_program_starts() {
    let calls: Calls = Rc::default();
    let (out, seen) = go_ipc(
        &args("/usr/bin/engine", &[]),
        Ok(good()),
        Err(ipc_error()),
        FakeFds::new(vec![0, 1, 2], &calls),
        &calls,
    );
    assert_eq!(out, Err(ipc_error()));
    assert!(
        !seen.iter().any(|c| c.starts_with("exec")),
        "no program after a refused filter: {seen:?}"
    );
}

#[test]
fn no_filter_is_asked_for_when_the_domain_did_not_come_up() {
    let calls: Calls = Rc::default();
    let (out, seen) = go_ipc(
        &args("/usr/bin/engine", &[]),
        Err(SandboxError::NotFullyEnforced),
        Ok(()),
        FakeFds::new(vec![0, 1, 2], &calls),
        &calls,
    );
    assert_eq!(out, Err(SandboxError::NotFullyEnforced));
    assert!(!seen.iter().any(|c| c == "ipc"), "{seen:?}");
}

#[test]
fn a_policy_that_turns_the_filter_off_does_not_install_it() {
    let mut p = Policy::for_config(&agentd::config::Config::from_vars(|_| None), None);
    p.deny_sysv_ipc = false;
    let a = vec![
        "--policy-json".to_string(),
        p.to_json(),
        "--".to_string(),
        "/usr/bin/engine".to_string(),
    ];
    let (out, seen) = go(&a, Ok(good()), vec![0, 1, 2]);
    out.unwrap();
    assert!(!seen.iter().any(|c| c == "ipc"), "{seen:?}");
    assert!(seen.iter().any(|c| c.starts_with("exec")), "{seen:?}");
}

/// Issue 1484: the cause of an exec that failed with an error of the system is the text of its code alone.
#[test]
fn i1484_launch_the_cause_of_an_os_error_is_the_text_of_its_code() {
    let e = std::io::Error::from_raw_os_error(2);
    assert_eq!(
        exec_cause(&e),
        std::io::Error::from_raw_os_error(2).to_string()
    );
}

/// Issue 1484: the cause of any other error is its kind, never its own message (which can name a path).
#[test]
fn i1484_launch_the_cause_of_another_error_is_its_kind_and_not_its_message() {
    let marker = "/scratch/i1484-marker-path";
    let e = std::io::Error::new(
        std::io::ErrorKind::PermissionDenied,
        format!("cannot open {marker}"),
    );
    let cause = exec_cause(&e);
    assert_eq!(cause, e.kind().to_string());
    assert!(!cause.contains(marker), "{cause}");
}

/// Issue 1484: the not-started line is the prefix, the program, a colon and the cause.
#[test]
fn i1484_launch_the_not_started_line_names_the_program_and_the_cause() {
    let cause = std::io::Error::from_raw_os_error(2).to_string();
    assert_eq!(
        not_started_line("/work/unstartable", &cause),
        format!("{NOT_STARTED_PREFIX}/work/unstartable: {cause}")
    );
}

/// Issue 1484: whether this test has a process of its own, from the value of `NEXTEST` in its environment (nextest sets it to `1` in every
/// test process it starts, one per test). A failed exec leaves the process's SIGPIPE handling at its default, so under a runner that runs
/// tests as threads of one process (`cargo test`) the exec test would change it for every test after it.
fn own_process_per_test(nextest: Option<&std::ffi::OsStr>) -> Result<(), String> {
    match nextest {
        Some(v) if v == "1" => Ok(()),
        _ => Err("the runner is not nextest, so this test shares its process with other tests and a failed exec would reset that process's SIGPIPE handling".to_string()),
    }
}

/// Issue 1484: the precondition of the exec test holds only under nextest's own value.
#[test]
fn i1484_launch_the_exec_test_needs_a_process_of_its_own() {
    assert_eq!(
        own_process_per_test(Some(std::ffi::OsStr::new("1"))),
        Ok(())
    );
    assert!(own_process_per_test(None).is_err());
    assert!(own_process_per_test(Some(std::ffi::OsStr::new("0"))).is_err());
}

/// Issue 1484: the real execer's exec of a program that is not there returns the program and the cause of the system's error. A failed exec
/// leaves the process's SIGPIPE handling as std set it for the exec; the test runs only with a process of its own (`own_process_per_test`).
#[test]
fn i1484_launch_the_real_execer_returns_the_program_and_the_cause_when_the_exec_fails() {
    if common::not_run(own_process_per_test(std::env::var_os("NEXTEST").as_deref())) {
        return;
    }
    let dir = common::scratch("i1484-exec");
    let gone = dir.join("not-there");
    let out = RealExecer.exec(&gone, &["--all".to_string()]);
    assert_eq!(
        out,
        Err(SandboxError::Exec(
            gone.display().to_string(),
            std::io::Error::from_raw_os_error(2).to_string()
        ))
    );
    let _ = std::fs::remove_dir_all(&dir);
}

/// Issue 1484: the real launcher with no words is refused with the refusal code; it fails in the parse of the arguments, before the
/// descriptors, the namespaces or Landlock.
#[test]
fn i1484_launch_the_real_launcher_without_arguments_exits_with_the_refusal_code() {
    assert_eq!(main_sandbox_exec(&[]), ExitCode::from(REFUSED_EXIT));
}
