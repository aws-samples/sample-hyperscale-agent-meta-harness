//! Issue 1342: the secret scan flagged two shapes of a fake service's test text as `generic-api-key`, and each flagged run started a
//! repair session and lost its test-first history: an API operation name under a constant named with `API` (a lowercase service name
//! with a digit, a dot and a camelCase operation) and a 16-character pagination cursor under a next-token field of a JavaScript test.
//! The harness's rules file (`harness_protocol::secret_scan`) keeps gitleaks' default rules and allows those two shapes for the generic
//! rule only. These tests run the pinned gitleaks (`GITLEAKS_BIN`, else `gitleaks` on `PATH`) through the delivery's own scans: the
//! commit scan (`Gitleaks::scan`) and the scan of the texts that leave beside the code (`outgoing::scan`).
//!
//! Every sample is built at run time from parts or from random bytes: no sample appears whole in a source line, and no value of the
//! tests is a credential.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::outgoing::{self, Source};
use delivery::validator::{Gitleaks, SecretScanner};
use std::io::Read as _;
use std::path::{Path, PathBuf};

fn gitleaks_bin() -> PathBuf {
    std::env::var_os("GITLEAKS_BIN").map_or_else(|| PathBuf::from("gitleaks"), PathBuf::from)
}

const LETTERS: &str = "abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
const DIGITS: &str = "0123456789";

/// `n` different characters of `alphabet`, drawn from `/dev/urandom`, with at least `digits` of them digits. Different characters keep
/// the Shannon entropy of the value at log2(n), above the threshold of the generic rule, so a sample never passes for being plain.
fn random_distinct(alphabet: &str, n: usize, digits: usize) -> String {
    let chars: Vec<char> = alphabet.chars().collect();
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
        if out.iter().filter(|c| c.is_ascii_digit()).count() >= digits {
            return out.into_iter().collect();
        }
    }
}

/// A random mix of letters and digits: what a real generic key looks like.
fn random_mixed(n: usize) -> String {
    random_distinct(&format!("{LETTERS}{DIGITS}"), n, 3)
}

/// An API operation name of a fake service: a lowercase service name with a digit, a dot and a camelCase operation.
fn api_name() -> String {
    format!(
        "{}{}.{}{}{}",
        "ec", "2", "describe", "Reserved", "Instances"
    )
}

/// The test module of the first case: the flagged constant and its neighbours.
fn api_module(value: &str) -> String {
    let cost = format!("{}.{}{}", "costexplorer", "getCost", "AndUsage");
    format!(
        "import unittest\n\nEC2_API = \"{value}\"\nCE_API = \"{cost}\"\n\n\nclass GatewayTest(unittest.TestCase):\n    def test_names(self):\n        self.assertIn(\".\", EC2_API)\n"
    )
}

/// The fake service of the second case: two pages that a test reads, each with a 16-character cursor under `nextToken`.
fn cursor_module(first: &str, second: &str) -> String {
    let field = format!("{}{}", "next", "Token");
    format!(
        "const pages = [\n  {{\n    items: [1, 2],\n    {field}: '{first}',\n  }},\n  {{ items: [3], {field}: '{second}' }},\n];\nmodule.exports = {{ pages }};\n"
    )
}

/// The rule ids gitleaks' default rules alone (no rules file) find in `text`, as one file `name` in a folder of its own: the trigger
/// that shows a sample is the shape the issue reports.
fn found_by_the_defaults(root: &Path, name: &str, text: &str) -> Vec<String> {
    let dir = root.join("defaults-probe");
    let _ = std::fs::remove_dir_all(&dir);
    let file = dir.join(name);
    std::fs::create_dir_all(file.parent().unwrap()).unwrap();
    std::fs::write(&file, text).unwrap();
    let out = std::process::Command::new(gitleaks_bin())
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
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let v: serde_json::Value =
        serde_json::from_str(String::from_utf8_lossy(&out.stdout).trim()).unwrap();
    v.as_array()
        .unwrap()
        .iter()
        .map(|f| f["RuleID"].as_str().unwrap().to_string())
        .collect()
}

struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    work: PathBuf,
    base: String,
    scanner: Gitleaks,
}

