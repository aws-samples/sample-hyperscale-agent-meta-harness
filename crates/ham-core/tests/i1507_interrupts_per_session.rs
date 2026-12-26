//! Issue 1507: the worker counts the interrupts of its own session, and nothing the ledger stores tells the next one how many there were. So
//! the setting's help says that the number is each session's.

use ham_core::settings::Key;

#[test]
fn i1507_the_help_of_the_interrupt_setting_says_that_each_session_has_the_number() {
    let help = Key::RunMaxInterrupts.row().help;
    assert!(help.contains("each session of a run"), "{help}");
}
