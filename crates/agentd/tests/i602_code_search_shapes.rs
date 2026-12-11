//! Issue 602: which argument shapes of `code_search` the real server of agentd refuses, and how fast (the origin of the two refusals of 1 ms in
//! October, whose arguments are gone; the finding is inferred from this table). Every call goes through a socket to `server::start` with the
//! real `CodeSearch` backend; its `rg` is a stand-in script that records its arguments and finds nothing, so the cases run everywhere.
//!
//! The table prints one line per shape (`I602-SHAPE <shape> result=<word> ms=<server ms> text=<answer>`) before it asserts, so a run on any
//! commit shows the whole table.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::tools_support;

use agentd::direct::tools::backend::ToolContext;
use agentd::direct::tools::backends::rg::CodeSearch;
use agentd::direct::tools::server::{self, ServerHandle, Shared};
use agentd::direct::tools::stats::Counters;
use agentd::logging::MemoryLog;
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use tools_support::{request, rpc, text_of};

/// A value no answer and no log line may hold.
const CANARY: &str = "CANARY-i602-value";

/// The members a model is told it may send, in the order of the answer.
const ALLOWED: &str = "(allowed: pattern, fixed, paths, glob, maxResults, maxPerFile, filesOnly, count, context, includeHidden, includeIgnored)";

struct Served {
    shared: Arc<Shared>,
    handle: ServerHandle,
    log: Arc<MemoryLog>,
    base: PathBuf,
}

