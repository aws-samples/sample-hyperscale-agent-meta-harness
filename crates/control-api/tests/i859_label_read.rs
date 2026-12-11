//! Issue 859, point 4: the limit of the release label read is a setting, and every miss is one log line that a query can count.
//!
//! control-api reads the limit from its environment (`RELEASE_LABEL_READ_MS`, whole milliseconds from 100 to 5,000; 500 when it is unset, and
//! 500 with one line that names the value when it is no value of that range). `ReleaseLabel::new` reads the variable; `ReleaseLabel::configured`
//! takes the value and the writer of log lines, so these cases need no change of the process environment. A read that fails or gets no answer
//! in time reports the compiled version, as before, and writes one JSON line with the member `releaseLabelMiss` (`timeout` or `error`) and the
//! limit in `limitMs` beside its `diagnostic` text. A healthy read writes nothing and reports what it reported before.
#![allow(clippy::unwrap_used)]

use control_api::version::{
    LabelParameters, LabelStore, READ_TIMEOUT, READ_TIMEOUT_VARIABLE, ReleaseLabel, VERSION,
    read_timeout_from,
};
use serde_json::Value;
use std::sync::{Arc, Mutex};
use std::time::Duration;

const TREE: &str = "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa";

fn newer_than_compiled() -> String {
    let (major, minor) = VERSION.split_once('.').unwrap();
    format!("{major}.{:02}", minor.parse::<u32>().unwrap() + 1)
}

/// A store that answers after `delay`, with a label that names the live tree, or with an error.
struct Store {
    delay: Duration,
    fails: bool,
}

impl LabelStore for Store {
    async fn read(&self) -> Result<LabelParameters, String> {
        tokio::time::sleep(self.delay).await;
        if self.fails {
            return Err("AccessDeniedException".into());
        }
        Ok(LabelParameters {
            label: Some(format!("{} {TREE}", newer_than_compiled())),
            tree: Some(TREE.into()),
        })
    }
}

/// One read through `ReleaseLabel::configured` with the setting `value`: the version it reported and every line it wrote, parsed.
async fn read_once(delay: Duration, fails: bool, value: Option<&str>) -> (String, Vec<Value>) {
    let lines: Arc<Mutex<Vec<String>>> = Arc::default();
    let sink = lines.clone();
    let label = ReleaseLabel::configured(Store { delay, fails }, value, move |l: &str| {
        sink.lock().unwrap().push(l.to_string())
    });
    let version = label.current().await;
    let parsed = lines
        .lock()
        .unwrap()
        .iter()
        .map(|l| {
            serde_json::from_str::<Value>(l)
                .unwrap_or_else(|e| panic!("{l:?} is no JSON line: {e}"))
        })
        .collect();
    (version, parsed)
}

/// The lines of a miss: those with the member a log query counts.
fn misses(lines: &[Value]) -> Vec<&Value> {
    lines
        .iter()
        .filter(|l| l.get("releaseLabelMiss").is_some())
        .collect()
}

#[tokio::test]
async fn i859_the_limit_of_the_label_read_comes_from_the_setting() {
    assert_eq!(READ_TIMEOUT_VARIABLE, "RELEASE_LABEL_READ_MS");
    assert_eq!(
        READ_TIMEOUT,
        Duration::from_millis(500),
        "the default stays 500 ms"
    );
    // A store that answers after 900 ms: under the default that is a miss, under a limit of 4,000 ms the label is read.
    let slow = Duration::from_millis(900);
    let (reported, lines) = read_once(slow, false, Some("4000")).await;
    assert_eq!(
        reported,
        newer_than_compiled(),
        "TRIGGER PRESENT: with RELEASE_LABEL_READ_MS=4000 the read waits for the answer that came after 900 ms: {lines:?}"
    );
    assert!(misses(&lines).is_empty(), "no miss: {lines:?}");
    let (reported, lines) = read_once(slow, false, None).await;
    assert_eq!(reported, VERSION, "unset, the limit is 500 ms: {lines:?}");
    let miss = misses(&lines);
    assert_eq!(miss.len(), 1, "one line for the one miss: {lines:?}");
    assert_eq!(miss[0]["limitMs"], 500, "{lines:?}");
}

