//! Issue 1228: the nine tests of the worker that a ham session's own limits fail say `NOT RUN` with what they lack.
//!
//! A full run of agentd's tests inside a session ended 9 failed, and the same 9 failed on a clean worktree of the base. The session runs
//! as uid 65534, which its user namespace does not map, so the kernel refuses a chown that names it (`EINVAL`) even to the user it runs as;
//! its `/bin/sleep` is a script of a multicall coreutils, so a copy of it runs as `/usr/bin/coreutils`; and its own seccomp filter
//! refuses `sendto(MSG_FASTOPEN)` with `EPERM`. Each of the nine now asks for its precondition first (`common::not_run`) and, when it is missing, prints one line
//! `NOT RUN: <test>: <the missing precondition>` and returns; when it holds, the test runs as before. No AWS call is made.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

/// The eight of the nine that are modules of this test program (the ninth is the fast open test of the program `sandbox_ipc_network`).
const IN_THIS_PROGRAM: [&str; 8] = [
    "direct_cargo::an_earlier_config_file_is_replaced_whatever_its_mode",
    "direct_cargo::the_placed_directory_and_file_belong_to_the_engine_user_and_the_engine_can_work_in_them",
    "direct_cargo::the_placed_target_folder_is_a_plain_directory_the_engine_owns_and_cargo_is_told_where_it_is",
    "direct_goal_files::writing_the_state_can_hand_the_file_to_a_user_and_the_settings_come_from_the_environment",
    "direct_prune::nothing_is_pruned_while_a_program_runs_from_the_target_folder",
    "direct_tools_register::the_file_is_rendered_after_the_port_is_bound_and_given_to_the_engine",
    "direct_tools_register::a_restored_file_belongs_to_the_engine_again",
    "direct_tools_register::a_file_the_engine_made_unreadable_or_gave_to_another_group_is_replaced",
];

/// The body of a test that needs `precondition`, in the form the nine have: the check first, then the body (here: a mark that it ran).
fn guarded(precondition: Result<(), String>, ran: &mut bool) {
    if common::not_run(precondition) {
        return;
    }
    *ran = true;
}

/// Issue 1228: with the precondition reported missing the helper says not run and the body does not run; with it present the helper
/// says nothing and the body runs.
#[test]
fn i1228_the_helper_says_not_run_when_the_precondition_is_missing_and_runs_the_body_when_it_holds()
{
    assert!(common::not_run(Err("no root here".to_string())));
    assert!(!common::not_run(Ok(())));
    let mut ran = false;
    guarded(
        Err("another user cannot be named here".to_string()),
        &mut ran,
    );
    assert!(!ran, "a missing precondition returns before the body");
    guarded(Ok(()), &mut ran);
    assert!(ran, "a precondition that holds runs the body");
}

/// Issue 1228: the line names the test and the missing precondition, in the form of the other `NOT RUN` lines of the suite.
#[test]
fn i1228_the_not_run_line_names_the_test_and_what_it_lacks() {
    assert_eq!(
        common::not_run_line(
            "direct_cargo::x",
            "chown of a file to uid 1 gid 1 is refused here"
        ),
        "NOT RUN: direct_cargo::x: chown of a file to uid 1 gid 1 is refused here"
    );
}

/// Issue 1228: the answers of `sendto(MSG_FASTOPEN)`: a refusal of the machine (`EPERM`, `EACCES`) is a missing precondition; a
/// connection and every other error leave the test to run and judge.
#[test]
fn i1228_a_refused_fast_open_is_a_missing_precondition_and_any_other_answer_is_not() {
    for refused in [libc::EPERM, libc::EACCES] {
        let why = common::fast_open_answer(Err(std::io::Error::from_raw_os_error(refused)))
            .expect_err("a refusal is a missing precondition");
        assert!(why.contains("TCP fast open"), "{why}");
    }
    assert_eq!(common::fast_open_answer(Ok(1)), Ok(()));
    for other in [libc::ECONNREFUSED, libc::EINPROGRESS, libc::EOPNOTSUPP] {
        assert_eq!(
            common::fast_open_answer(Err(std::io::Error::from_raw_os_error(other))),
            Ok(()),
            "errno {other}"
        );
    }
}

/// Issue 1228: an ELF program runs as itself, a script does not (its copy runs as its interpreter).
#[test]
fn i1228_an_elf_program_runs_as_itself_and_a_script_does_not() {
    assert_eq!(
        common::runs_as_itself(&std::env::current_exe().unwrap()),
        Ok(())
    );
    let script = common::scratch("i1228-script").join("sleep");
    std::fs::write(
        &script,
        "#!/usr/bin/coreutils --coreutils-prog-shebang=sleep\n",
    )
    .unwrap();
    let why = common::runs_as_itself(&script).expect_err("a script is no ELF program");
    assert!(why.contains("no ELF program"), "{why}");
    assert!(common::runs_as_itself(&script.with_file_name("missing")).is_err());
}

/// Issue 1228: the chown probe answers as the kernel does for a new file of this process, given to its own owner and to a third user
/// and group: where the kernel gives it, the probe says so; where the kernel refuses, the probe names the owner it asked for. Whether
/// the kernel gives it depends on the machine (its capabilities and user namespace), so the test asks the kernel and never assumes.
#[test]
fn i1228_the_chown_probe_answers_as_the_kernel_does() {
    use std::os::unix::fs::MetadataExt;
    let mine = common::scratch("i1228-chown").join("f");
    std::fs::write(&mine, "").unwrap();
    let md = std::fs::metadata(&mine).unwrap();
    for owner in [(md.uid(), md.gid()), (64_321, 64_322)] {
        let file = common::scratch("i1228-chown-kernel").join("f");
        std::fs::write(&file, "").unwrap();
        let kernel = std::os::unix::fs::chown(&file, Some(owner.0), Some(owner.1));
        match common::chown_to(owner) {
            Ok(()) => assert!(kernel.is_ok(), "{owner:?}: the kernel said {kernel:?}"),
            Err(why) => {
                assert!(kernel.is_err(), "{owner:?}: the probe said {why}");
                assert!(
                    why.contains(&format!(
                        "chown of a file to uid {} gid {}",
                        owner.0, owner.1
                    )),
                    "{why}"
                );
                let told = kernel.as_ref().unwrap_err().to_string();
                assert!(
                    why.ends_with(&told),
                    "{why} does not end with the kernel's {told}"
                );
            }
        }
    }
    // The probe changes only a file of its own: the caller's file keeps its owner.
    let after = std::fs::metadata(&mine).unwrap();
    assert_eq!((after.uid(), after.gid()), (md.uid(), md.gid()));
}

/// Issue 1228: the eight, run in a copy of this test program on the machine of this run, pass: each either runs or says which
/// precondition it lacks, and a line `NOT RUN` names only one of the eight.
#[test]
fn i1228_the_eight_tests_of_this_program_pass_here_or_say_what_they_lack() {
    let mut args = vec!["--exact", "--nocapture", "--test-threads=1"];
    args.extend(IN_THIS_PROGRAM);
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(&args)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success() && text.contains("test result: ok. 8 passed"),
        "the eight tests: {:?}\n{text}",
        out.status
    );
    for line in text.lines().filter(|l| l.starts_with("NOT RUN")) {
        let named = line
            .strip_prefix("NOT RUN: ")
            .and_then(|rest| rest.split_once(": "))
            .map(|(test, why)| (test, why.trim()));
        assert!(
            named.is_some_and(|(test, why)| IN_THIS_PROGRAM.contains(&test) && !why.is_empty()),
            "a NOT RUN line names one of the eight and what it lacks: {line}"
        );
    }
}