/// A text from `make`, drawn again until gitleaks' default rules alone find exactly `want` in it as file `name` (at most 200 draws). A
/// random value now and then holds a stop word of the generic rule, and then the default rules do not flag it either; such a draw
/// shows nothing about the harness's rules, so it is drawn again. The tests then assert what the harness's rules make of a text the
/// default rules flag.
fn flagged_by_the_defaults(
    root: &Path,
    name: &str,
    want: &[&str],
    make: impl Fn() -> String,
) -> String {
    let mut want: Vec<String> = want.iter().map(|r| (*r).to_string()).collect();
    want.sort();
    for _ in 0..200 {
        let text = make();
        let mut found = found_by_the_defaults(root, name, &text);
        found.sort();
        if found == want {
            return text;
        }
    }
    panic!("no draw of 200 is flagged by the default rules with {want:?}");
}

fn world() -> World {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let (work, shas) = work_repo(&root, "work", &[&[("README.md", "A fake service.\n")]]);
    World {
        _tmp: tmp,
        scanner: Gitleaks {
            bin: gitleaks_bin(),
            home,
        },
        root,
        work,
        base: shas[0].clone(),
    }
}

impl World {
    /// Commits `files` and returns the rule ids and paths the delivery's commit scan finds over `base..head`.
    async fn commit_scan(&self, files: &[(&str, &str)]) -> Vec<(String, String)> {
        let files: Vec<(&str, Option<&str>)> = files.iter().map(|(p, b)| (*p, Some(*b))).collect();
        let head = commit(&self.work, &files, "Add the fake service tests");
        let range = format!("{}..{head}", self.base);
        self.scanner
            .scan(&self.work, &range)
            .await
            .unwrap()
            .into_iter()
            .map(|f| (f.rule_id, f.file))
            .collect()
    }

    /// The rule ids the delivery's scan of outgoing texts finds in `text`.
    async fn outgoing_scan(&self, text: &str) -> Vec<String> {
        let body = Source::Bytes(text.as_bytes().to_vec());
        let flags = outgoing::scan(&gitleaks_bin(), &self.root.join("outgoing"), &[&body])
            .await
            .unwrap();
        flags[0].iter().map(|f| f.rule_id.clone()).collect()
    }
}

const API_TEST: &str = "test/test_gateway.py";
const CURSOR_TEST: &str = "test/standards/fake-service.test.js";

#[tokio::test]
async fn i1342_an_api_operation_name_under_an_api_constant_is_no_finding_of_the_commit_scan() {
    let w = world();
    let text = api_module(&api_name());
    assert_eq!(
        found_by_the_defaults(&w.root, API_TEST, &text),
        vec!["generic-api-key".to_string()]
    );
    println!("TRIGGER PRESENT: the default rules flag the API operation name");
    let found = w.commit_scan(&[(API_TEST, &text)]).await;
    assert!(
        found.is_empty(),
        "an API operation name of a fake service is no finding of the commit scan: {found:?}"
    );
}

#[tokio::test]
async fn i1342_a_pagination_cursor_in_a_next_token_field_is_no_finding_of_the_commit_scan() {
    let w = world();
    let text = flagged_by_the_defaults(
        &w.root,
        CURSOR_TEST,
        &["generic-api-key", "generic-api-key"],
        || cursor_module(&random_mixed(16), &random_mixed(16)),
    );
    println!("TRIGGER PRESENT: the default rules flag both cursors");
    let found = w.commit_scan(&[(CURSOR_TEST, &text)]).await;
    assert!(
        found.is_empty(),
        "a pagination cursor of a fake service is no finding of the commit scan: {found:?}"
    );
}

#[tokio::test]
async fn i1342_an_api_operation_name_is_no_finding_of_the_outgoing_text_scan() {
    // Issue 1342, the maintainers' ruling 2: the cursor allowlist holds in test files only, and a text that leaves beside the code is
    // no test file, so this test quotes the API operation name alone; a cursor quoted there is a finding
    // (`d1342fix_a_random_value_in_next_token_of_an_outgoing_text_is_a_finding`).
    let w = world();
    let api = api_module(&api_name());
    let text = flagged_by_the_defaults(&w.root, "message.md", &["generic-api-key"], || {
        format!("I added the tests of the fake service.\n\n```python\n{api}```\n")
    });
    println!("TRIGGER PRESENT: the default rules flag the quoted test text");
    let found = w.outgoing_scan(&text).await;
    assert!(
        found.is_empty(),
        "a message that quotes the fake service's tests is no finding of the outgoing scan: {found:?}"
    );
}

