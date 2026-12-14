//! Issue 1360: `ham say <runId> <text> --next` to a run whose last seal has closed admission, while the run is still ending (its stage has
//! not finished). The binary runs against the local `/v1` API, which runs the real control-api handler and the real message ledger: the
//! send is refused 409 `run-sealed`, `ham say` exits 1, and its line says the work is delivered when the run ends, never that it is now.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use home::{ham, home, new_run, text};
use support::Fake;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1360_ham_say_after_the_last_seal_is_refused_with_words_that_say_the_work_is_delivered_when_the_run_ends()
 {
    let fake = Fake::start().await;
    let run = new_run(&fake, "i1360-sealed").await;
    fake.mem.add_agent(&run, "direct", "root", "running");
    fake.mem.enable_messages(&run);
    // The run's last seal closes admission while the stage still runs (the end sequence delivers the work after it).
    message_ledger::Ledger::new(fake.mem.msgs.clone())
        .close(&run, message_ledger::CloseReason::Finalize)
        .await
        .unwrap();
    let h = home(&fake, "i1360-sealed");
    let o = ham(&h, &["say", &run, "Keep the old file name.", "--next"]).await;
    assert_eq!(o.status.code(), Some(1), "{}", text(&o.stderr));
    let err = text(&o.stderr);
    assert!(
        err.starts_with(&format!(
            "ham: run {run} did not take the message: HTTP 409: "
        )),
        "{err}"
    );
    assert!(err.contains("the run is ending"), "{err}");
    assert!(err.contains("(run-sealed)"), "{err}");
    assert!(
        err.contains("delivered when the run ends"),
        "the refusal does not say when the work is delivered: {err}"
    );
    assert!(
        !err.contains("the work is delivered,"),
        "the refusal says the work is delivered while the run is still ending: {err}"
    );
}
