//! The opening words of the paragraph the service adds to the prompt of a resumed run are one constant of the protocol. The service
//! builds the paragraph from it and the worker cuts a run's first prompt there when it makes the run's goal from the prompt, so the two
//! cannot drift apart.

use harness_protocol::direct::CONTINUATION_MARK;

#[test]
fn b869_the_mark_is_the_opening_of_a_resumes_paragraph_byte_for_byte() {
    assert_eq!(
        CONTINUATION_MARK,
        "\n\n---\nThis is a continuation. An earlier run of this task (run "
    );
    // It starts with the empty line and the rule that part it from the person's prompt, and ends where the id of the stopped run begins.
    assert!(CONTINUATION_MARK.starts_with("\n\n---\n"));
    assert!(CONTINUATION_MARK.ends_with("(run "));
}
