//! Issue 301: a delivery lint for lockfiles that name the session's package proxy.
//!
//! A run resolves packages through the loopback package proxy of its cloud session (`http://127.0.0.1:3128` by default, a free port when
//! 3128 is taken). `uv lock` and yarn write the URL they were given into `uv.lock` and `yarn.lock`, and an install outside the session
//! (`uv sync`, `yarn install`, `npm ci`) then fails. The delivery names each such lockfile: EVIDENCE.md of both zips and the pull request
//! description carry the section `## Lockfiles that name the session's package proxy`, with the count of the URLs of each file. The section
//! is an aid to the reader: the delivery is made as before, and a head without such a lockfile has no section.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::gateway::{Gateway, PushPrRequest};
use delivery::git::Git;
use delivery::packager::{PackageRequest, Packager};
use delivery::proxy_lockfiles::{Flagged, HEADING, MAX_FILE_BYTES, ProxyLockfiles, Scan, scan};
use harness_protocol::direct::{DirectEvidence, DirectOutcome, HeadSource};
use harness_protocol::store::s3;
use harness_protocol::store::s3::verified_bundle_key;
use serde_json::{Value, json};
use std::io::{Cursor, Read};

const REPO: &str = "shop";
const APP: &str = "def total(xs):\n    return sum(xs)\n";
const FOUR: [&str; 4] = [
    "package-lock.json",
    "yarn.lock",
    "uv.lock",
    "pnpm-lock.yaml",
];

/// A URL built from its parts at run time, so no committed literal names a loopback address with a path.
fn url(scheme: &str, host: &str, port: Option<u16>, path: &str) -> String {
    match port {
        Some(p) => format!("{scheme}://{host}:{p}/{path}"),
        None => format!("{scheme}://{host}/{path}"),
    }
}

/// The session proxy's npm URL, the form `pkgproxy` serves.
fn proxy_npm() -> String {
    url(
        "http",
        "127.0.0.1",
        Some(3128),
        "npm/left-pad/-/left-pad-1.3.0.tgz",
    )
}

/// The session proxy's PyPI index on another port, the form a uv run writes when 3128 was taken.
fn proxy_pypi() -> String {
    url("http", "127.0.0.1", Some(41_234), "pypi/simple")
}

/// A public npm URL.
fn npmjs() -> String {
    url("https", "registry.npmjs.org", None, "a/-/a-1.0.0.tgz")
}

/// A lockfile of `name` whose entries resolve to `urls`, one entry after a first line of its own, in the file's own shape.
fn lockfile(name: &str, urls: &[String]) -> String {
    let mut s = match name {
        "package-lock.json" => "{ \"lockfileVersion\": 3,\n".to_string(),
        "yarn.lock" => "# yarn lockfile v1\n".to_string(),
        "uv.lock" => "version = 1\n".to_string(),
        "pnpm-lock.yaml" => "lockfileVersion: '9.0'\n".to_string(),
        _ => "\n".to_string(),
    };
    for (i, u) in urls.iter().enumerate() {
        let entry = match name {
            "package-lock.json" => {
                format!("  \"node_modules/p{i}\": {{ \"resolved\": \"{u}\" }},\n")
            }
            "yarn.lock" => format!("  resolved \"{u}\"\n"),
            "uv.lock" => format!("source = {{ registry = \"{u}\" }}\n"),
            "pnpm-lock.yaml" => format!("    resolution: {{tarball: {u}}}\n"),
            _ => format!("see {u}\n"),
        };
        s.push_str(&entry);
    }
    if name == "package-lock.json" {
        s.push_str("  \"end\": true\n}\n");
    }
    s
}

// ---- the pure function -------------------------------------------------------------------------------------------------------------

