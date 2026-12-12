//! Issue 1322: no test of agentd binds a listener to port 0 of the loopback address, or of the wildcard address, by itself. A ham session
//! runs the tests inside the worker's Landlock domain, which closes a few TCP ports to connect and bind (port 80, agentd's listen port and
//! the credential port), and a `bind` to port 0 can still hand one of them out (13 of 200,000 binds in a sample of a session, issue 1295).
//! A listener on such a port is never reached, and its test fails for a cause outside the code it tests. A listener that a test, the rig
//! or the product under test connects to takes its port from the helpers of `common/mod.rs` (`reachable_listener`,
//! `reachable_tokio_listener`, `reachable_unlistened_port`, `reachable_wildcard_tokio_listener`), which ask each port once.
//!
//! This test reads every `.rs` file under `crates/agentd/tests` and names each line outside `common/mod.rs` (the helpers' own file) that
//! holds a bare bind text: the address of port 0 in quotes, the tuple of the host and port 0 given to `bind`, or the socket address of
//! its octets and port 0, for the loopback host and for the wildcard host (`0.0.0.0`, whose listener a test reaches on the loopback
//! address; `common::reachable_wildcard_tokio_listener` gives one). A line on the allowlist below stays, with its reason; an allowlist
//! entry that no line matches any more fails too, so the list cannot go stale.
//! This file holds none of those texts itself: [`bare_texts_of`] makes them at run time.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use std::path::Path;

/// The loopback host of the texts [`bare_texts`] makes.
const HOST: &str = "127.0.0.1";

/// The wildcard host: a bind to its port 0 is as bare as one to the loopback host's (review of issue 1322). A test that binds it and
/// connects to the loopback address at that port reads a port the session closes as the refusal it expects.
const WILDCARD: &str = "0.0.0.0";

/// The helpers' own file, which binds port 0 to find a reachable one.
const HELPERS: &str = "common/mod.rs";

/// The texts of a bare bind to port 0 of the loopback host, made at run time so that this file holds none of them: the quoted address
/// (which a `bind("…")` holds too), the tuple form of `bind`, and the socket address of the loopback octets and port 0 given to `bind`.
fn bare_texts() -> [String; 3] {
    bare_texts_of(HOST)
}

/// The three texts of [`bare_texts`] for the host `host`.
fn bare_texts_of(host: &str) -> [String; 3] {
    [
        format!("\"{host}:{}\"", 0),
        format!("bind((\"{host}\", {}))", 0),
        format!(
            "bind(std::net::SocketAddr::from(([{}], {})))",
            host.replace('.', ", "),
            0
        ),
    ]
}

/// Every text the scan names: those of the loopback host and of the wildcard host.
fn scanned_texts() -> Vec<String> {
    [HOST, WILDCARD]
        .into_iter()
        .flat_map(bare_texts_of)
        .collect()
}

/// A line that keeps its bare bind text: the file below `crates/agentd/tests`, the line's text without its indent, and why it stays.
pub struct Allowed {
    pub file: &'static str,
    pub line: &'static str,
    pub why: &'static str,
}

/// Why a socket held only to make a port busy stays: nobody connects to it.
const BUSY: &str = "a socket held only to make a port busy: nobody connects to it, so a port the session closes changes nothing";
/// Why an address text given to the product stays: it is no listener of the test.
const GIVEN: &str = "an address text the product parses or is given as an argument, no listener of the test: agentd takes its own port";

