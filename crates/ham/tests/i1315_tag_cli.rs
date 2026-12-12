//! Issue 1315: `ham tag <runId> <tag>...` adds and removes the person's tags on one run from a shell, with the words and rules of `/tag`
//! (`kind:value` or a bare word adds, `-kind:value` removes), as one edit of `POST /v1/tags/edit`. It prints the run's tags after the edit, and
//! `--json` prints the result. A word that breaks a rule of `/tag` is a usage error (exit 2) with the reason `/tag` shows, and nothing is sent;
//! a tag that looks like a key, token or password is refused without being printed back. With several backends the edit reaches the backend
//! that holds the run. The compiled `ham` runs against the loopback stand-in stage of `tests/support` (the real control-api handler over an
//! in-memory store); the AWS identity is a test-only stand-in in a `credential_process` profile, and nothing leaves 127.0.0.1.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use home::{Home, ham, new_run, text};
use serde_json::{Value, json};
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

/// The bodies of the tag edits the stage received, as JSON.
fn edits(fake: &Fake) -> Vec<Value> {
    fake.mem
        .posts("/v1/tags/edit")
        .iter()
        .map(|s| serde_json::from_slice(&s.body).unwrap())
        .collect()
}

/// The `/v1` calls that are not reads.
fn writes(fake: &Fake) -> Vec<String> {
    fake.mem
        .seen()
        .iter()
        .filter(|s| s.path.starts_with("/v1/") && s.method != "GET")
        .map(|s| format!("{} {}", s.method, s.path))
        .collect()
}

