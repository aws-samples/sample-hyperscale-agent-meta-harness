//! Issue 470 (design record 0280): the `secret` rule of the bundle validator keeps typed findings (rule id, path, start line and the
//! full commit id, never the matched text), and a scan that did not finish, or a report it cannot read, is never a clean scan.
//!
//! The AWS-format key is assembled at test run time: no key-shaped literal is committed.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::git::Git;
use delivery::validator::{Gitleaks, Limits, ValidateRequest, Validator};
use harness_protocol::store::s3::verified_bundle_key;
use std::path::{Path, PathBuf};

fn gitleaks_bin() -> PathBuf {
    std::env::var_os("GITLEAKS_BIN").map_or_else(|| PathBuf::from("gitleaks"), PathBuf::from)
}

/// An AWS access key id pattern built at run time.
fn planted_key() -> String {
    format!("{}{}", "AKIA", "Q3VZ7WJ2XK5M4NPL")
}

struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    work: PathBuf,
    base: String,
    home: PathBuf,
    scratch: PathBuf,
}

fn world() -> World {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let home = root.join("home");
    let scratch = root.join("scratch");
    std::fs::create_dir_all(&home).unwrap();
    std::fs::create_dir_all(&scratch).unwrap();
    let (work, shas) = work_repo(
        &root,
        "work",
        &[&[("src/calc.py", "def add(a, b):\n    return a + b\n")]],
    );
    World {
        _tmp: tmp,
        root,
        work,
        base: shas[0].clone(),
        home,
        scratch,
    }
}

impl World {
    fn validator(&self, bin: PathBuf) -> Validator<MemBlobs, Gitleaks> {
        Validator {
            blobs: MemBlobs::default(),
            scanner: Gitleaks {
                bin,
                home: self.home.clone(),
            },
            git: Git::new("git", &self.home),
            bucket: BUCKET.into(),
            work_root: self.scratch.clone(),
            secret_repair_history: Default::default(),
        }
    }
    /// Commits the change and stores the verified bundle in the validator's bucket; returns the head.
    fn turn(&self, v: &Validator<MemBlobs, Gitleaks>, files: &[(&str, Option<&str>)]) -> String {
        commit(&self.work, files, "agent turn");
        let f = self.root.join("verified.bundle");
        let head = verified_bundle(&self.work, RUN, &f);
        v.blobs
            .insert(&verified_bundle_key(RUN), std::fs::read(&f).unwrap());
        head
    }
    fn req(&self, head: &str) -> ValidateRequest {
        ValidateRequest {
            run_id: RUN.into(),
            base_sha: Some(self.base.clone()),
            head_sha: head.into(),
            allowed_globs: vec!["src/**".into(), "docs/**".into()],
            limits: Limits::default(),
            source_bundle_uri: None,
            source_bundle_version_id: None,
            source_bundle_sha256: None,
            engine_config: Default::default(),
            third_party: Default::default(),
            target: Default::default(),
            source_run_ids: Vec::new(),
            flatten: false,
            workflow_files: false,
        }
    }
}

/// A stand-in scanner: a script that prints `report` as its report and exits with `code`. It reads no argument.
fn fake_scanner(dir: &Path, name: &str, report: &str, code: i32) -> PathBuf {
    use std::os::unix::fs::PermissionsExt as _;
    let p = dir.join(name);
    let body = format!("#!/bin/sh\nprintf '%s' '{report}'\nexit {code}\n");
    std::fs::write(&p, body).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

#[tokio::test]
async fn b458_secret_findings_are_typed_with_full_commit_ids_and_no_value() {
    let w = world();
    let v = w.validator(gitleaks_bin());
    let key = planted_key();
    let head = w.turn(
        &v,
        &[(
            "src/settings.py",
            Some(&format!("REGION = 'us-west-2'\nKEY_ID = '{key}'\n")),
        )],
    );
    let out = v.validate(&w.req(&head)).await.unwrap();
    assert!(!out.pass);
    let wire = serde_json::to_value(&out).unwrap();
    let findings = wire["secretFindings"]
        .as_array()
        .unwrap_or_else(|| panic!("the answer has no typed secret findings: {wire}"));
    assert_eq!(findings.len(), 1, "{wire}");
    let f = &findings[0];
    assert_eq!(f["ruleId"], "aws-access-token", "{f}");
    assert_eq!(f["path"], "src/settings.py", "{f}");
    assert_eq!(f["line"], 2, "{f}");
    assert_eq!(f["commit"], head.as_str(), "the full commit id: {f}");
    let shown = wire.to_string();
    assert!(!shown.contains(&key), "no matched value: {shown}");
    assert!(!shown.contains("KEY_ID"), "no matched line: {shown}");
}

#[tokio::test]
async fn b458_a_scanner_failure_or_an_unreadable_report_blocks_and_is_never_clean() {
    let w = world();
    let tools = w.root.join("tools");
    std::fs::create_dir_all(&tools).unwrap();
    let cases = [
        ("empty-report", fake_scanner(&tools, "empty-report", "", 0)),
        (
            "not-json",
            fake_scanner(&tools, "not-json", "scan aborted", 0),
        ),
        (
            "not-a-list",
            fake_scanner(&tools, "not-a-list", "{\"findings\": 0}", 0),
        ),
        ("exit-1", fake_scanner(&tools, "exit-1", "[]", 1)),
        ("missing", tools.join("no-such-scanner")),
    ];
    for (name, bin) in cases {
        let v = w.validator(bin);
        let head = w.turn(&v, &[("src/calc.py", Some(&format!("x = '{name}'\n")))]);
        let got = v.validate(&w.req(&head)).await;
        assert!(
            got.is_err(),
            "{name}: a scan that did not finish is never a clean scan: {got:?}"
        );
    }
}
