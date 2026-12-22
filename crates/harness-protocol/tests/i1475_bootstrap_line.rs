//! Only that whole line is read so: every other form keeps the role it had, and the one check of the file (`check_test_command`) counts a
//! file of only such lines as a file with no test command.
#![allow(clippy::unwrap_used)]

use harness_protocol::direct::{TestStepRole, check_test_command, test_command_line};

/// The bootstrap lines the reader takes as setup lines: `npm install` or `npm i`, `-g` or `--global`, before or after the spec, a version or
/// none, with any spaces or tabs between the words and around `||`.
const SETUP_FORMS: [&str; 12] = [
    "bun --version || npm install -g bun@1.4.2",
    "bun --version || npm install -g bun",
    "bun --version || npm i -g bun@1.4.2",
    "bun --version || npm install --global bun@1.4.2",
    "bun --version || npm i --global bun",
    "bun --version || npm install bun@1.4.2 -g",
    "bun --version || npm i bun --global",
    "bun --version||npm install -g bun@1.4.2",
    "  bun   --version   ||   npm   install   -g   bun@1.4.2  ",
    "bun\t--version\t||\tnpm\tinstall\t-g\tbun@1.4.2",
    "bun \t --version \t|| \t npm i \t bun@1.4.2-rc.1+b7 \t --global",
    "my_tool.v2-x --version || npm install -g my_tool.v2-x@0.1.0",
];

/// Lines that stay test steps: a quoted spec, chains, extra operands, an assignment prefix, another package manager, another probe, a probe
/// alone, an install alone, a local install and expansions.
const TEST_FORMS: [&str; 20] = [
    "bun --version || npm install -g \"bun@1.4.2\"",
    "bun --version || npm install -g 'bun'",
    "bun --version || npm install -g bun && bun test",
    "bun --version || npm install -g bun; bun test",
    "bun --version && npm install -g bun",
    "bun --version || npm install -g bun other",
    "bun --version || npm install -g -g bun",
    "bun --version || npm install -g bun --force",
    "bun --version extra || npm install -g bun",
    "CI=1 bun --version || npm install -g bun",
    "bun --version || NODE_ENV=x npm install -g bun",
    "bun --version || pnpm add -g bun",
    "bun --version || yarn global add bun",
    "which bun || npm install -g bun",
    "bun --version",
    "npm install -g bun",
    "bun --version || npm install bun",
    "bun --version || npm install -g $TOOL",
    "bun --version || npm install -g bun@$(cat v)",
    "bun --version || npm install -g bun@1.4.2 || true",
];

#[test]
fn i1475_each_bootstrap_form_is_a_setup_line_and_its_command_is_the_line() {
    for line in SETUP_FORMS {
        assert_eq!(
            test_command_line(line),
            Some((TestStepRole::Setup, line.trim())),
            "{line:?}"
        );
    }
}

#[test]
fn i1475_every_other_form_stays_a_test_line() {
    for line in TEST_FORMS {
        assert_eq!(
            test_command_line(line),
            Some((TestStepRole::Test, line)),
            "{line:?}"
        );
    }
    // A program or a spec outside the allowed characters.
    for line in [
        "./bun --version || npm install -g bun",
        "bun --version || npm install -g @scope/bun",
        "bun --version || npm install -g bun@^1.4",
        "bun --version || npm install -g bun@",
        "bun --version || npm install -g other",
        "b*n --version || npm install -g b*n",
    ] {
        assert_eq!(test_command_line(line).unwrap().0, TestStepRole::Test);
    }
    // Local installs and other managers without `setup:` stay test steps as before.
    for line in [
        "npm ci",
        "bun install --frozen-lockfile",
        "pip install -r requirements.txt",
        "uv sync --frozen",
    ] {
        assert_eq!(
            test_command_line(line),
            Some((TestStepRole::Test, line)),
            "{line:?}"
        );
    }
    // `setup:` still marks a setup line, and a comment is still none.
    assert_eq!(
        test_command_line("setup: npm ci"),
        Some((TestStepRole::Setup, "npm ci"))
    );
    assert_eq!(
        test_command_line("# bun --version || npm install -g bun"),
        None
    );
}

#[test]
fn i1475_the_check_counts_a_bootstrap_line_as_setup_and_says_so_when_no_test_is_left() {
    // A bootstrap line before a test line is a good file.
    for text in [
        "bun --version || npm install -g bun@1.4.2\nbun test\n",
        "bun --version || npm i bun --global\nsetup: bun install\nbun test\n",
    ] {
        assert_eq!(check_test_command(text), Ok(()), "{text:?}");
    }
    // A file of only bootstrap and `setup:` lines names no test command; the refusal keeps its start and no longer says that every line without
    // `setup:` is a test.
    for text in [
        "bun --version || npm install -g bun@1.4.2\n",
        "# tools\nbun --version || npm install -g bun\nsetup: bun install\n",
    ] {
        let why = check_test_command(text).unwrap_err();
        assert!(
            why.starts_with("the test command file names no test command"),
            "{text:?}: {why}"
        );
        assert!(!why.contains("a line without `setup:`"), "{why}");
        assert!(why.contains("`P --version || npm install -g P`"), "{why}");
    }
    // Every form without a tab: alone it names no test command, before a test line it is a good file. Every test form alone is a good file.
    for line in SETUP_FORMS.iter().filter(|l| !l.contains('\t')) {
        let why = check_test_command(&format!("{line}\n")).unwrap_err();
        assert!(
            why.starts_with("the test command file names no test command"),
            "{line:?}: {why}"
        );
        assert_eq!(check_test_command(&format!("{line}\nbun test\n")), Ok(()));
    }
    for line in TEST_FORMS {
        assert_eq!(check_test_command(&format!("{line}\n")), Ok(()), "{line:?}");
    }
    // A test form that only looks like a bootstrap line still counts as a test.
    assert_eq!(
        check_test_command("which bun || npm install -g bun\n"),
        Ok(())
    );
    // A tab is a control character for the check, as it was: a file that sends the tab form is refused with its line, while the reader of the
    // repository's own file takes it as a setup line.
    let why = check_test_command("bun\t--version || npm install -g bun\nbun test\n").unwrap_err();
    assert_eq!(
        why,
        "line 1 of the test command file holds a control character"
    );
}
