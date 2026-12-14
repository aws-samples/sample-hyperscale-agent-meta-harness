//! Issue 1322 (and issue 1295): no listener of the shared test support of `ham` (`tests/support/`) binds port 0 of the loopback address, or
//! of the wildcard address, by itself. A ham session runs the tests inside the worker's Landlock domain, which closes a few TCP ports to
//! connect, and a `bind` to port 0 can still hand one of them out: `ham::all b804_update::b804_no_wait_stops_at_once_with_the_list` failed in
//! a clean-checkout report that way, because the fake of `support::Fake::start_with` was never reached. A listener that a test connects to
//! takes its port from `support::reachable` (`reachable_listener`, `reachable_tokio_listener`), which asks each port once, as
//! `crates/agentd/tests/common/mod.rs` does.
//!
//! This test reads every `.rs` file under `crates/ham/tests/support` and names each line outside `support/reachable.rs` (the helpers' own
//! file) that holds a bare bind text: the address of port 0 in quotes, the tuple of the host and port 0 given to `bind`, or the socket
//! address of its octets and port 0, for the loopback host and for the wildcard host. The texts are those of
//! `crates/agentd/tests/i1322_no_bare_binds.rs`. This file holds none of them itself: [`bare_texts_of`] makes them at run time.
#![allow(clippy::unwrap_used)]

use std::path::Path;

/// The loopback host of the texts [`bare_texts_of`] makes.
const HOST: &str = "127.0.0.1";

/// The wildcard host: a bind to its port 0 is as bare as one to the loopback host's.
const WILDCARD: &str = "0.0.0.0";

/// The helpers' own file below `tests/support`, which binds port 0 to find a reachable one.
const HELPERS: &str = "reachable.rs";

/// The three texts of a bare bind to port 0 of `host`: the quoted address, the tuple form of `bind`, and the socket address of the octets
/// and port 0 given to `bind`.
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

/// One sentence for each line of `files` (path, text) outside the helpers' file that holds a bare bind text.
fn bare_binds(files: &[(String, String)]) -> Vec<String> {
    let texts: Vec<String> = [HOST, WILDCARD]
        .into_iter()
        .flat_map(bare_texts_of)
        .collect();
    let mut out = Vec::new();
    for (file, text) in files {
        if file == HELPERS {
            continue;
        }
        for (n, line) in text.lines().enumerate() {
            if texts.iter().any(|t| line.contains(t.as_str())) {
                out.push(format!(
                    "support/{file}:{}: a bare bind to port 0 outside support::reachable: {}",
                    n + 1,
                    line.trim()
                ));
            }
        }
    }
    out
}

#[test]
fn i1322_no_listener_of_the_ham_test_support_binds_port_0_by_itself() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/support");
    let files = rust_files(&dir);
    assert!(
        files.iter().any(|(f, _)| f == "mod.rs"),
        "the support folder holds mod.rs: {:?}",
        files.iter().map(|(f, _)| f).collect::<Vec<_>>()
    );
    let found = bare_binds(&files);
    assert!(
        found.is_empty(),
        "{} bare binds; a listener that a test connects to takes support::reachable::reachable_tokio_listener:\n{}",
        found.len(),
        found.join("\n")
    );
}

/// The checker itself: each of the three forms, for both hosts, is named with its file and line; the helpers' file and an address with
/// another port are not.
#[test]
fn i1322_the_support_checker_names_each_form_and_passes_over_the_helpers() {
    let mut files = Vec::new();
    for host in [HOST, WILDCARD] {
        for (i, text) in bare_texts_of(host).into_iter().enumerate() {
            files.push((
                format!("{host}-{i}.rs"),
                format!("fn f() {{\n    let l = x.{text};\n}}\n"),
            ));
        }
    }
    let [quoted, _, _] = bare_texts_of(HOST);
    files.push((
        HELPERS.to_string(),
        format!("fn h() {{\n    {quoted}\n}}\n"),
    ));
    files.push((
        "other.rs".to_string(),
        format!("fn o() {{\n    let a = \"{HOST}:3130\";\n}}\n"),
    ));
    let found = bare_binds(&files);
    assert_eq!(found.len(), 6, "{found:#?}");
    for (n, host) in [HOST, HOST, HOST, WILDCARD, WILDCARD, WILDCARD]
        .into_iter()
        .enumerate()
    {
        assert!(
            found[n].starts_with(&format!(
                "support/{host}-{}.rs:2: a bare bind to port 0",
                n % 3
            )),
            "{found:#?}"
        );
    }
}