pub const ALLOWED: &[Allowed] = &[
    Allowed {
        file: "binary.rs",
        line: "let busy = std::net::TcpListener::bind(\"127.0.0.1:0\").unwrap();",
        why: BUSY,
    },
    Allowed {
        file: "binary.rs",
        line: ".args([\"serve\", \"--listen\", \"127.0.0.1:0\"])",
        why: GIVEN,
    },
    Allowed {
        file: "sandbox_dumpable.rs",
        line: ".args([\"serve\", \"--listen\", \"127.0.0.1:0\"])",
        why: GIVEN,
    },
    Allowed {
        file: "direct_tools_server.rs",
        line: "let taken = std::net::TcpListener::bind(\"127.0.0.1:0\").unwrap();",
        why: BUSY,
    },
    Allowed {
        file: "direct_tools_register.rs",
        line: "let taken = tokio::net::TcpListener::bind(\"127.0.0.1:0\").await.unwrap();",
        why: BUSY,
    },
    Allowed {
        file: "direct_research_hook.rs",
        line: "let taken = tokio::net::TcpListener::bind(\"127.0.0.1:0\").await.unwrap();",
        why: BUSY,
    },
    Allowed {
        file: "b883_first_process.rs",
        line: "let taken = std::net::TcpListener::bind(\"127.0.0.1:0\").unwrap();",
        why: BUSY,
    },
    Allowed {
        file: "b1013_rig_start_says_which.rs",
        line: "Some(\"127.0.0.1:0\".to_string()),",
        why: "the value the rig gives the worker's --listen, which the test asserts",
    },
    Allowed {
        file: "i1322_as_process_port.rs",
        line: "told.iter().all(|(_, listen)| listen == \"127.0.0.1:0\"),",
        why: "the value the rig gives each worker's --listen, which the test asserts",
    },
    Allowed {
        file: "direct_support/mod.rs",
        line: "listen: \"127.0.0.1:0\".parse().unwrap(),",
        why: GIVEN,
    },
    Allowed {
        file: "sandbox_policy.rs",
        line: "&Config::from_vars(|k| (k == \"AGENTD_LISTEN\").then(|| \"127.0.0.1:0\".to_string())),",
        why: GIVEN,
    },
    Allowed {
        file: "i1295_reachable_ports.rs",
        line: "let l = std::net::TcpListener::bind(\"127.0.0.1:0\").unwrap();",
        why: "the helpers' own test: it binds by itself to find a port its Landlock domain closes",
    },
];

