//! Review of issue 1315: with several backends, `ham tag <runId> ...` on a run that no backend holds says that the run was not
//! found (the plane's answer of issue 1273, which names every backend it asked), exit 1, and never that the stage needs a newer backend.
//! The compiled `ham` runs against two loopback stand-in stages of `tests/support`; nothing leaves 127.0.0.1.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use home::{Home, ham, text};
use std::process::Output;
use support::{Fake, REGION};

fn said(o: &Output) -> String {
    format!(
        "exit {:?}\nstdout: {}\nstderr: {}",
        o.status.code(),
        text(&o.stdout),
        text(&o.stderr)
    )
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1315hfix_with_two_backends_ham_tag_of_an_unknown_run_says_run_not_found() {
    let work = Fake::start().await;
    let spare = Fake::start().await;
    let h: Home = home::home_with(&work.endpoint, "d1315hfix-tag-unknown", "ham-test");
    let mut config = "configVersion = 1\ndefaultBackend = \"work\"\n".to_string();
    for (alias, fake) in [("work", &work), ("spare", &spare)] {
        config.push_str(&format!(
            "\n[[backend]]\nalias = \"{alias}\"\napiEndpoint = \"{}\"\nregion = \"{REGION}\"\nawsProfile = \"ham-test\"\n",
            fake.endpoint
        ));
    }
    std::fs::write(h.config.join("ham/config.toml"), config).unwrap();
    let id = "01K6A0000000000000000000ZZ";
    let o = ham(&h, &["tag", id, "topic:x"]).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let err = text(&o.stderr);
    assert!(err.contains("run not found"), "{}", said(&o));
    assert!(
        err.contains(&format!("no run {id} on any backend")),
        "the plane's words, which name the backends asked: {}",
        said(&o)
    );
    assert_eq!(
        err.trim_end(),
        format!("ham: tag {id}: run not found: no run {id} on any backend (asked work and spare)"),
        "the line the user guide quotes: {}",
        said(&o)
    );
    assert!(!err.contains("newer backend"), "{}", said(&o));
    assert!(!err.contains("ham update"), "{}", said(&o));
    assert_eq!(text(&o.stdout), "", "{}", said(&o));
    for fake in [&work, &spare] {
        assert!(
            fake.mem.posts("/v1/tags/edit").is_empty(),
            "no backend gets an edit"
        );
    }
}
