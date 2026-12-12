//! Review of issue 1315: `api::run_on_no_backend` reads only the answer of the plane of several backends for this run, a 404
//! `not-found` whose message is `ham_core::backends::not_found_message` of the run. A stage without the route (its 404 says "no such route"),
//! the plane's answer about another run, another code and another status are not it, and a stage without the route keeps
//! `api::TAGS_UNSUPPORTED`. The compiled `ham` test of the same fix is `d1315hfix_tag_unknown_run.rs`; this file holds the function's own
//! cases, apart, because it names the function and so cannot compile at the base.

use ham::api::{ApiError, TAGS_UNSUPPORTED, run_on_no_backend, tags_failure};
use harness_protocol::api::ApiError as WireError;

const ID: &str = "01K6A0000000000000000000ZZ";

fn answer(status: u16, code: &str, message: &str) -> ApiError {
    ApiError::Http {
        status,
        error: WireError {
            code: code.into(),
            message: message.into(),
            request_id: None,
        },
    }
}

fn plane() -> String {
    ham_core::backends::not_found_message(ID, &["work".into(), "spare".into()])
}

#[test]
fn d1315hfix_the_plane_s_not_found_of_this_run_is_a_run_on_no_backend() {
    let p = plane();
    assert_eq!(
        run_on_no_backend(&answer(404, "not-found", &p), ID),
        Some(p.as_str())
    );
}

#[test]
fn d1315hfix_a_stage_without_the_route_is_no_run_on_no_backend() {
    let no_route = answer(404, "not-found", "no such route");
    assert_eq!(run_on_no_backend(&no_route, ID), None);
    assert_eq!(tags_failure(&no_route), TAGS_UNSUPPORTED);
}

#[test]
fn d1315hfix_the_plane_s_not_found_of_another_run_is_not_this_run_s() {
    assert_eq!(
        run_on_no_backend(
            &answer(404, "not-found", &plane()),
            "01K6A0000000000000000000R1"
        ),
        None
    );
}

#[test]
fn d1315hfix_the_words_with_another_code_or_status_are_no_run_on_no_backend() {
    assert_eq!(
        run_on_no_backend(&answer(404, "no-snapshot", &plane()), ID),
        None
    );
    assert_eq!(
        run_on_no_backend(&answer(400, "not-found", &plane()), ID),
        None
    );
}
