//! The real launcher binary: `agentd sandbox-exec` refuses, with its own exit code, whatever is wrong, and never starts the program then.
#![allow(clippy::unwrap_used)]

use crate::common;
use agentd::sandbox::{NOT_STARTED_EXIT, Policy, REFUSED_EXIT};
use std::process::{Command, Output};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_agentd")
}

fn policy(min_abi: u8) -> String {
    let mut p = Policy::for_config(&agentd::config::Config::from_vars(|_| None), None);
    p.min_abi = min_abi;
    let text = p.to_json();
    // `to_json` never writes a policy the launcher would refuse as invalid; a test of an unreachable ABI edits the text.
    text.replacen("\"minAbi\":6", &format!("\"minAbi\":{min_abi}"), 1)
}

fn launch(policy: &str, program: &str, rest: &[&str]) -> Output {
    Command::new(bin())
        .args(["sandbox-exec", "--policy-json", policy, "--", program])
        .args(rest)
        .env_clear()
        .output()
        .unwrap()
}

fn kernel_has_abi_six() -> bool {
    let release = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    let mut parts = release.trim().split(['.', '-']);
    let major: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let minor: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    (major, minor) >= (6, 12)
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).to_string()
}

#[test]
fn no_arguments_is_a_usage_refusal() {
    let out = Command::new(bin())
        .arg("sandbox-exec")
        .env_clear()
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(i32::from(REFUSED_EXIT)));
    assert!(
        text(&out.stderr).contains("agentd sandbox-exec: refused"),
        "{}",
        text(&out.stderr)
    );
}

#[test]
fn a_bad_policy_is_refused_and_the_program_does_not_run() {
    let out = launch("{}", "/bin/echo", &["SHOULD-NOT-RUN"]);
    assert_eq!(out.status.code(), Some(i32::from(REFUSED_EXIT)));
    assert!(!text(&out.stdout).contains("SHOULD-NOT-RUN"));
}

#[test]
fn a_policy_that_asks_for_an_abi_no_kernel_has_never_starts_the_program() {
    let out = launch(&policy(99), "/bin/echo", &["SHOULD-NOT-RUN"]);
    assert_eq!(
        out.status.code(),
        Some(i32::from(REFUSED_EXIT)),
        "{}",
        text(&out.stderr)
    );
    assert!(
        !text(&out.stdout).contains("SHOULD-NOT-RUN"),
        "the program ran"
    );
    let err = text(&out.stderr);
    assert!(err.contains("agentd sandbox-exec: refused"), "{err}");
    assert!(err.contains("Landlock"), "the reason names Landlock: {err}");
}

#[test]
fn a_kernel_without_abi_six_refuses_the_ordinary_policy_too() {
    if kernel_has_abi_six() {
        eprintln!(
            "NOT RUN: this kernel has Landlock ABI 6 or higher; the refusal is covered by the unreachable-ABI test"
        );
        return;
    }
    let out = launch(&policy(6), "/bin/echo", &["SHOULD-NOT-RUN"]);
    assert_eq!(
        out.status.code(),
        Some(i32::from(REFUSED_EXIT)),
        "{}",
        text(&out.stderr)
    );
    assert!(!text(&out.stdout).contains("SHOULD-NOT-RUN"));
}

#[test]
fn an_inherited_descriptor_does_not_stop_the_launch_it_is_closed_and_the_domain_decides() {
    // The shell opens descriptor 7 without close-on-exec and replaces itself with the launcher, which inherits it. A policy no kernel can satisfy
    // makes the launcher refuse at the domain: it got past the descriptors, so the refusal is Landlock's and not the descriptor's.
    let out = Command::new("sh")
        .arg("-c")
        .arg("exec 7</dev/null; exec \"$0\" sandbox-exec --policy-json \"$1\" -- /bin/echo SHOULD-NOT-RUN")
        .arg(bin())
        .arg(policy(99))
        .env_clear()
        .output()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(i32::from(REFUSED_EXIT)),
        "{}",
        text(&out.stderr)
    );
    let err = text(&out.stderr);
    assert!(!err.contains("file descriptor"), "{err}");
    assert!(err.contains("Landlock"), "{err}");
    assert!(!text(&out.stdout).contains("SHOULD-NOT-RUN"));
}

