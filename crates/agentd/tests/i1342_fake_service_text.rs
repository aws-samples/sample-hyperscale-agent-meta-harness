//! Issue 1342: the end commit's scan of the files the engine never added to git runs the delivery's rules file, so two shapes of a fake
//! service's test text are committed, not left out: an API operation name under a constant named with `API` and a pagination cursor
//! under a next-token field of a JavaScript test. A random value under the same constant is still left out.
//!
//! The scanner is the pinned gitleaks of the build host (`GITLEAKS_BIN`, else `gitleaks` on `PATH`). Every sample is built at run time
//! from parts or from random bytes: no sample appears whole in a source line, and no value of the tests is a credential.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::leave_out::{Scan, Scanned};
use agentd::workspace::{TurnAuthor, Worktree, commit_turn_as_scanned, prepare_local};
use common::{git, python_calc, scratch};
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::time::Duration;

const AUTHOR: TurnAuthor<'static> = TurnAuthor {
    role: "direct",
    agent: "direct",
    task: None,
};

const API_TEST: &str = "test/test_gateway.py";
const CURSOR_TEST: &str = "test/standards/fake-service.test.js";

fn gitleaks() -> PathBuf {
    if let Some(p) = std::env::var_os("GITLEAKS_BIN") {
        return PathBuf::from(p);
    }
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .map(|d| d.join("gitleaks"))
        .find(|p| p.is_file())
        .expect("gitleaks on PATH or GITLEAKS_BIN: the pinned scanner of tools.lock")
}

/// `n` different letters and digits from `/dev/urandom`, three or more of them digits: a value of high entropy.
fn random_mixed(n: usize) -> String {
    let chars: Vec<char> = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789"
        .chars()
        .collect();
    let mut urandom = std::fs::File::open("/dev/urandom").unwrap();
    loop {
        let mut out: Vec<char> = Vec::new();
        while out.len() < n {
            let mut b = [0u8; 1];
            urandom.read_exact(&mut b).unwrap();
            let c = chars[usize::from(b[0]) % chars.len()];
            if !out.contains(&c) {
                out.push(c);
            }
        }
        if out.iter().filter(|c| c.is_ascii_digit()).count() >= 3 {
            return out.into_iter().collect();
        }
    }
}

fn api_module(value: &str) -> String {
    let cost = format!("{}.{}{}", "costexplorer", "getCost", "AndUsage");
    format!(
        "import unittest\n\nEC2_API = \"{value}\"\nCE_API = \"{cost}\"\n\n\nclass GatewayTest(unittest.TestCase):\n    def test_names(self):\n        self.assertIn(\".\", EC2_API)\n"
    )
}

fn api_name() -> String {
    format!(
        "{}{}.{}{}{}",
        "ec", "2", "describe", "Reserved", "Instances"
    )
}

fn cursor_module(first: &str, second: &str) -> String {
    let field = format!("{}{}", "next", "Token");
    format!(
        "const pages = [\n  {{\n    items: [1, 2],\n    {field}: '{first}',\n  }},\n  {{ items: [3], {field}: '{second}' }},\n];\nmodule.exports = {{ pages }};\n"
    )
}

/// A text from `make`, drawn again until gitleaks' default rules alone (no rules file) flag it once as `generic-api-key` (at most 200
/// draws): a random value now and then holds a stop word of the generic rule, and then the default rules do not flag it either.
fn flagged_by_the_defaults(make: impl Fn() -> String) -> String {
    flagged_by_the_defaults_times(1, make)
}

