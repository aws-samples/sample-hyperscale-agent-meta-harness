//! Issue 1514: what agentd says of an upload that failed (its log lines and the run's error) has its values hidden before any cut. The store's own
//! message can hold a value; a line that hides AWS key ids alone keeps every other one, and a cut in front of the hiding leaves a part of a value
//! that no form matches any more.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;
use crate::i1488_report_saved::{run_with, settings, start};

use agentd::direct::classify::not_replaced_text;
use agentd::direct::messages::earlier::{Earlier, Log, Sink};
use agentd::logging::MemoryLog;
use agentd::s3::s3_error;
use agentd::secrets::SecretSet;
use direct_support::Direct;
use std::sync::Arc;
use std::time::Duration;

/// A value made here, so that none of this form is in the file: lower-case letters only, which nothing knows without its name.
fn value() -> String {
    ('a'..='z').cycle().skip(3).take(60).collect()
}

/// No part of the value of eight characters is in `text`.
fn holds_no_part(text: &str) {
    let value = value();
    let found = value.as_bytes().windows(8).find(|w| {
        let part = std::str::from_utf8(w).unwrap();
        text.contains(part)
    });
    assert_eq!(found, None, "a part of the value stays in {text:?}");
}

/// `lead` characters, then the value behind its name, then more words.
fn message(lead: usize) -> String {
    format!("{} password={} was refused", "- ".repeat(lead / 2), value())
}

#[test]
fn i1514_no_part_of_a_value_stays_across_the_cut_of_an_upload_error() {
    for lead in [0, 900, 960] {
        holds_no_part(&not_replaced_text(&message(lead)));
    }
    let long = not_replaced_text(&"x ".repeat(2_000));
    assert!(long.chars().count() < 1_100, "the cut stays: {long}");
}

/// The message of the store is cut on its own before the line is made.
#[test]
fn i1514_no_part_of_a_value_stays_across_the_cut_of_the_stores_message() {
    for lead in [0, 250, 280] {
        let body = format!(
            "<Error><Code>InternalError</Code><Message>{}</Message></Error>",
            message(lead)
        );
        let said = s3_error("PUT", "s3://bucket/key", 500, body.as_bytes());
        assert!(
            said.starts_with("s3 PUT s3://bucket/key returned 500 InternalError: "),
            "{said}"
        );
        holds_no_part(&said);
    }
}

/// The lines of `d`'s log that start with `start`; there is at least one.
fn lines(d: &Direct, start: &str) -> Vec<String> {
    let all = d.log.lines();
    let found: Vec<String> = all
        .iter()
        .filter(|l| l.starts_with(start))
        .cloned()
        .collect();
    assert!(!found.is_empty(), "no line starts with {start:?}: {all:?}");
    found
}

#[tokio::test(flavor = "multi_thread")]
async fn i1514_the_lines_of_a_report_and_a_summary_that_did_not_go_up_hold_no_value() {
    let d = start("echo \"1 passed in 0.01s\"\n".into()).await;
    for object in ["test-report.json", "summary.json"] {
        d.aws.fail_puts_saying(object, 20, &message(0));
    }
    let resp = run_with(&d, settings(4_096)).await;
    for start in [
        "direct report not uploaded: s3 PUT ",
        "direct report not uploaded without the commands' output: s3 PUT ",
        "direct turn summary not uploaded: s3 PUT ",
    ] {
        for line in lines(&d, start) {
            assert!(line.contains(" returned 500 InternalError: "), "{line}");
            assert!(line.contains("<redacted>"), "{line}");
            holds_no_part(&line);
        }
    }
    let error = resp.error.unwrap();
    assert!(error.contains("upload: s3 PUT "), "{error}");
    holds_no_part(&error);
}

/// A bucket whose refusal of a put holds the value behind `lead` characters.
struct Refuses(usize);

impl Sink for Refuses {
    fn put<'a>(&'a self, _json: Vec<u8>) -> agentd::BoxFuture<'a, Result<(), String>> {
        let said = message(self.0);
        Box::pin(async move { Err(said) })
    }
}

/// The record of the user's messages is an upload too.
#[tokio::test]
async fn i1514_the_line_of_a_message_record_that_did_not_go_up_holds_no_value() {
    for lead in [0, 960] {
        let mem = MemoryLog::new();
        let log = Log::start(
            &common::scratch("i1514-record"),
            1,
            Earlier::default(),
            SecretSet::default(),
            Some(Arc::new(Refuses(lead)) as Arc<dyn Sink>),
            mem.clone(),
        );
        log.delivered(1, "keep going");
        log.flush(Duration::from_secs(60)).await;
        let all = mem.lines();
        let line = all
            .iter()
            .find(|l| l.contains("earlier messages: the record was not stored: "));
        holds_no_part(line.unwrap_or_else(|| panic!("{all:?}")));
    }
}