#[test]
fn i301_each_lockfile_with_a_loopback_url_is_flagged_with_its_count() {
    let loopbacks = [
        proxy_npm(),
        url(
            "http",
            "localhost",
            Some(4873),
            "left-pad/-/left-pad-1.3.0.tgz",
        ),
        url("http", "[::1]", Some(3128), "pypi/simple/requests/"),
        url("https", "LOCALHOST", None, "simple/"),
    ];
    for name in FOUR {
        for (i, u) in loopbacks.iter().enumerate() {
            // One loopback URL, one public URL, then the loopback URL again: the first is on line 2.
            let text = lockfile(name, &[u.clone(), npmjs(), u.clone()]);
            let got = scan(&format!("web/{name}"), text.as_bytes());
            println!("I301 TRIGGER PRESENT: {name} with URL {i}: {got:?}");
            let got = got.unwrap_or_else(|| panic!("{name} is one of the four names"));
            assert_eq!(got.proxy_urls, 2, "{name} with URL {i}: {text}");
            assert_eq!(got.first_line, Some(2), "{name} with URL {i}: {text}");
        }
    }
    // Any port: the proxy takes a free port when 3128 is taken.
    let s = scan("uv.lock", lockfile("uv.lock", &[proxy_pypi()]).as_bytes()).unwrap();
    assert_eq!(s.proxy_urls, 1);
    assert_eq!(s.hosts, vec!["127.0.0.1:41234".to_string()]);
}

#[test]
fn i301_a_clean_lockfile_of_each_name_is_read_and_not_flagged() {
    let public = [
        url(
            "https",
            "registry.npmjs.org",
            None,
            "left-pad/-/left-pad-1.3.0.tgz",
        ),
        url("https", "pypi.org", None, "simple"),
        url("https", "registry.yarnpkg.com", None, "a/-/a-1.0.0.tgz"),
    ];
    for name in FOUR {
        let text = lockfile(name, &public);
        assert_eq!(
            scan(name, text.as_bytes()),
            Some(Scan::default()),
            "TRIGGER: a clean {name} is read and holds no proxy URL: {text}"
        );
    }
}

#[test]
fn i301_a_localhost_utils_package_and_a_bare_address_are_not_urls() {
    let package = url(
        "https",
        "registry.npmjs.org",
        None,
        "localhost-utils/-/localhost-utils-2.0.0.tgz",
    );
    let text = format!(
        "{}{}",
        lockfile("package-lock.json", &[package]),
        concat!(
            "\"node_modules/localhost-utils\": { \"version\": \"2.0.0\" }\n",
            "\"description\": \"binds 127.0.0.1 and [::1] for tests\"\n",
        )
    );
    // A host that only starts like a loopback name is another host.
    let other_hosts = [
        url("http", "localhost-utils.example", None, "x"),
        url("http", "localhost.example", Some(80), "x"),
        url("http", "127.0.0.10", None, "x"),
        url("http", "localhostx", None, "x"),
    ];
    for name in FOUR {
        assert_eq!(
            scan(name, text.as_bytes()),
            Some(Scan::default()),
            "TRIGGER: {name}: {text}"
        );
        let hosts = lockfile(name, &other_hosts);
        assert_eq!(
            scan(name, hosts.as_bytes()),
            Some(Scan::default()),
            "{name}: {hosts}"
        );
    }
}

#[test]
fn i301_only_the_four_names_are_read_at_any_depth() {
    let text = lockfile("other", &[proxy_npm()]);
    for other in [
        "README.md",
        "Cargo.lock",
        "docs/package-lock.json.md",
        "web/package-lock.json.bak",
        "Pipfile.lock",
    ] {
        assert_eq!(scan(other, text.as_bytes()), None, "{other}");
    }
    for name in FOUR {
        for path in [name.to_string(), format!("apps/web/{name}")] {
            let got = scan(&path, lockfile(name, &[proxy_npm()]).as_bytes());
            assert_eq!(
                got.map(|s| s.proxy_urls),
                Some(1),
                "TRIGGER: {path} is a lockfile at any depth"
            );
        }
    }
}

// ---- read over a real tree, and the section ----------------------------------------------------------------------------------------

/// `files` committed in a new work repository, and what `ProxyLockfiles::read` answers for its head.
async fn read_of(files: &[(&str, &str)]) -> Option<ProxyLockfiles> {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let (work, shas) = work_repo(&root, "work", &[files]);
    ProxyLockfiles::read(&Git::new("git", &home), &work, &shas[0])
        .await
        .unwrap()
}

