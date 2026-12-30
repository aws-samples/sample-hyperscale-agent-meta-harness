//! Module `report`: the bounded tail of a command's output and the facts a line of it states.
//! Every sample is the plain output of a runner; nothing here starts a process.
#![allow(clippy::unwrap_used)]

use agentd::direct::report::parse::OutputScan;

// ---- the stream: bounds ----------------------------------------------------------------------------------------------------

#[test]
fn a_summary_split_across_reads_is_still_found() {
    let mut scan = OutputScan::new(4096);
    for b in "setup\nsh: 1: cargo: not found\n12 passed in 0.31s\n".as_bytes() {
        scan.feed(std::slice::from_ref(b));
    }
    let done = scan.finish();
    assert_eq!(done.missing_program.as_deref(), Some("cargo"));
    assert!(done.tail.ends_with("12 passed in 0.31s\n"));
    assert!(!done.truncated);
}

/// A failed test that is not seen here could be hidden by a full disk: the command would then read as not run.
#[test]
fn colour_codes_in_the_summary_are_removed_before_reading() {
    let mut scan = OutputScan::new(4096);
    scan.feed(b"\x1b[31mFAILED\x1b[0m tests/test_a.py::\x1b[1mtest_a\x1b[0m - assert 0\n");
    assert!(scan.finish().failed_test);
}

#[test]
fn a_carriage_return_ends_a_line_so_progress_output_cannot_hide_a_fact() {
    let mut scan = OutputScan::new(4096);
    scan.feed(b"working 10%\rworking 90%\rsh: 1: cargo: not found\r\n");
    assert_eq!(scan.finish().missing_program.as_deref(), Some("cargo"));
}

#[test]
fn the_tail_keeps_the_end_of_a_long_output_within_the_cap() {
    let mut scan = OutputScan::new(1024);
    for i in 0..5000 {
        scan.feed(format!("line {i}\n").as_bytes());
    }
    scan.feed(b"7 passed in 1.0s\n");
    let done = scan.finish();
    assert!(done.tail.len() <= 1024, "{}", done.tail.len());
    assert!(done.tail.ends_with("7 passed in 1.0s\n"));
    assert!(done.truncated);
}

#[test]
fn the_tail_is_cut_at_a_character_boundary_and_has_no_control_characters() {
    let mut scan = OutputScan::new(64);
    scan.feed("é".repeat(100).as_bytes());
    scan.feed(b"\nbell \x07 and escape \x1b[1m done\n");
    let done = scan.finish();
    assert!(done.tail.len() <= 64);
    assert!(
        done.tail
            .chars()
            .all(|c| !c.is_control() || c == '\n' || c == '\t'),
        "{:?}",
        done.tail
    );
    assert!(done.tail.ends_with("done\n"), "{:?}", done.tail);
}

#[test]
fn a_very_long_line_is_dropped_past_its_limit_and_the_line_after_it_is_still_read() {
    let mut scan = OutputScan::new(4096);
    scan.feed("x".repeat(200_000).as_bytes());
    scan.feed(b"\nsh: 1: cargo: not found\n");
    assert_eq!(scan.finish().missing_program.as_deref(), Some("cargo"));
}

#[test]
fn a_short_output_is_returned_whole_and_not_marked_truncated() {
    let mut scan = OutputScan::new(4096);
    scan.feed(b"hello\nworld\n");
    let done = scan.finish();
    assert_eq!(done.tail, "hello\nworld\n");
    assert!(!done.truncated);
    // An output of exactly the cap loses nothing either.
    let mut scan = OutputScan::new(12);
    scan.feed(b"hello\nworld\n");
    let done = scan.finish();
    assert_eq!(done.tail, "hello\nworld\n");
    assert!(!done.truncated);
}

// ---- a shell's "program not found" line --------------------------------------------------------------------------------------

use agentd::direct::report::parse::missing_program_in;

#[test]
fn the_shells_not_found_lines_name_a_bare_program() {
    for (line, want) in [
        ("sh: 1: cargo: not found", "cargo"),
        ("/bin/sh: 1: cargo: not found", "cargo"),
        ("sh: 3: cargo: not found", "cargo"),
        ("bash: cargo: command not found", "cargo"),
        ("bash: line 1: cargo: command not found", "cargo"),
        ("/bin/bash: line 12: npm: command not found", "npm"),
        ("sh: line 1: python3.11: command not found", "python3.11"),
        ("sh: 1: g++: not found", "g++"),
        ("cargo: command not found", "cargo"),
        ("cargo: not found\r", "cargo"),
    ] {
        assert_eq!(missing_program_in(line).as_deref(), Some(want), "{line:?}");
    }
}

