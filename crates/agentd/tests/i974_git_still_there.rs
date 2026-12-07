//! The words of a git call that was given up and whose process was still there 2 s after it was ended (`src/workspace.rs`).
//!
//! When the worker gives a git call up, it ends git's process group and waits for git at most `GIT_END_LIMIT`, 2 s. A git that is gone by
//! then makes the error `git <step>: given up before it had ended`; a git that is still there adds `; the process was still there 2 s
//! after it was ended`. The worker ends the group with `SIGKILL`, which no process can catch or ignore, so what keeps a process after it
//! is a kernel that cannot end it at once (a file system that does not answer), and a test cannot make one. These tests take a way into
//! that branch that the product needs for nothing else (`workspace::git_until_ended_by_for_tests`): the product's call, its wait and its
//! words, with the group ended by a signal the test names. A stand-in git that ignores `SIGTERM` is then a real process that stays after
//! its group was ended (`still_there_support`).
//!
//! What they hold. On a paused clock, which moves only to the call's own timers: the error's words, word for word, and a wait of exactly
//! the limit, whatever the load of the machine. On the wall clock: the same words, and a return no earlier than the limit and no later
//! than the limit and [`MARGIN`]. And the same stand-in ended with the product's `SIGKILL` is gone and said only given up. A call without
//! the words fails the first two tests on their words. A call without the wait returns at once: it fails them on its time when it
//! still says the process stayed, and on its words when it takes the process for gone.
//!
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::still_there_support;

use rustix::process::Signal;
use std::time::Duration;
use still_there_support::{Clock, GIT_END, ended, given_up, wait_ended};

/// What a call may take on the wall clock past [`GIT_END`] from the moment its give-up came: the end of the group, the timer of the wait
/// and the return, on a crowded machine. Nothing else is left to do once the wait has ended.
const MARGIN: Duration = Duration::from_secs(5);

/// The error of a `git add` whose process was still there after the limit, as the worker says it.
const ADD_STILL_THERE: &str = "git: git add: given up before it had ended; the process was still there 2 s after it was ended";

/// On a paused clock: the words, and a wait of exactly the limit. Once the call has returned, its guard ends the group with `SIGKILL`,
/// so the stand-in does not outlive it.
#[test]
fn i974_a_git_that_stays_after_its_group_was_ended_is_waited_for_exactly_the_limit_and_said_still_there()
 {
    let end = given_up("still-there-paused", "add", Signal::TERM, Clock::Paused);
    assert_eq!(
        end.said,
        Err(ADD_STILL_THERE.to_string()),
        "the call whose git stayed after its group was ended says the step, that it was given up, and that the process stayed"
    );
    assert_eq!(
        end.took, GIT_END,
        "on a clock that moves only to the call's own timers, the call waited for its git exactly the limit before it said that git \
         was still there"
    );
    wait_ended(end.pid);
}

/// On the wall clock: the words, and a return no earlier than the limit and within the limit and the margin.
#[test]
fn i974_a_git_that_stays_after_its_group_was_ended_is_said_still_there_within_the_limit_and_a_margin()
 {
    let end = given_up("still-there-wall", "add", Signal::TERM, Clock::Wall);
    assert_eq!(
        end.said,
        Err(ADD_STILL_THERE.to_string()),
        "the call whose git stayed after its group was ended says the step, that it was given up, and that the process stayed"
    );
    assert!(
        end.took >= GIT_END,
        "the call waited the whole limit of {GIT_END:?} for its git before it said that git was still there: it returned after {:?}",
        end.took
    );
    assert!(
        end.took <= GIT_END + MARGIN,
        "the call returned within the limit of {GIT_END:?} and a margin of {MARGIN:?}: it took {:?}",
        end.took
    );
    wait_ended(end.pid);
}

/// The same stand-in, its group ended with the product's own signal, `SIGKILL`, which it cannot ignore: it is gone when the call
/// returns, within the limit and the margin, and the words say only that the call was given up.
#[test]
fn i974_the_same_git_ended_with_the_products_signal_is_gone_and_only_given_up() {
    let end = given_up("gone", "add", Signal::KILL, Clock::Wall);
    assert_eq!(
        end.said,
        Err("git: git add: given up before it had ended".to_string()),
        "the call whose git went when its group was ended says the step and that it was given up, and nothing of a process that stayed"
    );
    assert!(
        end.took <= GIT_END + MARGIN,
        "the call returned within the limit of {GIT_END:?} and a margin of {MARGIN:?}: it took {:?}",
        end.took
    );
    assert!(
        ended(end.pid),
        "the stand-in {} was gone when the call returned",
        end.pid
    );
}