#[tokio::test]
async fn i1342_a_random_generic_key_in_a_test_file_is_still_a_finding() {
    let w = world();
    let field = format!("{}_{}", "api", "key");
    let text =
        flagged_by_the_defaults(&w.root, "test/test_client.py", &["generic-api-key"], || {
            format!("{field} = \"{}\"\n", random_mixed(32))
        });
    let found = w.commit_scan(&[("test/test_client.py", &text)]).await;
    assert_eq!(
        found,
        vec![(
            "generic-api-key".to_string(),
            "test/test_client.py".to_string()
        )]
    );
    assert_eq!(
        w.outgoing_scan(&text).await,
        vec!["generic-api-key".to_string()]
    );
}

#[tokio::test]
async fn i1342_a_random_value_under_the_api_constant_is_still_a_finding() {
    let w = world();
    let text = flagged_by_the_defaults(&w.root, API_TEST, &["generic-api-key"], || {
        api_module(&random_mixed(32))
    });
    let found = w.commit_scan(&[(API_TEST, &text)]).await;
    assert_eq!(
        found,
        vec![("generic-api-key".to_string(), API_TEST.to_string())]
    );
    assert_eq!(
        w.outgoing_scan(&text).await,
        vec!["generic-api-key".to_string()]
    );
}

#[tokio::test]
async fn i1342_a_service_prefix_with_a_random_tail_is_still_a_finding() {
    // The `.` form only: the generic rule's value never holds a `:`, so `<service>:<tail>` is no finding of the default rules either.
    let w = world();
    let text = flagged_by_the_defaults(&w.root, API_TEST, &["generic-api-key"], || {
        api_module(&format!("{}{}.{}", "ec", "2", random_mixed(24)))
    });
    let found = w.commit_scan(&[(API_TEST, &text)]).await;
    assert_eq!(
        found,
        vec![("generic-api-key".to_string(), API_TEST.to_string())]
    );
    assert_eq!(
        w.outgoing_scan(&text).await,
        vec!["generic-api-key".to_string()]
    );
}

#[tokio::test]
async fn i1342_a_random_value_with_a_dotted_word_after_it_is_still_a_finding() {
    // Review finding: a random value of letters and digits followed by a dot and a word (a key with a suffix, such as a profile or a
    // file kind) is no API operation name. The value starts with a letter so that it could pass for a service name.
    let hex = "0123456789abcdef";
    for suffix in ["prod", "default", "getItems"] {
        let w = world();
        let text = flagged_by_the_defaults(&w.root, API_TEST, &["generic-api-key"], || {
            let value = format!("{}{}", "k", random_distinct(hex, 16, 6));
            let field = format!("{}_{}", "API", "KEY");
            format!(
                "{field} = \"{value}{}.{suffix}\"\n",
                random_distinct(hex, 15, 6)
            )
        });
        let found = w.commit_scan(&[(API_TEST, &text)]).await;
        assert_eq!(
            found,
            vec![("generic-api-key".to_string(), API_TEST.to_string())],
            "a random value before .{suffix} is still a finding"
        );
        assert_eq!(
            w.outgoing_scan(&text).await,
            vec!["generic-api-key".to_string()],
            "a random value before .{suffix} is still a finding of the outgoing scan"
        );
    }
}

#[tokio::test]
async fn i1342_a_field_whose_name_only_holds_the_pagination_words_is_still_judged() {
    // Review finding: the cursor allowlist is anchored at the field name, so a field named with another word before or after the
    // pagination words (a secret next to a cursor in its name) is still judged by the generic rule.
    let next = format!("{}{}", "next", "Token");
    for (case, field) in [
        ("before", format!("{}_{next}", "secret")),
        ("after", format!("{next}_{}", "password")),
    ] {
        let w = world();
        let text = flagged_by_the_defaults(&w.root, CURSOR_TEST, &["generic-api-key"], || {
            format!("const {field} = '{}';\n", random_mixed(16))
        });
        assert_eq!(
            w.commit_scan(&[(CURSOR_TEST, &text)]).await,
            vec![("generic-api-key".to_string(), CURSOR_TEST.to_string())],
            "a word {case} the pagination words: still a finding"
        );
        assert_eq!(
            w.outgoing_scan(&text).await,
            vec!["generic-api-key".to_string()],
            "a word {case} the pagination words: still a finding of the outgoing scan"
        );
    }
}