#[test]
fn a_path_an_option_or_another_message_names_no_program() {
    for line in [
        "sh: 1: ./gradlew: not found",
        "sh: 1: scripts/test-all.sh: not found",
        "sh: 1: /usr/bin/cargo: not found",
        "sh: 1: -x: not found",
        "bash: line 1: ./run: No such file or directory",
        "error: package not found",
        "ModuleNotFoundError: No module named 'x'",
        "FAILED tests/test_a.py::test_x - AssertionError: file not found",
        "the file was not found",
        "sh: 1: cargo: Permission denied",
        ": not found",
        "sh: 1:  : not found",
        "sh: 1: two words: not found",
        "",
    ] {
        assert_eq!(missing_program_in(line), None, "{line:?}");
    }
}

#[test]
fn a_scan_reports_the_first_program_a_line_of_the_stream_says_is_missing() {
    let mut scan = OutputScan::new(4096);
    scan.feed(b"running\nsh: 1: cargo: not found\nbash: line 2: other: command not found\n");
    let out = scan.finish();
    assert_eq!(out.missing_program.as_deref(), Some("cargo"));
    let mut quiet = OutputScan::new(4096);
    quiet.feed(b"12 passed in 0.31s\n");
    assert_eq!(quiet.finish().missing_program, None);
}

// ---- a full disk ---------------------------------------------------------------------------------------------------------------
//
// The report's checkout sits on the session's root volume. A build that fills it dies with the system's own words, and the report names that
// instead of reading the exit code as a failing suite.

use agentd::direct::report::parse::out_of_disk_line;

#[test]
fn the_systems_words_for_a_full_disk_are_found_in_each_tools_own_wrapping() {
    for (line, want) in [
        (
            "error: couldn't create a temp dir: No space left on device (os error 28) at path \"/var/lib/agentd/01/direct/report-02/checkout/target/debug/deps/rmetaAbC123\"",
            "couldn't create a temp dir: No space left on device (os error 28)",
        ),
        (
            "OSError: [Errno 28] No space left on device",
            "OSError: [Errno 28] No space left on device",
        ),
        (
            "npm ERR! ENOSPC: no space left on device, write",
            "npm ERR! ENOSPC: no space left on device",
        ),
        (
            "write /tmp/go-build123/b001/_pkg_.a: no space left on device",
            "write /tmp/go-build123/b001/_pkg_.a: no space left on device",
        ),
        (
            "java.io.IOException: No space left on device",
            "java.io.IOException: No space left on device",
        ),
        (
            "  \x1b[31mNO SPACE LEFT ON DEVICE\x1b[0m  ",
            "NO SPACE LEFT ON DEVICE",
        ),
    ] {
        assert_eq!(out_of_disk_line(line).as_deref(), Some(want), "{line:?}");
    }
}

#[test]
fn a_line_that_only_talks_about_space_or_devices_is_not_a_full_disk() {
    for line in [
        "test disk::reports_a_missing_device ... ok",
        "no space left",
        "left on device",
        "Space left: 3 GiB on device sda",
        "tests::handles_no_space_left_on_device_error ... ok",
        // Node's ENOSPC for file watchers is a limit of the kernel and no full disk.
        "Error: ENOSPC: System limit for number of file watchers reached, watch '/x/src'",
        "",
    ] {
        assert_eq!(out_of_disk_line(line), None, "{line:?}");
    }
}

#[test]
fn the_line_is_kept_to_a_hundred_characters_that_still_hold_the_phrase() {
    let long = format!(
        "{} No space left on device (os error 28) at path \"/a/b\"",
        "x".repeat(300)
    );
    let kept = out_of_disk_line(&long).unwrap();
    assert!(kept.chars().count() <= 100, "{}", kept.chars().count());
    assert!(
        kept.ends_with("No space left on device (os error 28)"),
        "{kept}"
    );
}

#[test]
fn a_scan_keeps_the_first_line_that_says_the_disk_is_full_even_when_it_left_the_tail() {
    let mut scan = OutputScan::new(64);
    scan.feed(
        b"compiling a\nerror: couldn't create a temp dir: No space left on device (os error 28)\n",
    );
    for i in 0..200 {
        scan.feed(format!("error[E0463]: can't find crate {i}\n").as_bytes());
    }
    scan.feed(b"OSError: [Errno 28] No space left on device\n");
    let out = scan.finish();
    assert!(out.truncated);
    assert!(
        !out.tail.contains("temp dir"),
        "the first line left the tail"
    );
    assert_eq!(
        out.out_of_disk.as_deref(),
        Some("couldn't create a temp dir: No space left on device (os error 28)")
    );
    let mut quiet = OutputScan::new(4096);
    quiet.feed(b"12 passed in 0.31s\n");
    assert_eq!(quiet.finish().out_of_disk, None);
}