#[test]
fn where_the_kernel_has_abi_six_the_program_runs_inside_the_domain_without_the_inherited_descriptor()
 {
    if !kernel_has_abi_six() {
        eprintln!(
            "NOT RUN: this kernel is older than Linux 6.12 (no Landlock ABI 6); the positive path runs on the Instances machine"
        );
        return;
    }
    let out = launch(&policy(6), "/bin/echo", &["hello-from-the-domain"]);
    assert_eq!(out.status.code(), Some(0), "{}", text(&out.stderr));
    assert!(text(&out.stdout).contains("hello-from-the-domain"));
    // Descriptor 7 was open when the launcher started; the program lists its own descriptors and finds none above 2.
    let listed = Command::new("sh")
        .arg("-c")
        .arg("exec 7</dev/null; exec \"$0\" sandbox-exec --policy-json \"$1\" -- /bin/ls /proc/self/fd")
        .arg(bin())
        .arg(policy(6))
        .env_clear()
        .output()
        .unwrap();
    assert_eq!(listed.status.code(), Some(0), "{}", text(&listed.stderr));
    assert!(
        !text(&listed.stdout).lines().any(|l| l.trim() == "7"),
        "{}",
        text(&listed.stdout)
    );
}

/// Review of issue 1484: when the launcher's exec of the program fails, it says so with a code of its own (`NOT_STARTED_EXIT`, distinct from
/// `REFUSED_EXIT` and from the codes programs and shells use) and one line `agentd sandbox-exec: could not start <program>: <cause>`, where the
/// cause is the system's text of the error (no other text of the system, which can name a path). A refusal for any other reason keeps
/// `REFUSED_EXIT`. The program here is a file in a scratch folder whose interpreter line names a file that is not there.
#[test]
fn d1484fix_a_program_the_launcher_cannot_execute_exits_with_its_own_code_and_line() {
    assert_eq!(NOT_STARTED_EXIT, 122);
    assert_ne!(NOT_STARTED_EXIT, REFUSED_EXIT);
    // No program commonly exits with it: not 0 to 2, the sysexits range, cargo's 101, `timeout`'s 124, the shells' 126 and 127, or a signal's.
    assert!(
        !(0..=2).contains(&NOT_STARTED_EXIT)
            && !(64..=78).contains(&NOT_STARTED_EXIT)
            && ![101, 124, 125, 126, 127].contains(&NOT_STARTED_EXIT)
            && NOT_STARTED_EXIT < 128
    );
    if !kernel_has_abi_six() {
        eprintln!(
            "NOT RUN: this kernel is older than Linux 6.12 (no Landlock ABI 6): the launcher refuses before its exec; the exec runs on the Instances machine"
        );
        return;
    }
    let dir = common::scratch("sbx-d1484fix");
    let program = dir.join("unstartable");
    std::fs::write(
        &program,
        format!("#!{}\n", dir.join("no-such-interpreter").display()),
    )
    .unwrap();
    std::fs::set_permissions(
        &program,
        std::os::unix::fs::PermissionsExt::from_mode(0o755),
    )
    .unwrap();
    // The domain grants the scratch folder, so the kernel gets to the interpreter line (a folder no grant names refuses the exec itself).
    let granted = Policy::for_config(&agentd::config::Config::from_vars(|_| None), None)
        .with_read_write(&dir)
        .to_json();
    let start = |program: &std::path::Path| {
        Command::new(bin())
            .args([
                "sandbox-exec",
                "--policy-json",
                &granted,
                "--",
                &program.display().to_string(),
                "--all",
            ])
            .env_clear()
            .output()
            .unwrap()
    };
    let out = start(&program);
    let err = text(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(i32::from(NOT_STARTED_EXIT)),
        "{err}"
    );
    assert_eq!(
        err,
        format!(
            "agentd sandbox-exec: could not start {}: {}\n",
            program.display(),
            std::io::Error::from_raw_os_error(2)
        )
    );
    assert!(!err.contains("refused"), "{err}");
    // A program that is not there at all gives the same code and words.
    let gone = dir.join("not-there");
    let out = start(&gone);
    assert_eq!(
        out.status.code(),
        Some(i32::from(NOT_STARTED_EXIT)),
        "{}",
        text(&out.stderr)
    );
    assert_eq!(
        text(&out.stderr),
        format!(
            "agentd sandbox-exec: could not start {}: {}\n",
            gone.display(),
            std::io::Error::from_raw_os_error(2)
        )
    );
    // A program that is no absolute path is refused before any exec: the refusal keeps its code.
    let out = launch(&policy(6), "relative-program", &[]);
    assert_eq!(out.status.code(), Some(i32::from(REFUSED_EXIT)));
    assert!(text(&out.stderr).contains("agentd sandbox-exec: refused"));
    let _ = std::fs::remove_dir_all(&dir);
}