#[tokio::test]
async fn i1342_aws_and_github_shaped_values_in_a_next_token_field_are_still_findings() {
    let w = world();
    let aws = format!(
        "{}{}{}",
        "AK",
        "IA",
        random_distinct("ABCDEFGHIJKLMNOPQRSTUVWXYZ234567", 16, 0)
    );
    let github = format!("{}{}{}", "gh", "p_", random_mixed(36));
    let text = cursor_module(&aws, &github);
    let committed: Vec<String> = w
        .commit_scan(&[(CURSOR_TEST, &text)])
        .await
        .into_iter()
        .map(|(rule, _)| rule)
        .collect();
    for found in [committed, w.outgoing_scan(&text).await] {
        assert!(
            found.contains(&"aws-access-token".to_string()),
            "the key id rule still judges a next-token field: {found:?}"
        );
        assert!(
            found.contains(&"github-pat".to_string()),
            "the GitHub token rule still judges a next-token field: {found:?}"
        );
    }
}

/// The harness's rules file, read at run time: the defaults extended, no rule of its own, and every allowlist aimed at the generic rule
/// only, with no condition that passes a value by its path alone, so every other rule judges every value as before.
#[test]
fn i1342_the_rules_file_extends_the_defaults_and_allows_only_for_the_generic_rule() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../harness-protocol/src/secret_scan.toml");
    let text = std::fs::read_to_string(&path).unwrap_or_else(|e| {
        panic!(
            "the harness's rules file {} cannot be read: {e}",
            path.display()
        )
    });
    let rules: toml::Table = toml::from_str(&text).unwrap();
    assert_eq!(
        rules["extend"]["useDefault"].as_bool(),
        Some(true),
        "the rules file extends gitleaks' default rules"
    );
    assert!(rules["extend"].get("path").is_none(), "no other base");
    assert!(
        rules["extend"].get("disabledRules").is_none(),
        "no default rule is switched off"
    );
    assert!(
        !rules.contains_key("rules"),
        "the rules file defines no rule"
    );
    assert!(
        !rules.contains_key("allowlist"),
        "the rules file has no global allowlist"
    );
    let lists = rules["allowlists"].as_array().unwrap();
    assert!(!lists.is_empty());
    for list in lists {
        assert_eq!(
            list.get("targetRules").and_then(|t| t.as_array()).cloned(),
            Some(vec![toml::Value::String("generic-api-key".into())]),
            "every allowlist targets the generic rule only: {list}"
        );
        for member in ["stopwords", "commits"] {
            assert!(
                list.get(member).is_none(),
                "no allowlist has {member}: {list}"
            );
        }
        // Issue 1342 (the maintainers' ruling 2 overrides the earlier "no path condition"): a path may only narrow an allowlist. An
        // allowlist with `paths` needs `condition = "AND"` and a regex, so a path alone never passes a value.
        if list.get("paths").is_some() {
            assert_eq!(
                list.get("condition").and_then(|c| c.as_str()),
                Some("AND"),
                "no allowlist passes a value by its path alone: {list}"
            );
            assert!(
                list.get("regexes")
                    .and_then(|r| r.as_array())
                    .is_some_and(|r| !r.is_empty()),
                "an allowlist with paths also has a regex: {list}"
            );
        }
    }
}

// Issue 1342 (the maintainers' rulings): the two allowlists let no real-looking credential through that the default rules caught.
// The API-name allowlist reads the whole line, so a value of the API-operation shape is allowed only under a name that is no
// credential name: a human-chosen passphrase of that shape under a password, secret, token, key, credential or auth name is still a
// finding (the first fix of issue 1342 widened the credential words; see the `d1342fixfix_` tests below). The cursor allowlist holds
// only in a test file (a folder `tests/`, `test/`, `__tests__/` or `spec/`, or a file named
// `*_test.*`, `test_*.*`, `*.test.*` or `*.spec.*`), so a random value in a pagination field of product code, or of a text that leaves
// beside the code, is still a finding; in a test file a vendor-shaped key in that field is still found by its own rule.

const LOWER: &str = "abcdefghijklmnopqrstuvwxyz";

/// A passphrase a person might choose, of the API-operation shape: a lowercase word, two digits, a dot and two CamelCase words.
fn passphrase() -> String {
    let word = random_distinct(LOWER, 7, 0);
    let digits = random_distinct("0123456789", 2, 2);
    let camel = |n: usize| {
        let w = random_distinct(LOWER, n, 0);
        let mut c = w.chars();
        let first = c.next().unwrap().to_ascii_uppercase();
        format!("{first}{}", c.as_str())
    };
    format!("{word}{digits}.{}{}", camel(5), camel(6))
}