/// [`flagged_by_the_defaults`] for a text the default rules flag `count` times, each as `generic-api-key`.
fn flagged_by_the_defaults_times(count: usize, make: impl Fn() -> String) -> String {
    for _ in 0..200 {
        let text = make();
        let dir = scratch("i1342-defaults");
        std::fs::write(dir.join("sample.py"), &text).unwrap();
        let out = std::process::Command::new(gitleaks())
            .current_dir(&dir)
            .env_clear()
            .env("PATH", std::env::var_os("PATH").unwrap_or_default())
            .env("HOME", &dir)
            .args([
                "dir",
                "--no-banner",
                "--no-color",
                "--log-level=error",
                "--redact",
                "--exit-code=0",
                "--report-format=json",
                "--report-path=-",
            ])
            .arg(&dir)
            .output()
            .unwrap();
        let _ = std::fs::remove_dir_all(&dir);
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        let v: serde_json::Value =
            serde_json::from_str(String::from_utf8_lossy(&out.stdout).trim()).unwrap();
        let rules: Vec<&str> = v
            .as_array()
            .unwrap()
            .iter()
            .map(|f| f["RuleID"].as_str().unwrap())
            .collect();
        if rules.len() == count && rules.iter().all(|r| *r == "generic-api-key") {
            return text;
        }
    }
    panic!("no draw of 200 is flagged {count} times by the default rules");
}

fn write(repo: &Path, path: &str, text: &str) {
    let p = repo.join(path);
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    std::fs::write(p, text).unwrap();
}

async fn checkout(label: &str) -> (Worktree, PathBuf) {
    let d = scratch(label);
    let src = python_calc(&d);
    let wt = prepare_local(&d.join("ws"), "run-i1342", "a1", &src)
        .await
        .unwrap();
    (wt, d.join("agent-data"))
}

fn scan(data: &Path) -> Scan {
    Scan {
        gitleaks: gitleaks(),
        scratch: data.to_path_buf(),
        limit: Duration::from_secs(300),
    }
}

fn in_head(repo: &Path, path: &str) -> bool {
    !git(repo, &["ls-tree", "-r", "--name-only", "HEAD", "--", path]).is_empty()
}

#[tokio::test]
async fn i1342_the_end_commit_commits_both_shapes_of_a_fake_service() {
    let (wt, data) = checkout("i1342-shapes").await;
    write(&wt.repo, API_TEST, &api_module(&api_name()));
    // Issue 1342: the cursors are drawn until the default rules alone flag them, so this test is red on a broken cursor allowlist
    // whatever the draw, not only through the API name.
    let cursors =
        flagged_by_the_defaults_times(2, || cursor_module(&random_mixed(16), &random_mixed(16)));
    write(&wt.repo, CURSOR_TEST, &cursors);
    let (_, found) = commit_turn_as_scanned(&wt, 1, &AUTHOR, Some(&scan(&data)))
        .await
        .unwrap();
    assert_eq!(
        found,
        Scanned::Clean { files: 2 },
        "an API operation name and a pagination cursor are no finding of the end commit"
    );
    assert!(in_head(&wt.repo, API_TEST));
    assert!(in_head(&wt.repo, CURSOR_TEST));
}

#[tokio::test]
async fn i1342_the_end_commit_still_leaves_out_a_random_value_under_the_api_constant() {
    let (wt, data) = checkout("i1342-random").await;
    let text = flagged_by_the_defaults(|| api_module(&random_mixed(32)));
    write(&wt.repo, API_TEST, &text);
    write(&wt.repo, "notes.md", "Notes of the session.\n");
    let (_, found) = commit_turn_as_scanned(&wt, 1, &AUTHOR, Some(&scan(&data)))
        .await
        .unwrap();
    assert_eq!(
        found,
        Scanned::LeftOut {
            files: vec![API_TEST.to_string()],
            rules: vec!["generic-api-key".to_string()],
        }
    );
    assert!(!in_head(&wt.repo, API_TEST));
    assert!(in_head(&wt.repo, "notes.md"));
}

/// A passphrase a person might choose, of the API-operation shape: a lowercase word, two digits, a dot and two CamelCase words.
fn passphrase() -> String {
    let lower: Vec<char> = "abcdefghijklmnopqrstuvwxyz".chars().collect();
    let mut urandom = std::fs::File::open("/dev/urandom").unwrap();
    let mut pick = |n: usize, set: &[char]| -> String {
        (0..n)
            .map(|_| {
                let mut b = [0u8; 1];
                urandom.read_exact(&mut b).unwrap();
                set[usize::from(b[0]) % set.len()]
            })
            .collect()
    };
    let digits: Vec<char> = "123456789".chars().collect();
    let word = pick(7, &lower);
    let number = pick(2, &digits);
    let mut camel = |n: usize| {
        let w = pick(n, &lower);
        let mut c = w.chars();
        let first = c.next().unwrap().to_ascii_uppercase();
        format!("{first}{}", c.as_str())
    };
    let (a, b) = (camel(5), camel(6));
    format!("{word}{number}.{a}{b}")
}

