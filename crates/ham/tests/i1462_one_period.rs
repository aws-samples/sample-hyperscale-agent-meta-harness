//! Issue 1462: the words of a failed read before a follow-up or a review run join the error text and the next sentence with one period,
//! whether the error text ends in a period (the words of an unresolved stage address do) or not.
#![allow(clippy::unwrap_used)]

use ham::cli::{follow_up_read_failed, review_head_read_failed};

const RUN: &str = "01K6A0000000000000000000P1";
const WITH: &str = "the stage address does not resolve (stage-host.example). The stage may have been removed or replaced.";
const WITHOUT: &str = "HTTP 503: the stage is busy (unavailable)";

#[test]
fn i1462_the_follow_up_line_has_one_period_before_the_next_sentence() {
    for explicit in [true, false] {
        for error in [WITH, WITHOUT] {
            let line = follow_up_read_failed(RUN, error, explicit);
            let bare = error.strip_suffix('.').unwrap_or(error);
            assert!(
                line.starts_with(&format!("GET /v1/runs/{RUN}: {bare}. A follow-up ")),
                "{line}"
            );
            assert!(!line.contains(".."), "{line}");
            if explicit {
                assert!(
                    line.ends_with(" A follow-up keeps the --read repositories, the compute choice, the engine and the model of the run it continues; to start it without reading that run add --no-carry, --model <id|alias> and --engine <name>."),
                    "{line}"
                );
            } else {
                assert!(
                    line.ends_with(" A follow-up goes where the run it continues went; to choose the target yourself add --s3-only or --repo cc:<name>."),
                    "{line}"
                );
            }
        }
    }
}

#[test]
fn i1462_the_review_line_has_one_period_before_the_next_sentence() {
    for error in [WITH, WITHOUT] {
        let line = review_head_read_failed(RUN, error);
        let bare = error.strip_suffix('.').unwrap_or(error);
        assert_eq!(
            line,
            format!(
                "GET /v1/runs/{RUN}/head: {bare}. A review run starts only from a run that delivered its work; nothing was started."
            )
        );
        assert!(!line.contains(".."), "{line}");
    }
}