/// The credential names of the ruling, each a name the default generic rule reads. `pwd` alone is no keyword of that rule, so it is
/// drawn inside an API-named constant.
fn credential_names() -> Vec<String> {
    vec![
        format!("{}{}", "pass", "word"),
        format!("{}{}", "pass", "wd"),
        format!("{}_{}", "API", "PWD"),
        format!("{}{}", "sec", "ret"),
        format!("{}{}", "to", "ken"),
        format!("{}{}", "k", "ey"),
        format!("{}{}", "creden", "tial"),
        format!("{}{}", "au", "th"),
        format!("{}_{}", "SECRET", "API"),
        format!("{}{}", "my", "ApiToken"),
    ]
}

#[tokio::test]
async fn d1342fix_a_passphrase_of_the_api_shape_under_a_credential_name_is_still_a_finding() {
    for name in credential_names() {
        let w = world();
        let path = "src/settings.py";
        let text = flagged_by_the_defaults(&w.root, path, &["generic-api-key"], || {
            format!("{name} = \"{}\"\n", passphrase())
        });
        println!("TRIGGER PRESENT: the default rules flag the passphrase under {name}");
        assert_eq!(
            w.commit_scan(&[(path, &text)]).await,
            vec![("generic-api-key".to_string(), path.to_string())],
            "a passphrase of the API-operation shape under {name} is still a finding of the commit scan"
        );
        assert_eq!(
            w.outgoing_scan(&text).await,
            vec!["generic-api-key".to_string()],
            "a passphrase of the API-operation shape under {name} is still a finding of the outgoing scan"
        );
    }
}

#[tokio::test]
async fn d1342fix_an_api_operation_name_under_an_api_name_stays_allowed() {
    // The guard of the narrowed allowlist: the shape of issue 1342 under names that hold no credential word is still no finding.
    let op = api_name();
    for line in [
        format!("{} = \"{op}\"\n", "EC2_API"),
        format!("{} = \"{op}\"\n", "self.ec2_api"),
        format!("    {}: '{op}',\n", "ec2Api"),
        format!("{{\"{}\": \"{op}\"}}\n", "S3_API"),
    ] {
        let w = world();
        let path = "test/test_gateway.py";
        let text = flagged_by_the_defaults(&w.root, path, &["generic-api-key"], || line.clone());
        assert!(
            w.commit_scan(&[(path, &text)]).await.is_empty(),
            "an API operation name under an API name is no finding: {line}"
        );
        assert!(
            w.outgoing_scan(&text).await.is_empty(),
            "an API operation name under an API name is no finding of the outgoing scan: {line}"
        );
    }
}

#[tokio::test]
async fn d1342fix_a_random_value_in_next_token_of_product_code_is_a_finding() {
    // Paths that are no test file, among them names that only hold the letters of `test` (`latest`, `contest`, `attest_`).
    for path in [
        "src/client.js",
        "lib/pages.js",
        "src/latest.js",
        "src/contest/pages.js",
        "src/attest_pages.js",
    ] {
        let w = world();
        let text = flagged_by_the_defaults(
            &w.root,
            path,
            &["generic-api-key", "generic-api-key"],
            || cursor_module(&random_mixed(16), &random_mixed(16)),
        );
        println!("TRIGGER PRESENT: the default rules flag both cursors in {path}");
        assert_eq!(
            w.commit_scan(&[(path, &text)]).await,
            vec![
                ("generic-api-key".to_string(), path.to_string()),
                ("generic-api-key".to_string(), path.to_string())
            ],
            "a random value in a pagination field of {path} is still a finding"
        );
    }
}

#[tokio::test]
async fn d1342fix_a_random_value_in_next_token_of_an_outgoing_text_is_a_finding() {
    // A text that leaves beside the code (a pull request description, EVIDENCE.md) is no test file.
    let w = world();
    let text = flagged_by_the_defaults(
        &w.root,
        "message.md",
        &["generic-api-key", "generic-api-key"],
        || {
            format!(
                "The fake service pages like this:\n\n```js\n{}```\n",
                cursor_module(&random_mixed(16), &random_mixed(16))
            )
        },
    );
    println!("TRIGGER PRESENT: the default rules flag both cursors of the message");
    assert_eq!(
        w.outgoing_scan(&text).await,
        vec!["generic-api-key".to_string(), "generic-api-key".to_string()],
        "a random value in a pagination field of an outgoing text is still a finding"
    );
}

