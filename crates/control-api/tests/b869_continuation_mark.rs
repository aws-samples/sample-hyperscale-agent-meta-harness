//! The paragraph the service adds to the prompt of a resumed run opens with the protocol's `CONTINUATION_MARK`. The worker cuts a
//! run's first prompt at that mark when it makes the run's goal from the prompt, so the paragraph is no part of the goal. The service
//! builds the paragraph from the constant; this test holds the two together and holds the paragraph's bytes to what the releases before
//! wrote.

use control_api::resume::continuation_note;
use harness_protocol::direct::CONTINUATION_MARK;

// A made-up run id: no run of anyone.
const STOPPED: &str = "01K6A0000000000000000000S7";

#[test]
fn b869_continuation_note_starts_with_the_mark() {
    // With a reason, without one, and with a reason that has no sentence behind a colon: each starts with the mark, and the id of the
    // stopped run follows it directly.
    let notes = [
        continuation_note(
            STOPPED,
            Some("stopped_timeout: The run reached its time limit."),
        ),
        continuation_note(STOPPED, None),
        continuation_note(STOPPED, Some("the session ended")),
    ];
    for note in &notes {
        assert!(note.starts_with(CONTINUATION_MARK), "{note}");
        assert!(
            note[CONTINUATION_MARK.len()..]
                .starts_with(&format!("{STOPPED}) stopped before the work was done")),
            "{note}"
        );
        assert_eq!(note.matches(CONTINUATION_MARK).count(), 1, "{note}");
    }
    // The bytes of the paragraph did not change.
    assert_eq!(
        notes[0],
        "\n\n---\nThis is a continuation. An earlier run of this task (run 01K6A0000000000000000000S7) stopped before the work was done: The run reached its time limit. Its work is already in this repository. Read the git log and PROGRESS.md if there is one, check what is done, and carry on until the task is complete."
    );
    assert_eq!(
        notes[1],
        "\n\n---\nThis is a continuation. An earlier run of this task (run 01K6A0000000000000000000S7) stopped before the work was done. Its work is already in this repository. Read the git log and PROGRESS.md if there is one, check what is done, and carry on until the task is complete."
    );
    assert_eq!(
        notes[2],
        "\n\n---\nThis is a continuation. An earlier run of this task (run 01K6A0000000000000000000S7) stopped before the work was done: the session ended. Its work is already in this repository. Read the git log and PROGRESS.md if there is one, check what is done, and carry on until the task is complete."
    );
}