/// A key-shaped word, built at run time so that no key-like text is in the file.
fn key_shaped() -> String {
    ["AK", "IA", "IOSFODNN7", "EXAMPLE"].concat()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1315_ham_tag_sends_one_edit_with_the_add_and_the_removal_and_prints_the_tags() {
    let fake = Fake::start().await;
    let run = new_run(&fake, "i1315-tag-edit").await;
    let h = home::home(&fake, "i1315-tag-edit");
    let o = ham(&h, &["tag", &run, "topic:x", "Label-Y"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let o = ham(&h, &["tag", &run, "topic:z", "-topic:label-y"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let sent = edits(&fake);
    assert_eq!(sent.len(), 2, "one edit per command: {sent:?}");
    assert_eq!(
        sent[1],
        json!({"edits": [{"runId": run, "add": ["topic:z"], "remove": ["topic:label-y"]}]}),
        "the words in their normal form, as /tag sends them"
    );
    assert_eq!(
        text(&o.stdout).trim_end(),
        format!("{run}  tags now: topic:x topic:z"),
        "{}",
        said(&o)
    );
    assert_eq!(text(&o.stderr), "", "{}", said(&o));
    // The same edit again changes nothing and says so.
    let o = ham(&h, &["tag", &run, "topic:z", "-topic:label-y"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    assert_eq!(
        text(&o.stdout).trim_end(),
        format!("{run}  no change · tags now: topic:x topic:z")
    );
    // `--json` prints the result of the edit.
    let o = ham(&h, &["tag", &run, "tech:rust", "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    let line: Value =
        serde_json::from_str(text(&o.stdout).trim()).unwrap_or_else(|_| panic!("{}", said(&o)));
    assert_eq!(line["runId"], run.as_str());
    assert_eq!(line["status"], "ok");
    assert_eq!(line["tags"], json!(["topic:x", "topic:z", "tech:rust"]));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1315_ham_tag_refuses_a_bad_tag_before_any_call_with_the_reason_of_tag() {
    let fake = Fake::start().await;
    let run = new_run(&fake, "i1315-tag-bad").await;
    let h = home::home(&fake, "i1315-tag-bad");
    let before = writes(&fake);
    for (words, reason) in [
        (
            vec!["label:billing"],
            "the kind of a tag is project, topic or tech",
        ),
        (
            vec!["topic:a", "-topic:a"],
            "one edit cannot add and remove the same tag",
        ),
        (vec!["-"], "a + or - needs a tag after it"),
    ] {
        let mut args = vec!["tag", run.as_str()];
        args.extend(words.iter().copied());
        let o = ham(&h, &args).await;
        assert_eq!(o.status.code(), Some(2), "{words:?}: {}", said(&o));
        assert!(text(&o.stderr).contains(reason), "{words:?}: {}", said(&o));
        assert_eq!(text(&o.stdout), "", "{words:?}: {}", said(&o));
    }
    // A key-shaped tag is refused without being printed back.
    let key = key_shaped();
    let o = ham(&h, &["tag", &run, &format!("tech:{key}")]).await;
    assert_eq!(o.status.code(), Some(2), "{}", said(&o));
    let all = format!("{}{}", text(&o.stdout), text(&o.stderr));
    assert!(
        all.contains("a tag holds nothing that looks like a key, token or password"),
        "{}",
        said(&o)
    );
    assert!(!all.contains(&key), "the key shape is never printed back");
    // No tag at all is a usage error too.
    let o = ham(&h, &["tag", &run]).await;
    assert_eq!(o.status.code(), Some(2), "{}", said(&o));
    assert_eq!(writes(&fake), before, "nothing was sent");
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1315_with_several_backends_ham_tag_reaches_the_backend_that_holds_the_run() {
    let work = Fake::start().await;
    let spare = Fake::start().await;
    let run = new_run(&spare, "i1315-tag-spare").await;
    let h: Home = home::home_with(&work.endpoint, "i1315-tag-many", "ham-test");
    let mut config = "configVersion = 1\ndefaultBackend = \"work\"\n".to_string();
    for (alias, fake) in [("work", &work), ("spare", &spare)] {
        config.push_str(&format!(
            "\n[[backend]]\nalias = \"{alias}\"\napiEndpoint = \"{}\"\nregion = \"{REGION}\"\nawsProfile = \"ham-test\"\n",
            fake.endpoint
        ));
    }
    std::fs::write(h.config.join("ham/config.toml"), config).unwrap();
    let o = ham(&h, &["tag", &run, "topic:x"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    assert_eq!(
        edits(&spare).len(),
        1,
        "the backend that holds the run gets the edit"
    );
    assert!(edits(&work).is_empty(), "the other backend gets none");
    assert!(
        text(&o.stdout).contains("tags now: topic:x"),
        "{}",
        said(&o)
    );
}

/// A run the stage does not hold is refused with the stage's word, exit 1.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1315_ham_tag_of_a_run_the_stage_does_not_hold_exits_1() {
    let fake = Fake::start().await;
    let h = home::home(&fake, "i1315-tag-missing");
    let o = ham(&h, &["tag", "01K6A0000000000000000000ZZ", "topic:x"]).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    assert!(text(&o.stderr).contains("run not found"), "{}", said(&o));
}

/// A stage without the route of tag edits answers 404: exit 1 with the sentence `/tag` shows for it, and nothing on standard output.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1315_ham_tag_on_a_stage_without_the_route_exits_1_with_the_words_of_tag() {
    let fake = Fake::start().await;
    let run = new_run(&fake, "i1315-tag-no-route").await;
    fake.faults
        .tags_edit_missing
        .store(true, std::sync::atomic::Ordering::SeqCst);
    let h = home::home(&fake, "i1315-tag-no-route");
    let o = ham(&h, &["tag", &run, "topic:x"]).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    assert!(
        text(&o.stderr).contains(ham::api::TAGS_UNSUPPORTED),
        "{}",
        said(&o)
    );
    assert_eq!(text(&o.stdout), "", "{}", said(&o));
}

/// The stage's own rules (the cap of 12 tags you added to a run) refuse an edit the client's check lets through: exit 1 with the stage's
/// rule; with `--json` the result line is printed and the exit code is still 1.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1315_ham_tag_refused_by_the_stage_s_rule_exits_1_with_the_rule() {
    let fake = Fake::start().await;
    let run = new_run(&fake, "i1315-tag-cap").await;
    let h = home::home(&fake, "i1315-tag-cap");
    let first: Vec<String> = (0..6).map(|i| format!("topic:a-{i}")).collect();
    let second: Vec<String> = (0..6).map(|i| format!("topic:b-{i}")).collect();
    for words in [&first, &second] {
        let mut args = vec!["tag", run.as_str()];
        args.extend(words.iter().map(String::as_str));
        let o = ham(&h, &args).await;
        assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    }
    let o = ham(&h, &["tag", &run, "topic:c"]).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let err = text(&o.stderr);
    assert!(err.contains("nothing was changed"), "{}", said(&o));
    assert_eq!(text(&o.stdout), "", "{}", said(&o));
    let o = ham(&h, &["tag", &run, "topic:c", "--json"]).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let line: Value =
        serde_json::from_str(text(&o.stdout).trim()).unwrap_or_else(|_| panic!("{}", said(&o)));
    assert_eq!(line["status"], "invalid", "{line}");
}
