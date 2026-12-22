//! Issue 1489: the three-way result of a review round, as one pure rule (`review::round_result`). A round is `completed` only when its turn
//! was reported done (`end_turn` with a message) and that message is text the engine wrote after the round's last tool call (`closing`); the
//! user's cancel is `cancelled`; every other end is `failed`. All eight inputs.

use agentd::direct::review::round_result;
use harness_protocol::direct::{REVIEW_CANCELLED, REVIEW_COMPLETED, REVIEW_FAILED};

#[test]
fn i1489_round_result_over_all_eight_inputs() {
    // (reported_done, closing, cancelled) -> result
    let table = [
        ((true, true, false), REVIEW_COMPLETED),
        ((true, true, true), REVIEW_COMPLETED),
        ((true, false, false), REVIEW_FAILED),
        ((true, false, true), REVIEW_CANCELLED),
        ((false, true, false), REVIEW_FAILED),
        ((false, true, true), REVIEW_CANCELLED),
        ((false, false, false), REVIEW_FAILED),
        ((false, false, true), REVIEW_CANCELLED),
    ];
    for ((done, closing, cancelled), want) in table {
        assert_eq!(
            round_result(done, closing, cancelled),
            want,
            "reported_done {done}, closing {closing}, cancelled {cancelled}"
        );
    }
}
