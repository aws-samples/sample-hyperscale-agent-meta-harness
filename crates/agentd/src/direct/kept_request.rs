//! Issue 1301: the run's request where the engine can read it again after the engine shortens the conversation.
//!
//! The engine compacts a long conversation by itself (`compaction.rs` says each compaction a prompt's answer reports). What it keeps of
//! the first prompt after that is the engine's summary, so a run with a long prompt can lose the wording of an item it was given. agentd
//! therefore keeps the prompt the run started with, byte for byte, in `task.md` of the context directory (`context.rs`: outside the work
//! tree, root's, files 0644, so nothing of it reaches a commit, a copy of the work, the zip or a pull request) from the first session on,
//! beside the record of the user's delivered messages (`messages/earlier.rs`, `user-messages.json`), and tells the engine where:
//!
//! - in every session, the engine variable [`TASK_FILE_ENV`] names the file;
//! - in the first session of a run, one paragraph before the user's text of the first prompt ([`first_prompt_line`]), unless the stage
//!   switched it off (`AGENTD_DIRECT_TASK_LINE`); a later session's first prompt names the file in its own words already;
//! - after an answer that reports a compaction, the next prompt agentd writes in that session carries [`after_compaction_note`] after
//!   its text on the wire, so the engine re-reads the request and the messages before it answers whether the work is done. The modules
//!   see the prompt as it was asked (a module knows its own prompt by its text), and the note is never an outcome, a stop or an event.
//!
//! The files are a convenience: a run whose context directory cannot be written runs as before, with a log line and no variable.

use std::path::Path;

/// The engine variable that names the kept prompt (`<agent data>/context/task.md`).
pub const TASK_FILE_ENV: &str = "HAMH_TASK_FILE";

/// The paragraph before the user's text in the first prompt of the first session. `user-messages.json` is there only once a message of
/// the user was delivered (`messages/earlier.rs`), so the text names it for when there are any.
pub fn first_prompt_line(task: &Path) -> String {
    format!(
        "The harness keeps this request, byte for byte, in {} (the variable {TASK_FILE_ENV} names it), and any messages the user sends to \
the run in {} beside it when there are any, outside the repository. When the conversation is shortened, read the request and the \
messages again from there.",
        task.display(),
        crate::direct::messages::earlier::FILE
    )
}

/// The paragraph after the next prompt agentd writes once an answer reported a compaction.
pub fn after_compaction_note(task: &Path) -> String {
    format!(
        "The conversation was shortened in the last prompt. The request is kept, byte for byte, in {} and any messages the user sent to \
the run in {} beside it when there are any: re-read them there before you answer whether the work is done. An item whose wording you \
no longer have is in that file; do not report it as lost.",
        task.display(),
        crate::direct::messages::earlier::FILE
    )
}