#[tokio::test]
async fn d1342fix_a_random_value_in_next_token_of_a_test_file_is_no_finding() {
    for path in [
        "test/pages.js",
        "tests/pages.js",
        "pkg/tests/pages.py",
        "web/src/__tests__/pages.js",
        "spec/pages.rb",
        "client/pages_test.go",
        "client/test_pages.py",
        "web/pages.test.js",
        "web/pages.spec.ts",
    ] {
        let w = world();
        let text = flagged_by_the_defaults(
            &w.root,
            path,
            &["generic-api-key", "generic-api-key"],
            || cursor_module(&random_mixed(16), &random_mixed(16)),
        );
        let found = w.commit_scan(&[(path, &text)]).await;
        assert!(
            found.is_empty(),
            "a pagination cursor of a fake service in the test file {path} is no finding: {found:?}"
        );
    }
}

#[tokio::test]
async fn d1342fix_aws_and_github_shaped_values_in_next_token_of_a_test_file_are_still_findings() {
    for path in [
        "tests/pages.js",
        "client/pages_test.go",
        "web/pages.spec.ts",
    ] {
        let w = world();
        let aws = format!(
            "{}{}{}",
            "AK",
            "IA",
            random_distinct("ABCDEFGHIJKLMNOPQRSTUVWXYZ234567", 16, 0)
        );
        let github = format!("{}{}{}", "gh", "p_", random_mixed(36));
        let text = cursor_module(&aws, &github);
        let rules: Vec<String> = w
            .commit_scan(&[(path, &text)])
            .await
            .into_iter()
            .map(|(rule, _)| rule)
            .collect();
        assert!(
            rules.contains(&"aws-access-token".to_string()),
            "the key id rule still judges a next-token field of {path}: {rules:?}"
        );
        assert!(
            rules.contains(&"github-pat".to_string()),
            "the GitHub token rule still judges a next-token field of {path}: {rules:?}"
        );
    }
}

// The second fix of issue 1342: three ways the tightened allowlists still let a value through that the default rules flag.

#[tokio::test]
async fn d1342fix_a_credential_word_before_a_scope_operator_still_counts() {
    // The generic rule's match can begin after `::`, `->` or `$`, so a credential word before them is outside the match; the name check
    // reads the whole line.
    let scopes = [
        format!("{}::{}", "Credentials", "EC2_API"),
        format!("{}::{}", "Secret", "API"),
        format!("${}->{}", "creds", "ec2Api"),
        format!("{}${}", "secret", "api"),
        format!("{}::{}", "TOKENS", "EC2_API"),
    ];
    for name in scopes {
        let w = world();
        let path = "src/settings.php";
        let text = flagged_by_the_defaults(&w.root, path, &["generic-api-key"], || {
            format!("{name} = \"{}\";\n", passphrase())
        });
        println!("TRIGGER PRESENT: the default rules flag the passphrase under {name}");
        assert_eq!(
            w.commit_scan(&[(path, &text)]).await,
            vec![("generic-api-key".to_string(), path.to_string())],
            "a passphrase under {name} is still a finding of the commit scan"
        );
    }
}

#[tokio::test]
async fn d1342fix_a_second_assignment_on_the_line_of_an_api_name_is_still_judged() {
    // An API name on a line may not carry another value past the check: the line must be one assignment.
    let w = world();
    let path = "src/settings.py";
    let pw = format!("{}{}", "pass", "word");
    let text = flagged_by_the_defaults(
        &w.root,
        path,
        &["generic-api-key", "generic-api-key"],
        || {
            format!(
                "EC2_API = \"{}\"; {pw} = \"{}\"\n",
                api_name(),
                passphrase()
            )
        },
    );
    let found = w.commit_scan(&[(path, &text)]).await;
    assert!(
        !found.is_empty(),
        "a line that holds an API name and a passphrase is still a finding: {found:?}"
    );
}

#[tokio::test]
async fn d1342fix_an_outgoing_cursor_is_a_finding_when_the_scratch_folder_is_under_a_test_folder() {
    // The scan of outgoing texts passes an absolute scratch path; a work root under a folder named `test` must not make it a test file.
    let w = world();
    let root = w.root.join("test").join("outgoing");
    let text = flagged_by_the_defaults(
        &w.root,
        "message.md",
        &["generic-api-key", "generic-api-key"],
        || cursor_module(&random_mixed(16), &random_mixed(16)),
    );
    let body = Source::Bytes(text.as_bytes().to_vec());
    let flags = outgoing::scan(&gitleaks_bin(), &root, &[&body])
        .await
        .unwrap();
    assert_eq!(
        flags[0].len(),
        2,
        "a cursor of an outgoing text is a finding whatever folder the scratch folder is under"
    );
}