#[tokio::test]
async fn i859_each_miss_is_one_line_with_a_fixed_member_a_query_counts() {
    let (reported, lines) = read_once(Duration::from_secs(30), false, Some("200")).await;
    assert_eq!(
        reported, VERSION,
        "a read without an answer reports the compiled version"
    );
    let miss = misses(&lines);
    assert_eq!(
        miss.len(),
        1,
        "TRIGGER PRESENT: one line with the member releaseLabelMiss for a read that got no answer: {lines:?}"
    );
    assert_eq!(miss[0]["releaseLabelMiss"], "timeout", "{lines:?}");
    assert_eq!(
        miss[0]["limitMs"], 200,
        "the line names the limit that was used: {lines:?}"
    );
    assert!(
        miss[0]["diagnostic"]
            .as_str()
            .unwrap()
            .starts_with("release label not read: no answer within 200 ms"),
        "the text of the diagnostic keeps its words: {lines:?}"
    );
    // a read that fails is counted under its own word
    let (reported, lines) = read_once(Duration::ZERO, true, None).await;
    assert_eq!(reported, VERSION);
    let miss = misses(&lines);
    assert_eq!(miss.len(), 1, "{lines:?}");
    assert_eq!(miss[0]["releaseLabelMiss"], "error", "{lines:?}");
    assert_eq!(miss[0]["limitMs"], 500, "{lines:?}");
    assert_eq!(
        miss[0]["diagnostic"], "release label not read: AccessDeniedException",
        "the line keeps the store's words: {lines:?}"
    );
    assert_eq!(lines.len(), 1, "nothing else is written: {lines:?}");
}

#[test]
fn i859_a_limit_outside_its_bounds_keeps_the_default_and_says_why() {
    for bad in ["0", "99", "5001", "half a second", "-5", "1.5"] {
        let (limit, note) = read_timeout_from(Some(bad));
        assert_eq!(limit, READ_TIMEOUT, "{bad:?}");
        let note = note.unwrap_or_else(|| panic!("{bad:?}: a value it does not take is said"));
        let text = serde_json::from_str::<Value>(&note).unwrap()["diagnostic"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            text.contains("RELEASE_LABEL_READ_MS")
                && text.contains("100 to 5000")
                && text.contains("500 ms"),
            "{bad:?}: the line names the variable, its bounds and the limit it keeps: {text}"
        );
    }
    // unset or empty is no value: the default, said by nobody
    for none in [None, Some(""), Some("  ")] {
        assert_eq!(read_timeout_from(none), (READ_TIMEOUT, None), "{none:?}");
    }
    // the bounds themselves are taken, and blanks around a number do not matter
    for (good, ms) in [("100", 100), ("5000", 5000), (" 750 ", 750), ("0500", 500)] {
        assert_eq!(
            read_timeout_from(Some(good)),
            (Duration::from_millis(ms), None),
            "{good:?}"
        );
    }
}

/// The child of the next test: one read through `ReleaseLabel::new`, the constructor of the Lambda, with a store that answers after 900 ms.
/// It prints the version it reported. Without `I859_CHILD` (a plain run of the suite) it does nothing.
#[tokio::test]
async fn i859_child_reads_through_the_constructor_of_the_lambda() {
    if std::env::var_os("I859_CHILD").is_none() {
        return;
    }
    let label = ReleaseLabel::new(Store {
        delay: Duration::from_millis(900),
        fails: false,
    });
    println!("I859-REPORTED {}", label.current().await);
}

/// `ReleaseLabel::new` reads `RELEASE_LABEL_READ_MS` of the process environment. The workspace forbids the unsafe `set_var`, so the test runs
/// this test program again with the variable set for the child alone.
#[test]
fn i859_the_constructor_of_the_lambda_reads_the_variable() {
    let reported = |value: Option<&str>| {
        // nosemgrep: current-exe -- the test runs its own test program again with one variable set, a path to run and not a trust or access decision
        let mut cmd = std::process::Command::new(std::env::current_exe().unwrap());
        cmd.args([
            "--exact",
            "i859_label_read::i859_child_reads_through_the_constructor_of_the_lambda",
            "--nocapture",
            "--test-threads=1",
        ])
        .env("I859_CHILD", "1")
        .env_remove(READ_TIMEOUT_VARIABLE);
        if let Some(v) = value {
            cmd.env(READ_TIMEOUT_VARIABLE, v);
        }
        let out = cmd.output().unwrap();
        let text = String::from_utf8_lossy(&out.stdout).into_owned();
        assert!(
            out.status.success(),
            "{text}{}",
            String::from_utf8_lossy(&out.stderr)
        );
        text.lines()
            .find_map(|l| l.split_once("I859-REPORTED ").map(|(_, v)| v.trim()))
            .unwrap_or_else(|| panic!("no version reported: {text}"))
            .to_string()
    };
    assert_eq!(
        reported(Some("4000")),
        newer_than_compiled(),
        "TRIGGER PRESENT: RELEASE_LABEL_READ_MS=4000 in the function's environment lets the read wait for an answer after 900 ms"
    );
    assert_eq!(reported(None), VERSION, "unset, the limit is 500 ms");
}