#[tokio::test]
async fn d1342fix_the_end_commit_still_leaves_out_a_cursor_of_product_code() {
    // Issue 1342, the maintainers' ruling 2: the cursor allowlist holds in test files only.
    let (wt, data) = checkout("d1342fix-cursor").await;
    let path = "src/pages.js";
    let text =
        flagged_by_the_defaults_times(2, || cursor_module(&random_mixed(16), &random_mixed(16)));
    write(&wt.repo, path, &text);
    write(&wt.repo, "notes.md", "Notes of the session.\n");
    let (_, found) = commit_turn_as_scanned(&wt, 1, &AUTHOR, Some(&scan(&data)))
        .await
        .unwrap();
    assert_eq!(
        found,
        Scanned::LeftOut {
            files: vec![path.to_string()],
            rules: vec!["generic-api-key".to_string()],
        },
        "a random value in a pagination field of product code is still left out"
    );
    assert!(!in_head(&wt.repo, path));
    assert!(in_head(&wt.repo, "notes.md"));
}

#[tokio::test]
async fn d1342fix_the_end_commit_still_leaves_out_a_passphrase_under_a_credential_name() {
    // Issue 1342, the maintainers' ruling 1: the API-name allowlist holds under no credential name.
    let (wt, data) = checkout("d1342fix-passphrase").await;
    let path = "src/settings.py";
    let name = format!("{}{}", "pass", "word");
    let text = flagged_by_the_defaults(|| format!("{name} = \"{}\"\n", passphrase()));
    write(&wt.repo, path, &text);
    let (_, found) = commit_turn_as_scanned(&wt, 1, &AUTHOR, Some(&scan(&data)))
        .await
        .unwrap();
    assert_eq!(
        found,
        Scanned::LeftOut {
            files: vec![path.to_string()],
            rules: vec!["generic-api-key".to_string()],
        },
        "a passphrase of the API-operation shape under a credential name is still left out"
    );
    assert!(!in_head(&wt.repo, path));
}

#[tokio::test]
async fn d1342fixfix_the_end_commit_leaves_out_a_passphrase_under_an_api_credential_name() {
    // The first fix of issue 1342, ruling 1: `api` with another credential word is a credential name.
    for (label, name) in [
        ("pass", format!("{}_{}", "API", "PASS")),
        ("session", format!("{}{}", "api", "Session")),
    ] {
        let (wt, data) = checkout(&format!("d1342fixfix-{label}")).await;
        let path = "src/settings.py";
        let text = flagged_by_the_defaults(|| format!("{name} = \"{}\"\n", passphrase()));
        write(&wt.repo, path, &text);
        let (_, found) = commit_turn_as_scanned(&wt, 1, &AUTHOR, Some(&scan(&data)))
            .await
            .unwrap();
        assert_eq!(
            found,
            Scanned::LeftOut {
                files: vec![path.to_string()],
                rules: vec!["generic-api-key".to_string()],
            },
            "a passphrase of the API-operation shape under {name} is left out"
        );
        assert!(!in_head(&wt.repo, path));
    }
}

#[tokio::test]
async fn d1342fixfix_the_end_commit_commits_api_names_of_a_crlf_file() {
    // The first fix of issue 1342, ruling 2: a CRLF line end reads like an LF one.
    let (wt, data) = checkout("d1342fixfix-crlf").await;
    let text = flagged_by_the_defaults(|| api_module(&api_name()).replace('\n', "\r\n"));
    write(&wt.repo, API_TEST, &text);
    let (_, found) = commit_turn_as_scanned(&wt, 1, &AUTHOR, Some(&scan(&data)))
        .await
        .unwrap();
    assert_eq!(
        found,
        Scanned::Clean { files: 1 },
        "an API operation name of a CRLF file is no finding of the end commit"
    );
    assert!(in_head(&wt.repo, API_TEST));
}