// The first fix of issue 1342 (the maintainers' rulings): a name that holds `api` together with any other credential word is a credential name, so a
// value of the API-operation shape under it is a finding, as on the base of issue 1342; a file with CRLF line ends reads like one with
// LF ends; a typed declaration and a line with a trailing comment stay findings (the safe direction, named in the user guide).

/// Names that hold `api` and a credential word of the ruling: pass (password, passwd, passphrase), pin, bearer, session, cookie, jwt,
/// cert, private, sig, otp, salt, hash, access, auth, key, token, secret, credential, creds. Each is built from parts.
fn api_credential_names() -> Vec<String> {
    let api = |word: &str| format!("{}_{}", "API", word);
    let mut names = vec![
        api("PASS"),
        format!("{}{}", "api", "Passphrase"),
        api("PIN"),
        api("BEARER"),
        api("SESSION"),
        format!("{}{}", "api", "Cookie"),
    ];
    for word in [
        "JWT",
        "CERT",
        "PRIVATE",
        "SIG",
        "OTP",
        "SALT",
        "HASH",
        "ACCESS",
        "AUTH",
        "KEY",
        "TOKEN",
        "SECRET",
        "CREDENTIAL",
        "CREDS",
    ] {
        names.push(api(word));
    }
    names.push(format!("{}{}", "Pass", "_API"));
    names.push(format!("{}{}", "api", "SessionId"));
    // Names whose last letter is `a`, `c` or `k` after a credential word's start (issue 1342, its third fix): only `i`, `r` or `t`
    // may end the name of the allowlist.
    for word in ["SK", "PK", "PSK", "SEC", "MFA", "REFRESH"] {
        names.push(api(word));
    }
    names.push(format!("{}{}", "Api", "_Sk"));
    names
}

#[tokio::test]
async fn d1342fixfix_a_passphrase_of_the_api_shape_under_an_api_credential_name_is_a_finding() {
    for name in api_credential_names() {
        let w = world();
        let path = "src/settings.py";
        let text = flagged_by_the_defaults(&w.root, path, &["generic-api-key"], || {
            format!("{name} = \"{}\"\n", passphrase())
        });
        println!("TRIGGER PRESENT: the default rules flag the passphrase under {name}");
        assert_eq!(
            w.commit_scan(&[(path, &text)]).await,
            vec![("generic-api-key".to_string(), path.to_string())],
            "a passphrase of the API-operation shape under {name} is a finding of the commit scan"
        );
        assert_eq!(
            w.outgoing_scan(&text).await,
            vec!["generic-api-key".to_string()],
            "a passphrase of the API-operation shape under {name} is a finding of the outgoing scan"
        );
    }
}

#[tokio::test]
async fn d1342fixfix_api_names_without_a_credential_word_stay_no_finding() {
    // The guard of the narrowed name class: the API names of issue 1342's tests, and service names with the letters of a credential
    // word's start (`s`, `t`, `a`, `c`, `r`, `i`) that start no such word.
    let op = api_name();
    let names = [
        "EC2_API",
        "CE_API",
        "self.ec2_api",
        "ec2Api",
        "S3_API",
        "route53_api",
        "DYNAMODB2_API",
        "STS_API",
        "SQS_API",
        "ECS_API",
        "LAMBDA_API",
        "RDS_API",
    ];
    for name in names {
        let w = world();
        let path = API_TEST;
        let line = format!("{name} = \"{op}\"\n");
        let text = flagged_by_the_defaults(&w.root, path, &["generic-api-key"], || line.clone());
        assert!(
            w.commit_scan(&[(path, &text)]).await.is_empty(),
            "an API operation name under {name} is no finding of the commit scan"
        );
        assert!(
            w.outgoing_scan(&text).await.is_empty(),
            "an API operation name under {name} is no finding of the outgoing scan"
        );
    }
    // The ruling's own sample: the default rules do not flag it (its Shannon entropy, about 3.46, is below the generic rule's 3.5), and
    // the rules file keeps it so.
    let w = world();
    let short = format!(
        "{} = \"{}{}.{}\"\n",
        "EC2_API", "ec", "2", "describeInstances"
    );
    assert!(
        found_by_the_defaults(&w.root, API_TEST, &short).is_empty(),
        "the default rules do not flag the short API operation name"
    );
    assert!(
        w.commit_scan(&[(API_TEST, &short)]).await.is_empty(),
        "the short API operation name stays no finding"
    );
}