#[tokio::test]
async fn i301_read_names_the_flagged_lockfiles_of_a_tree_and_none_of_a_clean_one() {
    let flagged = lockfile("uv.lock", &[proxy_pypi(), proxy_pypi()]);
    let clean = lockfile("package-lock.json", &[npmjs()]);
    let readme = format!("Run against {}\n", proxy_npm());
    let got = read_of(&[
        ("src/app.py", APP),
        ("services/api/uv.lock", &flagged),
        ("web/package-lock.json", &clean),
        ("README.md", &readme),
    ])
    .await;
    println!("I301 TRIGGER PRESENT: read: {got:?}");
    let got = got.expect("the tree holds a flagged lockfile");
    let named: Vec<_> = got
        .flagged
        .iter()
        .map(|f| (f.path.as_str(), f.scan.proxy_urls))
        .collect();
    assert_eq!(named, vec![("services/api/uv.lock", 2)]);
    assert!(got.unread.is_empty(), "{got:?}");
    let none = read_of(&[
        ("src/app.py", APP),
        ("web/package-lock.json", &clean),
        ("README.md", &readme),
    ])
    .await;
    assert_eq!(none, None, "a tree without a flagged lockfile adds nothing");
}

#[tokio::test]
async fn i301_a_lockfile_over_the_budget_is_named_as_not_read() {
    let big = "a".repeat(usize::try_from(MAX_FILE_BYTES).unwrap() + 1);
    let got = read_of(&[("src/app.py", APP), ("web/yarn.lock", &big)]).await;
    let got =
        got.expect("TRIGGER: a lockfile the budget leaves unread is named, never taken as clean");
    assert!(got.flagged.is_empty(), "{got:?}");
    assert_eq!(got.unread, vec!["web/yarn.lock".to_string()]);
    let s = got.section();
    assert!(s.contains("- web/yarn.lock"), "{s}");
    assert!(s.contains("not read"), "{s}");
}

#[test]
fn i301_more_than_twenty_flagged_files_end_with_and_n_more() {
    let p = ProxyLockfiles {
        flagged: (0..23)
            .map(|i| Flagged {
                path: format!("apps/a{i:02}/package-lock.json"),
                scan: Scan {
                    proxy_urls: 3,
                    first_line: Some(4),
                    hosts: vec!["127.0.0.1:3128".into()],
                },
            })
            .collect(),
        unread: vec![],
    };
    let s = p.section();
    println!("I301 TRIGGER PRESENT: the section of 23 files: {s}");
    assert!(s.starts_with(HEADING), "{s}");
    assert!(s.contains("23 files"), "{s}");
    assert!(s.contains("- apps/a00/package-lock.json: 3 URLs"), "{s}");
    assert!(s.contains("- apps/a19/package-lock.json: 3 URLs"), "{s}");
    assert!(!s.contains("apps/a20/"), "only the first 20 are named: {s}");
    assert!(s.contains("- and 3 more"), "{s}");
}

// ---- the packager ------------------------------------------------------------------------------------------------------------------

struct PWorld {
    _tmp: tempfile::TempDir,
    base: String,
    head: String,
    p: Packager<MemBlobs, FakeArtifacts>,
}

/// A work repository with one base commit and one more commit of `files`, packaged by a packager over in-memory stores.
fn pworld(files: &[(&str, Option<&str>)]) -> PWorld {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let (work, shas) = work_repo(&root, "work", &[&[("src/app.py", APP)]]);
    let head = commit(&work, files, "agent turn");
    let f = root.join("verified.bundle");
    verified_bundle(&work, RUN, &f);
    let p = Packager {
        blobs: MemBlobs::default(),
        artifacts: FakeArtifacts::default(),
        git: Git::new("git", &home),
        bucket: BUCKET.into(),
        work_root: root.join("scratch"),
        gitleaks_bin: common_gitleaks_bin(),
    };
    p.blobs
        .insert(&verified_bundle_key(RUN), std::fs::read(&f).unwrap());
    PWorld {
        _tmp: tmp,
        base: shas[0].clone(),
        head,
        p,
    }
}

