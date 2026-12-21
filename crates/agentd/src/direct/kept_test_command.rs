//! Issue 1441: the run's own test command file where the engine can read it and run it as the report does.
//!
//! A run started with `--test-command <file>` sends the file's text in the request (`StartDirectRunRequest.testCommand`), and the
//! clean-checkout test report runs it in place of `.ham/test-command` (`report::plan::plan_for_run`). The session itself never had the
//! file, so it rebuilt the commands with a setup of its own and could pass where the report then failed. agentd therefore keeps the text,
//! byte for byte, in [`FILE`] of the context directory (`context.rs`: outside the work tree, root's, files 0644, so nothing of it reaches
//! a commit, a copy of the work, the zip or a pull request, and a project's own `.ham/test-command` is never touched), in every session
//! before the engine starts, only when the request's text passes the one check again (`report::sent_test_command`), and tells the engine
//! where:
//!
//! - in every session, the engine variable [`TEST_COMMAND_FILE_ENV`] names the file;
//! - the first prompt of every session (the first one and a restored slice) carries [`first_prompt_line`] as one paragraph before the
//!   user's text, after the paragraph of the kept request (`kept_request.rs`) where the first session has one;
//! - the prompt of a fresh session ends with [`fresh_session_sentence`] (`input::new_session_prompt_with`);
//! - the note after a compaction ends with [`after_compaction_sentence`] (`collector.rs` `with_kept_test_command`).
//!
//! The three texts depend on the stage switch `AGENTD_DIRECT_TEST_COMMAND_LINE` (default on); the file and the variable do not. They say
//! where the file is and how the report reads it; they state no outcome and claim nothing about the work. A run without the file is the
//! run of before: no file, no variable, no text.

use std::path::Path;

/// The engine variable that names the kept file (`<agent data>/context/test-command`).
pub const TEST_COMMAND_FILE_ENV: &str = "HAMH_TEST_COMMAND_FILE";

/// The name of the kept file in the context directory.
pub const FILE: &str = "test-command";

/// The paragraph before the user's text in the first prompt of every session. It repeats the reader of the file
/// (`harness_protocol::test_report::test_command_line`) and the rule that a failed setup step skips every later step (`report::plan`,
/// `report::run`).
pub fn first_prompt_line(path: &Path) -> String {
    format!(
        "This run was started with a test command file of its own. The harness keeps it, byte for byte, in {} (the variable \
{TEST_COMMAND_FILE_ENV} names it), outside the repository; after the run the clean-checkout test report runs the same text in place of \
.ham/test-command. Run it the same way from the repository's top folder: trim each line, skip blank lines and lines that start with #; \
a line that starts with setup: is a setup step whose command is the rest of the line, every other line is one test command. Run the \
setup lines that come first before any command of your own, then the lines in the file's order; when a setup line fails, the report \
skips every later line. Run the file's own lines, not a copy you rewrote: a rewritten copy can differ from what the report runs.",
        path.display()
    )
}

/// The sentence at the end of the prompt of a fresh session.
pub fn fresh_session_sentence(path: &Path) -> String {
    format!(
        "The run's own test command file is kept, byte for byte, in {} (the variable {TEST_COMMAND_FILE_ENV} names it): run its lines \
in order as the clean-checkout test report does, setup lines first.",
        path.display()
    )
}

/// The sentence after the note of the kept request in the next prompt agentd writes once an answer reported a compaction.
pub fn after_compaction_sentence(path: &Path) -> String {
    format!(
        "The run's own test command file is still kept, byte for byte, in {}: run its own lines, not a copy you rewrote, in order as \
the clean-checkout test report does, setup lines first.",
        path.display()
    )
}