#[tokio::test]
async fn d1342fixfix_a_test_file_with_crlf_line_ends_is_no_finding() {
    let w = world();
    let text = api_module(&api_name()).replace('\n', "\r\n");
    assert_eq!(
        found_by_the_defaults(&w.root, API_TEST, &text),
        vec!["generic-api-key".to_string()]
    );
    println!("TRIGGER PRESENT: the default rules flag the API operation name of a CRLF file");
    let found = w.commit_scan(&[(API_TEST, &text)]).await;
    assert!(
        found.is_empty(),
        "an API operation name of a file with CRLF line ends is no finding of the commit scan: {found:?}"
    );
    assert!(
        w.outgoing_scan(&text).await.is_empty(),
        "an API operation name of a text with CRLF line ends is no finding of the outgoing scan"
    );
}

#[tokio::test]
async fn d1342fixfix_a_typed_declaration_or_a_trailing_comment_stays_a_finding() {
    // The ruling keeps these in the safe direction: the line regex reads declaration words, one name, an operator and the value only.
    let op = api_name();
    let lines = [
        format!("private static final String {} = \"{op}\";\n", "EC2_API"),
        format!("{} = \"{op}\"  # the operation\n", "EC2_API"),
        format!("{} = \"{op}\"; // the operation\n", "EC2_API"),
    ];
    for line in lines {
        let w = world();
        let path = "test/GatewayTest.java";
        let text = flagged_by_the_defaults(&w.root, path, &["generic-api-key"], || line.clone());
        assert_eq!(
            w.commit_scan(&[(path, &text)]).await,
            vec![("generic-api-key".to_string(), path.to_string())],
            "a line outside the one-assignment shape is still judged: {line}"
        );
    }
}

#[tokio::test]
async fn d1342fixfix_a_type_after_the_name_is_no_finding_of_the_defaults_either() {
    // Measured with the pinned gitleaks: the generic rule does not read `name: Type = value`, so a Kotlin or TypeScript typed
    // declaration is no finding of the default rules, and the rules file changes nothing there.
    let op = api_name();
    for line in [
        format!("val {}: String = \"{op}\"\n", "EC2_API"),
        format!("const {}: string = \"{op}\";\n", "EC2_API"),
    ] {
        let w = world();
        let path = "test/gateway.test.ts";
        assert!(
            found_by_the_defaults(&w.root, path, &line).is_empty(),
            "the default rules do not read a type after the name: {line}"
        );
        assert!(
            w.commit_scan(&[(path, &line)]).await.is_empty(),
            "a type after the name is no finding with the rules file either: {line}"
        );
    }
}

/// Issue 1342, what keeping `refresh` out costs: the name class bans `r` before `e` anywhere in the name, so a service name such as
/// `REDSHIFT_API` (also `REKOGNITION_API`, `RESOURCE_API`, `REQUEST_API`) is not allowed and an API operation name under it is judged by
/// the generic rule: a finding, as the rules file's comment and the user guide say. A guard of that limit; the name is built from parts.
#[tokio::test]
async fn i1342_an_api_operation_name_under_a_name_with_r_before_e_is_still_a_finding() {
    let name = format!("{}{}_{}", "RED", "SHIFT", "API");
    // The API operation value of issue 1342's tests, which the default rules flag and the allowlist lets through under `EC2_API`.
    let op = api_name();
    let w = world();
    let path = API_TEST;
    let line = format!("{name} = \"{op}\"\n");
    let text = flagged_by_the_defaults(&w.root, path, &["generic-api-key"], || line.clone());
    println!("TRIGGER PRESENT: the default rules flag the API operation name under {name}");
    assert_eq!(
        w.commit_scan(&[(path, &text)]).await,
        vec![("generic-api-key".to_string(), path.to_string())],
        "an API operation name under {name} is a finding of the commit scan"
    );
    assert_eq!(
        w.outgoing_scan(&text).await,
        vec!["generic-api-key".to_string()],
        "an API operation name under {name} is a finding of the outgoing scan"
    );
}