fn evidence() -> DirectEvidence {
    DirectEvidence {
        refused_storage_writes: 0,
        message_before_review: None,
        copies: None,
        backend_version: None,
        outcome: DirectOutcome::ReportedDone,
        label: "Cline reported done".into(),
        detail: None,
        stop_reason: Some("end_turn".into()),
        cline_message: Some("I added the web shop and its API.".into()),
        model_id: "us.anthropic.claude-sonnet-5-5".into(),
        engine_version: Some("3.0.71".into()),
        rules: vec![],
        usage: None,
        wall_s: Some(190),
        head_source: HeadSource::Final,
        final_model_id: None,
        model_switches: 0,
        test_report: None,
        review: None,
        flow: None,
        engine: None,
        delivery_note: None,
        placed_attachments: Vec::new(),
    }
}

fn preq(w: &PWorld) -> PackageRequest {
    serde_json::from_value(json!({
        "runId": RUN, "repo": REPO, "baseSha": w.base, "headSha": w.head, "objective": "Add a web shop",
        "direct": serde_json::to_value(evidence()).unwrap(),
    }))
    .unwrap()
}

/// The text of the first entry of the zip stored under `key` whose name ends with `suffix`.
fn zip_entry(w: &PWorld, key: &str, suffix: &str) -> String {
    let zip = w.p.blobs.get(key).expect("the zip is stored");
    let mut a = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
    for i in 0..a.len() {
        let mut f = a.by_index(i).unwrap();
        if f.name().unwrap().ends_with(suffix) {
            let mut text = String::new();
            f.read_to_string(&mut text).unwrap();
            return text;
        }
    }
    panic!("no entry {suffix} under {key}")
}

/// Packages the head; EVIDENCE.md of the source zip and of the evidence zip.
async fn packaged(w: &PWorld) -> (String, String) {
    w.p.package(&preq(w)).await.unwrap();
    let sha7 = &w.head[..7];
    (
        zip_entry(w, &s3::deliverable_key(RUN, REPO, sha7), "EVIDENCE.md"),
        zip_entry(w, &s3::evidence_archive_key(RUN, REPO, sha7), "EVIDENCE.md"),
    )
}

/// The section of `text` under `heading`, to the next heading of its level or the end.
fn section<'a>(text: &'a str, heading: &str) -> &'a str {
    let at = text
        .find(heading)
        .unwrap_or_else(|| panic!("no section {heading}: {text}"));
    let rest = &text[at..];
    let end = rest[heading.len()..]
        .find("\n## ")
        .map_or(rest.len(), |i| i + heading.len());
    &rest[..end]
}

#[tokio::test]
async fn i301_evidence_names_each_lockfile_that_names_the_proxy_and_the_package_is_made() {
    let npm = lockfile(
        "package-lock.json",
        &[proxy_npm(), proxy_npm(), proxy_npm()],
    );
    let uv = lockfile("uv.lock", &[proxy_pypi()]);
    let w = pworld(&[
        ("web/package-lock.json", Some(&npm)),
        ("uv.lock", Some(&uv)),
    ]);
    let (source, evidence_zip) = packaged(&w).await;
    println!(
        "I301 TRIGGER PRESENT: EVIDENCE.md has the section: {}",
        source.contains(HEADING)
    );
    for md in [&source, &evidence_zip] {
        let s = section(md, HEADING);
        assert!(s.contains("2 files"), "{s}");
        assert!(s.contains("- web/package-lock.json: 3 URLs"), "{s}");
        assert!(s.contains("- uv.lock: 1 URL"), "{s}");
        assert!(s.contains("127.0.0.1:3128"), "the host and port form: {s}");
        assert!(s.contains("127.0.0.1:41234"), "the host and port form: {s}");
        assert!(
            s.contains("2 files of this delivery hold a loopback URL"),
            "{s}"
        );
        assert!(
            s.contains("the run's package proxy writes such addresses, and they answer only where that server runs"),
            "{s}"
        );
        assert!(
            !s.contains("name the run's package proxy"),
            "a loopback URL may be the repository's own, so the text does not claim its source: {s}"
        );
        assert!(s.contains("`uv sync`"), "{s}");
        assert!(
            !s.contains("left-pad") && !s.contains("/simple"),
            "no URL value beyond the host and port: {s}"
        );
        // After the engine's last message, before the list of what the zip holds.
        assert!(md.find("I added the web shop") < md.find(HEADING), "{md}");
        assert!(md.find(HEADING) < md.find("## Contents"), "{md}");
    }
    // The delivery is made as before: the source zip holds the lockfile as committed.
    let key = s3::deliverable_key(RUN, REPO, &w.head[..7]);
    assert_eq!(
        zip_entry(&w, &key, "/src/web/package-lock.json"),
        npm,
        "the lint never edits a file"
    );
}

