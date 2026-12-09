//! Issue 1237: a text that says `ham resume` continues a run names the exception. The service refuses the resume of a run that was started
//! with files `ham` uploaded before it started (`409 uploads-not-carried`), and the plan of `ham resume --all` leaves such a run; the run
//! is continued with `ham continue <runId>` and the same `--attach`, which uploads the files again. `ham help` said "ham resume continues
//! it" in its exit rows 11 and 16, and a coordinator started new runs that uploaded a 2.6 GB bundle again instead.
//!
//! The rule the test holds every text to: a sentence that says `ham resume` continues or starts a follow-up run (after `ham resume` in it),
//! or the sentence after it, names `ham continue` and `--attach`. For a document the line is the unit (a paragraph or a table row): the line
//! that says it names both.
#![allow(clippy::unwrap_used)]

use ham_core::help::{command_text, top_text};
use ham_core::settings::Key;

fn flat(text: &str) -> String {
    text.replace('`', "")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// Whether `sentence` says that `ham resume` continues a run: `continu` or `follow-up run` stands after `ham resume` in it.
fn says_resume_continues(sentence: &str) -> bool {
    sentence.find("ham resume").is_some_and(|at| {
        let after = &sentence[at..];
        after.contains("continu") || after.contains("follow-up run")
    })
}

fn names_exception(text: &str) -> bool {
    text.contains("ham continue") && text.contains("--attach")
}

/// The sentences of `text` that say `ham resume` continues and whose own text and the next sentence's do not name the exception.
fn promises_without_exception(text: &str) -> Vec<String> {
    let text = flat(text);
    let sentences: Vec<&str> = text.split_inclusive(". ").collect();
    let mut out = Vec::new();
    for (i, s) in sentences.iter().enumerate() {
        if !says_resume_continues(s) {
            continue;
        }
        let window = format!("{s}{}", sentences.get(i + 1).copied().unwrap_or(""));
        if !names_exception(&window) {
            out.push(s.trim().to_string());
        }
    }
    out
}

fn repo_text(rel: &str) -> String {
    std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .join("../..")
            .join(rel),
    )
    .unwrap_or_else(|e| panic!("{rel}: {e}"))
}

/// The row of exit code `code` of `ham --help`, its wrapped lines joined and flattened.
fn exit_row(top: &str, code: &str) -> String {
    let lines: Vec<&str> = top.lines().collect();
    let start = lines
        .iter()
        .position(|l| l.trim_start().starts_with(&format!("{code}  ")))
        .unwrap_or_else(|| panic!("no exit row {code}:\n{top}"));
    let indent = lines[start].len() - lines[start].trim_start().len();
    let mut row = vec![lines[start]];
    for l in &lines[start + 1..] {
        let i = l.len() - l.trim_start().len();
        if l.trim().is_empty() || i <= indent {
            break;
        }
        row.push(l);
    }
    flat(&row.join(" "))
}

#[test]
fn i1237_the_exit_rows_of_paused_and_stalled_name_ham_continue_with_the_same_attach() {
    let top = top_text();
    for code in ["11", "16"] {
        let row = exit_row(&top, code);
        assert!(
            says_resume_continues(&row),
            "row {code} still says what a resume does: {row}"
        );
        assert!(names_exception(&row), "row {code}: {row}");
        assert!(row.contains("the same --attach"), "row {code}: {row}");
    }
}

#[test]
fn i1237_ham_help_and_ham_help_resume_name_the_exception_wherever_they_promise_a_resume() {
    let top = top_text();
    assert_eq!(
        promises_without_exception(&top),
        Vec::<String>::new(),
        "ham --help"
    );
    let resume = command_text("resume").unwrap();
    assert!(says_resume_continues(&flat(&resume)), "{resume}");
    assert_eq!(
        promises_without_exception(&resume),
        Vec::<String>::new(),
        "ham help resume"
    );
    assert!(flat(&resume).contains("the same --attach"), "{resume}");
}

#[test]
fn i1237_the_max_run_hours_option_names_the_exception() {
    let top = flat(&top_text());
    let at = top.find("--max-run-hours <hours>").unwrap();
    let row = top[at..].split(" --stall-window-minutes").next().unwrap();
    assert!(row.contains("ham resume continues"), "{row}");
    assert!(row.contains("the same --attach"), "{row}");
    assert!(names_exception(row), "{row}");
}

#[test]
fn i1237_every_setting_whose_help_promises_a_resume_names_the_exception() {
    let help = Key::RunMaxRunHours.row().help;
    assert!(says_resume_continues(help), "{help}");
    assert!(flat(help).contains("the same --attach"), "{help}");
    for key in Key::ALL {
        let row = key.row();
        assert_eq!(
            promises_without_exception(row.help),
            Vec::<String>::new(),
            "{}",
            row.name
        );
    }
}

#[test]
fn i1237_the_exit_rows_of_the_user_guide_name_the_exception() {
    let guide = repo_text("docs/user-guide.md");
    for code in ["11", "16"] {
        let row = guide
            .lines()
            .find(|l| l.starts_with(&format!("| {code} |")))
            .unwrap_or_else(|| panic!("the user guide has no exit row {code}"));
        let row = flat(row);
        assert!(says_resume_continues(&row), "{row}");
        assert!(row.contains("the same --attach"), "{row}");
        assert!(names_exception(&row), "{row}");
    }
}

#[test]
fn i1237_the_readme_resume_line_names_the_exception() {
    let readme = repo_text("README.md");
    let line = readme
        .lines()
        .find(|l| l.contains("`ham resume --all` continue"))
        .expect("the README says what ham resume --all continues");
    assert!(flat(line).contains("the same --attach"), "{line}");
}

/// Every line of the README and of the pages under `docs/` that says `ham resume` continues a run names the exception on the same line.
#[test]
fn i1237_no_line_of_the_documents_promises_a_resume_without_the_exception() {
    let docs = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs");
    let mut pages: Vec<String> = std::fs::read_dir(&docs)
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|n| n.ends_with(".md"))
        .map(|n| format!("docs/{n}"))
        .collect();
    pages.sort();
    pages.insert(0, "README.md".to_string());
    let mut bad = Vec::new();
    for page in &pages {
        for (i, line) in repo_text(page).lines().enumerate() {
            let line = flat(line);
            // A sentence ends at a period, semicolon or cell bar followed by a space; "0.3 seconds" is no end.
            let says = line
                .split(". ")
                .flat_map(|s| s.split("; "))
                .flat_map(|s| s.split(" | "))
                .any(says_resume_continues);
            if says && !names_exception(&line) {
                let head: String = line.chars().take(160).collect();
                bad.push(format!("{page}:{}: {head}", i + 1));
            }
        }
    }
    assert!(
        bad.is_empty(),
        "lines that promise a resume without the exception:\n{}",
        bad.join("\n")
    );
}
