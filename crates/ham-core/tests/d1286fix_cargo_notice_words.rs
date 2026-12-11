//! Issue 1286, the review of its delivery: the microVM notice of a test command that runs `cargo` reads its lines with the shared rule of a
//! `runs cargo` container signal (`container_signals::microvm_cargo_line`, `Signal::line_in`). That rule splits a line into words and takes
//! quote marks off each word's ends, so a line that only names `cargo` inside a quoted string or a test filter counts as running it:
//! `echo "skip cargo"` and `pytest -k cargo` give the notice. The notice is a hint that never refuses a start and never changes the
//! request, so this rule is the one kept: one rule for the signals and the notice, and a notice too many costs one line on stderr. These
//! tests pin that choice, and the lines that run no `cargo` word at all, which give none.
#![allow(clippy::unwrap_used)]

use ham_core::container_signals::microvm_cargo_line;

#[test]
fn d1286fix_a_quoted_or_filtered_cargo_word_counts_as_running_it() {
    for (file, shown) in [
        ("echo \"skip cargo\"\n", "echo \"skip cargo\""),
        ("pytest -k cargo\n", "pytest -k cargo"),
        ("echo 'cargo'\n", "echo 'cargo'"),
    ] {
        assert_eq!(
            microvm_cargo_line(file).as_deref(),
            Some(shown),
            "the notice reads {file:?} by the shared rule of a runs-cargo signal"
        );
    }
}

#[test]
fn d1286fix_a_line_with_no_cargo_word_gives_no_notice() {
    for file in [
        "pytest -k cargo_check\n",
        "echo skip-cargo\n",
        "tests/cargo_check.py\n",
        "# cargo test\n",
        "\n",
    ] {
        assert_eq!(microvm_cargo_line(file), None, "{file:?}");
    }
}