#[tokio::test]
async fn i301_without_such_a_lockfile_evidence_has_no_such_section() {
    let clean = lockfile("package-lock.json", &[npmjs()]);
    let readme = format!("Local registry: {}\n", proxy_npm());
    let w = pworld(&[
        ("web/package-lock.json", Some(&clean)),
        ("README.md", Some(&readme)),
    ]);
    let (source, evidence_zip) = packaged(&w).await;
    for md in [&source, &evidence_zip] {
        assert!(!md.contains(HEADING), "{md}");
        assert!(!md.contains("session's package proxy"), "{md}");
    }
}

// ---- the pull request description --------------------------------------------------------------------------------------------------

struct GwWorld {
    _tmp: tempfile::TempDir,
    head: String,
    gw: Gateway<FakeCodeCommit, FakeAllowlist, MemBlobs, LocalRemotes>,
}

/// A work repository with one base commit and one more commit of `files`, published as the CodeCommit fake's repository at the base.
fn gw_world(files: &[(&str, Option<&str>)]) -> GwWorld {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let remotes_dir = root.join("codecommit");
    let scratch = root.join("scratch");
    let home = root.join("home");
    for d in [&remotes_dir, &scratch, &home] {
        std::fs::create_dir_all(d).unwrap();
    }
    let (work, shas) = work_repo(&root, "work", &[&[("src/app.py", APP)]]);
    let head = commit(&work, files, "agent turn");
    let bare = publish(&work, &remotes_dir, FIXTURE);
    git(&bare, &["update-ref", "refs/heads/main", &shas[0]]);
    let f = root.join("verified.bundle");
    verified_bundle(&work, RUN, &f);
    // The remote holds main at the base only; the run's branch reaches it through the push.
    let _ = std::process::Command::new("git")
        .current_dir(&bare)
        .args(["update-ref", "-d", &format!("refs/heads/harness/{RUN}")])
        .output();
    let gw = Gateway {
        codecommit: FakeCodeCommit::new(&remotes_dir),
        allowlist: FakeAllowlist::with(&[&format!("cc:{FIXTURE}")]),
        blobs: MemBlobs::default(),
        remotes: LocalRemotes::new(&remotes_dir),
        git: Git::new("git", &home),
        stage: "live".into(),
        owner: "team-a".into(),
        bucket: BUCKET.into(),
        work_root: scratch,
        gitleaks_bin: common_gitleaks_bin(),
        clock: || 1_796_842_800,
        repo_names: Default::default(),
        throttle: Default::default(),
    };
    gw.blobs
        .insert(&verified_bundle_key(RUN), std::fs::read(&f).unwrap());
    GwWorld {
        _tmp: tmp,
        head,
        gw,
    }
}

const GIVEN: &str = "Cline reported done\nRun x.";

/// The description of the pull request `push-pr` opened.
async fn description(w: &GwWorld) -> String {
    let v: Value = json!({
        "runId": RUN, "target": format!("cc:{FIXTURE}"), "headSha": w.head, "title": "Add a web shop",
        "description": GIVEN,
    });
    let r: PushPrRequest = serde_json::from_value(v).unwrap();
    w.gw.push_pr(&r).await.unwrap();
    let prs = w.gw.codecommit.prs.lock().unwrap().clone();
    assert_eq!(prs.len(), 1, "the pull request is opened");
    prs[0].0.description.clone()
}

