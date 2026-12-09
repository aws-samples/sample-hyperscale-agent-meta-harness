//! Issue 1233: a resume of the retry ladder that carries a user's `--next` message is still the resume after a provider failure: the goal
//! loop's boundary of issue 1139 reads it by [`agentd::direct::retry::is_provider_resume`], which a prompt of a module does not pass.
#![allow(clippy::unwrap_used)]

use agentd::direct::hooks::resume_with;
use agentd::direct::retry::{RESUME_PROMPT, RESUME_PROMPT_INTERRUPTED, is_provider_resume};

#[test]
fn i1233_a_provider_resume_that_carries_a_message_is_still_the_provider_resume() {
    assert!(is_provider_resume(RESUME_PROMPT, None));
    assert!(is_provider_resume(
        &resume_with(RESUME_PROMPT, "Coordinator note: use the second fixture"),
        None
    ));
    // The silence resume and the engine-stop resume are other words: no boundary, with or without a message.
    assert!(!is_provider_resume(RESUME_PROMPT_INTERRUPTED, None));
    assert!(!is_provider_resume(
        &resume_with(RESUME_PROMPT_INTERRUPTED, "a note"),
        None
    ));
    // A prompt a module voted (a message whose words begin with the sentence) is no resume of the ladder.
    assert!(!is_provider_resume(
        &resume_with(RESUME_PROMPT, "a note"),
        Some("messages")
    ));
    // The sentence with other words glued to it is not the sentence.
    assert!(!is_provider_resume(&format!("{RESUME_PROMPT} more"), None));
}