/// Every `.rs` file under `dir`, as its path below `dir` with `/` between the parts and its text, in a stable order.
fn rust_files(dir: &Path) -> Vec<(String, String)> {
    fn walk(root: &Path, dir: &Path, out: &mut Vec<(String, String)>) {
        let mut entries: Vec<_> = std::fs::read_dir(dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .collect();
        entries.sort();
        for path in entries {
            if path.is_dir() {
                walk(root, &path, out);
            } else if path.extension().is_some_and(|e| e == "rs") {
                let rel: Vec<String> = path
                    .strip_prefix(root)
                    .unwrap()
                    .components()
                    .map(|c| c.as_os_str().to_string_lossy().into_owned())
                    .collect();
                out.push((rel.join("/"), std::fs::read_to_string(&path).unwrap()));
            }
        }
    }
    let mut out = Vec::new();
    walk(dir, dir, &mut out);
    out
}

/// What is wrong with `files` (path, text) under `allowed`: one sentence for each line with a bare bind text that no entry allows.
pub fn problems(files: &[(String, String)], allowed: &[Allowed]) -> Vec<String> {
    let texts = scanned_texts();
    let mut out = Vec::new();
    for (file, text) in files {
        if file == HELPERS {
            continue;
        }
        for (n, line) in text.lines().enumerate() {
            if !texts.iter().any(|t| line.contains(t.as_str())) {
                continue;
            }
            let line = line.trim();
            if !allowed.iter().any(|a| a.file == file && a.line == line) {
                out.push(format!(
                    "{file}:{}: a bare bind to port 0 outside common::reachable_listener and the allowlist: {line}",
                    n + 1
                ));
            }
        }
    }
    for a in allowed {
        let matched = files.iter().any(|(file, text)| {
            file == a.file
                && text.lines().any(|line| {
                    line.trim() == a.line && texts.iter().any(|t| line.contains(t.as_str()))
                })
        });
        if !matched {
            out.push(format!(
                "the allowlist entry {} `{}` matches no line: remove it or name the line it keeps",
                a.file, a.line
            ));
        }
    }
    out
}

#[test]
fn i1322_no_test_binds_port_0_by_itself_outside_the_helpers_and_the_allowlist() {
    let tests = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests");
    let files = rust_files(&tests);
    assert!(
        files.iter().any(|(f, _)| f == HELPERS),
        "the walk found the helpers' file under {}",
        tests.display()
    );
    for a in ALLOWED {
        assert!(
            !a.why.is_empty(),
            "the allowlist entry {} `{}` says why it stays",
            a.file,
            a.line
        );
    }
    let found = problems(&files, ALLOWED);
    assert!(
        found.is_empty(),
        "{} problems; a listener that a test, the rig or the product connects to takes common::reachable_listener or \
         common::reachable_tokio_listener:\n{}",
        found.len(),
        found.join("\n")
    );
}

/// The checker itself: a bind of either form outside the helpers' file and the allowlist is named with its file and line, the helpers'
/// file and an allowed line are not, and an allowlist entry that matches no line is named too.
#[test]
fn i1322_an_allowlist_entry_that_matches_nothing_fails_and_an_unlisted_bind_is_named() {
    let [quoted, tuple, octets] = bare_texts();
    let bind = format!("    let l = std::net::TcpListener::bind({quoted}).unwrap();");
    let bind_tuple = format!("    let l = std::net::TcpListener::{tuple}.unwrap();");
    let bind_octets = format!("    held.{octets}");
    let files = vec![
        ("a.rs".to_string(), format!("fn f() {{\n{bind}\n}}\n")),
        (
            "b/c.rs".to_string(),
            format!("fn g() {{\n{bind_tuple}\n}}\n"),
        ),
        (
            "d.rs".to_string(),
            format!("fn d() {{\n{bind_octets}\n}}\n"),
        ),
        (HELPERS.to_string(), format!("fn h() {{\n{bind}\n}}\n")),
        ("kept.rs".to_string(), format!("fn k() {{\n{bind}\n}}\n")),
    ];
    let kept = bind.trim().to_string();
    let allowed = [
        Allowed {
            file: "kept.rs",
            line: Box::leak(kept.into_boxed_str()),
            why: BUSY,
        },
        Allowed {
            file: "gone.rs",
            line: "let gone = 0;",
            why: BUSY,
        },
    ];
    let found = problems(&files, &allowed);
    assert_eq!(found.len(), 4, "{found:#?}");
    assert!(found[0].starts_with("a.rs:2: a bare bind"), "{found:#?}");
    assert!(found[1].starts_with("b/c.rs:2: a bare bind"), "{found:#?}");
    assert!(found[2].starts_with("d.rs:2: a bare bind"), "{found:#?}");
    assert_eq!(
        found[3],
        "the allowlist entry gone.rs `let gone = 0;` matches no line: remove it or name the line it keeps",
        "{found:#?}"
    );
}

/// Review of issue 1322: a bind to port 0 of the wildcard address is a bare bind too. A test that binds it and then connects to the
/// loopback address at that port reads a port the session closes (`EACCES`) as the refusal it expects, so it can pass without testing
/// the product. The three forms of the wildcard address are named like those of the loopback address.
#[test]
fn d1322fix_a_bind_to_port_0_of_the_wildcard_address_is_named() {
    let host = WILDCARD;
    let quoted = format!(
        "let l = tokio::net::TcpListener::bind(\"{host}:{}\").await.unwrap();",
        0
    );
    let tuple = format!(
        "let l = std::net::TcpListener::bind((\"{host}\", {})).unwrap();",
        0
    );
    let octets = format!(
        "held.bind(std::net::SocketAddr::from(([{}], {})))",
        host.replace('.', ", "),
        0
    );
    let files = vec![
        (
            "w1.rs".to_string(),
            format!("fn a() {{\n    {quoted}\n}}\n"),
        ),
        ("w2.rs".to_string(), format!("fn b() {{\n    {tuple}\n}}\n")),
        (
            "w3.rs".to_string(),
            format!("fn c() {{\n    {octets}\n}}\n"),
        ),
        (
            HELPERS.to_string(),
            format!("fn h() {{\n    {quoted}\n}}\n"),
        ),
        (
            "other.rs".to_string(),
            format!("fn d() {{\n    let a = \"{host}:3130\";\n}}\n"),
        ),
    ];
    let found = problems(&files, &[]);
    assert_eq!(found.len(), 3, "{found:#?}");
    assert!(found[0].starts_with("w1.rs:2: a bare bind"), "{found:#?}");
    assert!(found[1].starts_with("w2.rs:2: a bare bind"), "{found:#?}");
    assert!(found[2].starts_with("w3.rs:2: a bare bind"), "{found:#?}");
}