#[tokio::test]
async fn i301_the_description_names_a_flagged_yarn_lock() {
    let local = url(
        "http",
        "localhost",
        Some(4873),
        "left-pad/-/left-pad-1.3.0.tgz",
    );
    let yarn = lockfile("yarn.lock", &[local]);
    let w = gw_world(&[("web/yarn.lock", Some(&yarn))]);
    let d = description(&w).await;
    println!("I301 TRIGGER PRESENT: the pull request description: {d}");
    assert!(d.starts_with(GIVEN), "{d}");
    let s = section(&d, HEADING);
    assert!(s.contains("1 file"), "{s}");
    assert!(s.contains("- web/yarn.lock: 1 URL"), "{s}");
    assert!(s.contains("localhost:4873"), "{s}");
    assert!(s.contains("`yarn install`"), "{s}");
    assert!(!s.contains("left-pad"), "{s}");
}

#[tokio::test]
async fn i301_without_such_a_lockfile_the_description_is_as_sent() {
    let public = url("https", "registry.yarnpkg.com", None, "a/-/a-1.0.0.tgz");
    let yarn = lockfile("yarn.lock", &[public]);
    let w = gw_world(&[("web/yarn.lock", Some(&yarn))]);
    assert_eq!(description(&w).await, GIVEN);
}

// ---- review: the evidence zip's words, and the held-back section kept ------------------------------------------------------------

/// The evidence zip holds no `src/` and no `repo.bundle`, so its section does not say that this zip holds the files.
#[tokio::test]
async fn i301_the_evidence_zip_section_does_not_say_it_holds_the_source() {
    let uv = lockfile("uv.lock", &[proxy_pypi()]);
    let w = pworld(&[("uv.lock", Some(&uv))]);
    let (source, evidence_zip) = packaged(&w).await;
    let key = s3::evidence_archive_key(RUN, REPO, &w.head[..7]);
    let zip = w.p.blobs.get(&key).unwrap();
    let mut a = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
    let holds_src = (0..a.len()).any(|i| a.by_index(i).unwrap().name().unwrap().contains("/src/"));
    assert!(!holds_src, "the evidence zip holds no source");
    let s = section(&evidence_zip, HEADING);
    assert!(
        !s.contains("This zip"),
        "TRIGGER: the evidence zip's section says this zip holds the files: {s}"
    );
    assert!(s.contains("- uv.lock: 1 URL"), "{s}");
    assert!(section(&source, HEADING).contains("`src/`"), "{source}");
}

/// The lockfile section is its own text: when it would make the description longer than CodeCommit allows, it alone is left out and
/// the section on what the run held back, which fits as before, stays.
#[tokio::test]
async fn i301_the_lockfile_section_never_drops_the_held_back_section() {
    const HELD: &str = ".ham/held-back/workflows.patch";
    let held_section = delivery::held_back::HeldBack {
        paths: vec![HELD.to_string()],
    }
    .section();
    let max = 10_240;
    // A description that leaves room for the held-back section and 40 characters more.
    let pad = max - GIVEN.chars().count() - 2 - held_section.chars().count() - 40;
    let given = format!("{GIVEN}{}", "x".repeat(pad));
    let yarn = lockfile(
        "yarn.lock",
        &[url("http", "localhost", Some(4873), "a.tgz")],
    );
    let w = gw_world(&[
        (HELD, Some("diff --git a/x b/x\n")),
        ("web/yarn.lock", Some(&yarn)),
    ]);
    let v: Value = json!({
        "runId": RUN, "target": format!("cc:{FIXTURE}"), "headSha": w.head, "title": "Add a web shop",
        "description": given,
    });
    let r: PushPrRequest = serde_json::from_value(v).unwrap();
    w.gw.push_pr(&r).await.unwrap();
    let d = w.gw.codecommit.prs.lock().unwrap()[0].0.description.clone();
    assert!(d.chars().count() <= max, "{}", d.chars().count());
    assert!(
        d.contains("## What the run held back"),
        "TRIGGER: the held-back section that fits is kept: {}",
        &d[d.len().saturating_sub(400)..]
    );
    assert!(
        !d.contains(HEADING),
        "the lockfile section does not fit and is left out"
    );
}