/// The real server over the real backend; `rg` is a script that writes its arguments to `args.txt` and exits 1 (no matches).
async fn serve() -> Served {
    let base = std::fs::canonicalize(common::scratch("i602-shapes")).unwrap();
    let work = base.join("work");
    std::fs::create_dir_all(work.join("src")).unwrap();
    let rg = base.join("rg");
    std::fs::write(
        &rg,
        format!(
            "#!/bin/sh\nprintf '%s\\n' \"$@\" > '{}'\nexit 1\n",
            base.join("args.txt").display()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&rg, std::fs::Permissions::from_mode(0o755)).unwrap();
    let log = MemoryLog::new();
    let ctx = ToolContext::for_directory(work, Counters::new());
    let backend = CodeSearch::with_program(rg.display().to_string());
    let shared = Shared::new(vec![Box::new(backend)], ctx, log.clone(), 7_500);
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let handle = server::start(listener, shared.clone());
    Served {
        shared,
        handle,
        log,
        base,
    }
}

impl Served {
    async fn call(&self, arguments: Value) -> Value {
        rpc(
            self.handle.addr(),
            &request(
                json!(1),
                "tools/call",
                json!({"name": "code_search", "arguments": arguments}),
            ),
        )
        .await
        .json()
    }

    /// What the stand-in `rg` was given last, one argument per line; empty when it never ran.
    fn take_args(&self) -> String {
        let p = self.base.join("args.txt");
        let text = std::fs::read_to_string(&p).unwrap_or_default();
        let _ = std::fs::write(&p, "");
        text
    }

    fn last_log_line(&self) -> String {
        self.log.lines().last().cloned().unwrap_or_default()
    }
}

/// `result=<word>` and `ms=<n>` of a log line of a call.
fn word_and_ms(line: &str) -> (String, u64) {
    let field = |key: &str| {
        line.split(' ')
            .find_map(|w| w.strip_prefix(key))
            .unwrap_or("")
            .to_string()
    };
    (field("result="), field("ms=").parse().unwrap_or(u64::MAX))
}

/// (shape, arguments, the word, how the answer starts). `ok` answers are `no matches` from the stand-in.
fn table() -> Vec<(&'static str, Value, &'static str, String)> {
    let unknown = |name: &str| format!("error: usage: unknown member {name} {ALLOWED}");
    vec![
        (
            "camelCase maxResults (as published)",
            json!({"pattern": "fn main", "maxResults": 20}),
            "ok",
            "no matches".into(),
        ),
        (
            "snake_case max_results",
            json!({"pattern": "fn main", "max_results": 20}),
            "ok",
            "no matches".into(),
        ),
        (
            "snake_case max_per_file",
            json!({"pattern": "fn main", "max_per_file": 2}),
            "ok",
            "no matches".into(),
        ),
        (
            "snake_case files_only",
            json!({"pattern": "fn main", "files_only": true}),
            "ok",
            "no matches".into(),
        ),
        (
            "path as one string",
            json!({"pattern": "fn main", "path": "src"}),
            "usage",
            unknown("path"),
        ),
        (
            "paths as one string",
            json!({"pattern": "fn main", "paths": "src"}),
            "usage",
            "error: usage: paths: must be a list of text".into(),
        ),
        (
            "maxResults as the string 20",
            json!({"pattern": "fn main", "maxResults": "20"}),
            "usage",
            "error: usage: maxResults: must be a whole number from 1 to 200".into(),
        ),
        (
            "query beside pattern",
            json!({"pattern": "fn main", "query": CANARY}),
            "usage",
            unknown("query"),
        ),
        (
            "regex beside pattern",
            json!({"pattern": "fn main", "regex": CANARY}),
            "usage",
            unknown("regex"),
        ),
        (
            "query without pattern",
            json!({"query": CANARY}),
            "usage",
            unknown("query"),
        ),
        (
            "both spellings of maxResults",
            json!({"pattern": "fn main", "maxResults": 5, "max_results": 5}),
            "usage",
            "error: usage: maxResults and max_results".into(),
        ),
        // Two refusals that come after the input check, still before ripgrep starts: a path outside the work tree and a missing path.
        (
            "paths entry outside the work tree",
            json!({"pattern": "fn main", "paths": ["../outside"]}),
            "refused",
            "error: refused: paths: an entry is outside the work tree".into(),
        ),
        (
            "paths entry that does not exist",
            json!({"pattern": "fn main", "paths": ["no-such-dir"]}),
            "usage",
            "error: usage: paths: an entry does not exist".into(),
        ),
    ]
}

#[tokio::test]
async fn i602_the_shapes_a_model_writes_through_the_real_server() {
    let s = serve().await;
    let mut seen = Vec::new();
    for (shape, arguments, _, _) in table() {
        let answer = s.call(arguments).await;
        let text = text_of(&answer);
        let line = s.last_log_line();
        let (word, ms) = word_and_ms(&line);
        let ran = !s.take_args().is_empty();
        println!("I602-SHAPE {shape:?} result={word} ms={ms} rg-ran={ran} text={text:?}");
        seen.push((
            text,
            line,
            word,
            ms,
            ran,
            answer["result"]["isError"].clone(),
        ));
    }
    for ((shape, _, want_word, want_start), (text, line, word, ms, ran, is_error)) in
        table().into_iter().zip(seen)
    {
        assert!(text.starts_with(&want_start), "{shape}: {text}");
        assert_eq!(word, want_word, "{shape}: {line}");
        assert!(
            line.contains(&format!("result={want_word} ")),
            "{shape}: {line}"
        );
        assert!(
            !text.contains(CANARY) && !line.contains(CANARY),
            "{shape}: a value is in {text} or {line}"
        );
        if want_word != "ok" {
            // A refusal comes before ripgrep starts, which is why it takes about a millisecond.
            assert!(!ran, "{shape}: ripgrep ran");
            assert_eq!(is_error, true, "{shape}");
            assert!(ms < 1_000, "{shape}: {ms} ms");
        } else {
            assert!(ran, "{shape}: ripgrep did not run");
            assert_eq!(is_error, false, "{shape}");
        }
    }
    let refusals = table().iter().filter(|r| r.2 != "ok").count() as u64;
    assert_eq!(s.shared.stats().to_counts().refused, refusals);
    s.handle.stop().await;
}

#[tokio::test]
async fn i602_max_results_through_the_server_runs_the_search_as_max_results_does() {
    let s = serve().await;
    let camel = s
        .call(json!({"pattern": "fn main", "maxResults": 3, "maxPerFile": 2, "filesOnly": false}))
        .await;
    let camel_args = s.take_args();
    let snake = s
        .call(
            json!({"pattern": "fn main", "max_results": 3, "max_per_file": 2, "files_only": false}),
        )
        .await;
    let snake_args = s.take_args();
    assert_eq!(text_of(&snake), "no matches", "{snake}");
    assert_eq!(snake["result"]["isError"], false);
    assert!(
        s.last_log_line().contains("result=ok "),
        "{}",
        s.last_log_line()
    );
    assert!(
        snake_args.lines().any(|a| a == "--max-count=3"),
        "{snake_args}"
    );
    assert_eq!((text_of(&camel), camel_args), (text_of(&snake), snake_args));
    let files = s
        .call(json!({"pattern": "fn main", "files_only": true}))
        .await;
    assert_eq!(files["result"]["isError"], false, "{files}");
    assert!(s.take_args().lines().any(|a| a == "--files-with-matches"));
    assert_eq!(s.shared.stats().to_counts().refused, 0);
    s.handle.stop().await;
}

#[tokio::test]
async fn i602_query_through_the_server_is_usage_that_names_it_and_the_log_says_result_usage() {
    let s = serve().await;
    let answer = s.call(json!({"pattern": "fn main", "query": CANARY})).await;
    let text = text_of(&answer);
    assert_eq!(answer["result"]["isError"], true);
    assert_eq!(
        text,
        format!("error: usage: unknown member query {ALLOWED}")
    );
    let line = s.last_log_line();
    assert!(
        line.starts_with("direct tools call tool=code_search result=usage ms="),
        "{line}"
    );
    assert!(s.take_args().is_empty(), "ripgrep never ran");
    let log = s.log.lines().join("\n");
    assert!(
        !log.contains(CANARY) && !log.contains("query"),
        "the log names a member or a value: {log}"
    );
    assert_eq!(s.shared.stats().to_counts().refused, 1);
    s.handle.stop().await;
}
