//! Issue 158, item 2: a delivered zip passes `sha256sum -c --strict MANIFEST.sha256` after unzip when `src/` holds symbolic links.
//!
//! An unzip program makes a link entry a link on disk, and `sha256sum -c` reads through it: a link to a file hashes the target's
//! bytes, a link to a folder or to a path the tree lacks cannot be read. So a link entry of `src/` gets no manifest line; the zip
//! holds a top-level `LINKS.json` instead (each link's path and its exact target, sorted by path), which is a regular file with its
//! own manifest line, and EVIDENCE.md's `## Contents` names it. A head with no link gets no `LINKS.json`, and the evidence zip has
//! no `src/` and no `LINKS.json`.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::files::sha256_hex;
use delivery::git::Git;
use delivery::packager::{PackageRequest, Packager, top_dir};
use delivery::validator::DeliveryTarget;
use harness_protocol::direct::{DirectEvidence, DirectOutcome, HeadSource};
use harness_protocol::store::s3;
use harness_protocol::store::s3::verified_bundle_key;
use std::collections::BTreeMap;
use std::io::{Cursor, Read};
use std::path::{Path, PathBuf};

const REPO: &str = "calc";
const LINKS_LINE: &str = "- `LINKS.json`: the symbolic links of `src/` and their targets; `MANIFEST.sha256` lists this file and not the links";
/// The SHA-256 of [`zip_but_the_bundle`] of the source zip the guard below packages for a head with no link, so the guard compares the hash
/// it prints: every entry in its order with its name, mode, compression, time and bytes, except `repo.bundle`, whose bytes are the host's git
/// and zlib's, and the manifest without the line of `repo.bundle` (that line is held to the bundle's bytes by the manifest check). Issue 762
/// changed the text of both (the report says whether its model part was used) and so `MANIFEST.sha256`; no other file of the zip moved.
const NO_LINK_ZIP_SHA256: &str = "fec75c94fbf492f2a917b5120c294483b0a8d1be6591712f7f285d7056bcc008";
const MANIFEST_LINE: &str =
    "- `MANIFEST.sha256`: SHA-256 of every other file, `sha256sum -c` format";

/// The links of the head below, by path under the zip's top folder, with their targets: to a file, to a folder, with a
/// non-ASCII name, one inside a folder, and one to a path the tree does not hold. Sorted by path, as LINKS.json must be.
const LINKS: [(&str, &str); 5] = [
    ("src/dangling.txt", "missing/nothing.txt"),
    ("src/link.py", "src/calc.py"),
    ("src/lisez-moi-caf\u{e9}", "README.md"),
    ("src/src/inner.py", "calc.py"),
    ("src/srclink", "src"),
];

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
        cline_message: Some("Added links.".into()),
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

struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    head: String,
    base: String,
    p: Packager<MemBlobs, FakeArtifacts>,
}

/// A head with a README, `src/calc.py` and, when `links` is set, every link of [`LINKS`].
fn world(links: bool) -> World {
    let all: Vec<(String, String)> = LINKS
        .iter()
        .map(|(p, t)| (p.to_string(), t.to_string()))
        .collect();
    world_with_links(if links { &all } else { &[] })
}

/// A head with a README, `src/calc.py` and the links `links` (path under the zip's top folder, target).
fn world_with_links(links: &[(String, String)]) -> World {
    world_with(links, &[])
}

/// [`world_with_links`] whose verified bundle is written by `git <git_options> bundle create`, as another host's git and zlib write it.
fn world_with(links: &[(String, String)], git_options: &[&str]) -> World {
    let tmp = tmp();
    let root = tmp.path().to_path_buf();
    let home = root.join("home");
    std::fs::create_dir_all(&home).unwrap();
    let (work, shas) = work_repo(&root, "work", &[&[("README.md", "# fixture\n")]]);
    write_files(
        &work,
        &[("src/calc.py", "def add(a, b):\n    return a + b\n")],
    );
    for (path, target) in links {
        let p = work.join(path.strip_prefix("src/").unwrap());
        std::os::unix::fs::symlink(target, p).unwrap();
    }
    git(&work, &["add", "-A"]);
    git(&work, &["commit", "-q", "-m", "head"]);
    let head = git(&work, &["rev-parse", "HEAD"]);
    let f = root.join("verified.bundle");
    verified_bundle(&work, RUN, &f);
    if !git_options.is_empty() {
        let mut args = git_options.to_vec();
        args.extend(["bundle", "create", "-q", f.to_str().unwrap()]);
        let branch = format!("harness/{RUN}");
        args.push(&branch);
        git(&work, &args);
    }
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
    World {
        _tmp: tmp,
        root,
        base: shas[0].clone(),
        head,
        p,
    }
}

fn req(w: &World) -> PackageRequest {
    PackageRequest {
        with_report: false,
        run_id: RUN.into(),
        repo: REPO.into(),
        base_sha: Some(w.base.clone()),
        judged_base_sha: None,
        head_sha: w.head.clone(),
        objective: "Add links".into(),
        target: DeliveryTarget::PullRequest,
        workflow_files: false,
        pr_url: None,
        direct: evidence(),
    }
}

/// Packages the world; returns the source zip and the evidence zip.
async fn package(w: &World) -> (Vec<u8>, Vec<u8>) {
    w.p.package(&req(w)).await.unwrap();
    let sha7 = &w.head[..7];
    (
        w.p.blobs
            .get(&s3::deliverable_key(RUN, REPO, sha7))
            .unwrap(),
        w.p.blobs
            .get(&s3::evidence_archive_key(RUN, REPO, sha7))
            .unwrap(),
    )
}

/// Every file entry of a zip by its path below the top folder: its bytes and whether its Unix mode says it is a link.
fn entries(zip: &[u8]) -> BTreeMap<String, (Vec<u8>, bool)> {
    let mut a = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
    let mut out = BTreeMap::new();
    for i in 0..a.len() {
        let mut f = a.by_index(i).unwrap();
        if f.is_dir() {
            continue;
        }
        let name = f.name().unwrap().to_string();
        let rel = name.split_once('/').unwrap().1.to_string();
        let link = f.unix_mode().is_some_and(|m| m & 0o170_000 == 0o120_000);
        let mut b = Vec::new();
        f.read_to_end(&mut b).unwrap();
        out.insert(rel, (b, link));
    }
    out
}

/// Unzips `zip` below `into` the way an unzip program does: a link entry becomes a link that holds the entry's body as its target.
/// Returns the top folder.
fn unzip_with_links(zip: &[u8], into: &Path) -> PathBuf {
    let mut a = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
    let mut top = None;
    for i in 0..a.len() {
        let mut f = a.by_index(i).unwrap();
        let name = f.name().unwrap().to_string();
        top.get_or_insert_with(|| into.join(name.split('/').next().unwrap()));
        let dest = into.join(&name);
        if f.is_dir() {
            std::fs::create_dir_all(&dest).unwrap();
            continue;
        }
        std::fs::create_dir_all(dest.parent().unwrap()).unwrap();
        let mut b = Vec::new();
        f.read_to_end(&mut b).unwrap();
        if f.unix_mode().is_some_and(|m| m & 0o170_000 == 0o120_000) {
            std::os::unix::fs::symlink(String::from_utf8(b).unwrap(), &dest).unwrap();
        } else {
            std::fs::write(&dest, b).unwrap();
        }
    }
    top.unwrap()
}

/// `sha256sum` from PATH; the test needs it and never skips without it.
fn sha256sum() -> PathBuf {
    std::env::var_os("PATH")
        .and_then(|p| {
            std::env::split_paths(&p)
                .map(|d| d.join("sha256sum"))
                .find(|c| c.is_file())
        })
        .unwrap_or_else(|| {
            panic!(
                "sha256sum is not on PATH: this test runs `sha256sum -c --strict MANIFEST.sha256` after unzip and does not skip without it"
            )
        })
}

/// The manifest's lines, by path.
fn manifest(files: &BTreeMap<String, (Vec<u8>, bool)>) -> BTreeMap<String, String> {
    String::from_utf8(files["MANIFEST.sha256"].0.clone())
        .unwrap()
        .lines()
        .map(|l| {
            let (sha, path) = l.split_once("  ").unwrap();
            (path.to_string(), sha.to_string())
        })
        .collect()
}

/// Every entry of `zip` but `repo.bundle`, one line each in the zip's order: the name, the Unix mode, the compression, the time and the
/// SHA-256 of the bytes, with the manifest read without its `repo.bundle` line. The bundle's bytes depend on the git and zlib of the host that
/// wrote it, the rest of the zip on this crate alone.
fn zip_but_the_bundle(zip: &[u8]) -> String {
    let mut a = zip::ZipArchive::new(Cursor::new(zip)).unwrap();
    let mut out = String::new();
    for i in 0..a.len() {
        let mut f = a.by_index(i).unwrap();
        let name = f.name().unwrap().to_string();
        let mut b = Vec::new();
        f.read_to_end(&mut b).unwrap();
        let bytes = match name.split_once('/').map(|(_, rel)| rel) {
            Some("repo.bundle") => continue,
            Some("MANIFEST.sha256") => String::from_utf8(b)
                .unwrap()
                .lines()
                .filter(|l| !l.ends_with("  repo.bundle"))
                .map(|l| format!("{l}\n"))
                .collect::<String>()
                .into_bytes(),
            _ => b,
        };
        out.push_str(&format!(
            "{name} {:?} {:?} {:?} {}\n",
            f.unix_mode(),
            f.compression(),
            f.last_modified(),
            sha256_hex(&bytes)
        ));
    }
    out
}

/// The `## Contents` section of an EVIDENCE.md, to its end.
fn contents(md: &[u8]) -> String {
    let md = String::from_utf8(md.to_vec()).unwrap();
    md[md.find("## Contents\n").expect("a Contents section")..].to_string()
}

#[tokio::test]
async fn i158_a_zip_with_links_passes_sha256sum_check_strict_after_unzip() {
    let w = world(true);
    let (zip, _) = package(&w).await;
    let into = w.root.join("unzipped");
    std::fs::create_dir_all(&into).unwrap();
    let top = unzip_with_links(&zip, &into);
    for (path, _) in LINKS {
        assert!(
            std::fs::symlink_metadata(top.join(path))
                .unwrap()
                .file_type()
                .is_symlink(),
            "{path} was unzipped as a link"
        );
    }
    let out = std::process::Command::new(sha256sum())
        .args(["-c", "--strict", "MANIFEST.sha256"])
        .current_dir(&top)
        .env("LC_ALL", "C")
        .output()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).into_owned();
    let stderr = String::from_utf8_lossy(&out.stderr).into_owned();
    assert_eq!(
        out.status.code(),
        Some(0),
        "sha256sum -c --strict MANIFEST.sha256 after unzip:\n{stdout}{stderr}"
    );
    let ok: Vec<&str> = stdout
        .lines()
        .map(|l| l.strip_suffix(": OK").unwrap_or_else(|| panic!("{l:?}")))
        .collect();
    let regular: Vec<String> = entries(&zip)
        .into_iter()
        .filter(|(p, (_, link))| !link && p != "MANIFEST.sha256")
        .map(|(p, _)| p)
        .collect();
    assert_eq!(ok, regular, "one OK line for each regular file:\n{stdout}");
    for (path, _) in LINKS {
        assert!(
            !ok.contains(&path),
            "no line for the link {path}:\n{stdout}"
        );
    }
}

#[tokio::test]
async fn i158_links_json_lists_each_link_once_with_its_exact_target_sorted_and_the_manifest_covers_it()
 {
    let w = world(true);
    let (zip, _) = package(&w).await;
    let files = entries(&zip);
    // The links stay link entries of `src/` holding their targets.
    for (path, target) in LINKS {
        let (body, link) = &files[path];
        assert!(link, "{path} is a link entry");
        assert_eq!(body, target.as_bytes(), "{path}");
    }
    let (json, link) = files.get("LINKS.json").expect("the zip holds LINKS.json");
    assert!(!link, "LINKS.json is a regular file");
    let text = String::from_utf8(json.clone()).unwrap();
    assert!(text.ends_with("]\n"), "a final newline: {text:?}");
    let list: Vec<serde_json::Value> = serde_json::from_str(&text).unwrap();
    let want: Vec<serde_json::Value> = LINKS
        .iter()
        .map(|(p, t)| serde_json::json!({"path": p, "target": t}))
        .collect();
    assert_eq!(list, want, "each link once, sorted by path: {text}");
    for item in &list {
        let keys: Vec<&String> = item.as_object().unwrap().keys().collect();
        assert_eq!(keys, ["path", "target"], "{item}");
    }
    let paths: Vec<&str> = list.iter().map(|v| v["path"].as_str().unwrap()).collect();
    assert!(paths.is_sorted(), "{paths:?}");
    // The manifest lists LINKS.json with its SHA-256, every other regular file, and no link.
    let listed = manifest(&files);
    assert_eq!(
        listed.get("LINKS.json"),
        Some(&sha256_hex(json)),
        "{listed:?}"
    );
    for (path, (body, link)) in &files {
        if path == "MANIFEST.sha256" {
            continue;
        }
        if *link {
            assert!(
                !listed.contains_key(path),
                "no manifest line for the link {path}"
            );
        } else {
            assert_eq!(listed.get(path), Some(&sha256_hex(body)), "{path}");
        }
    }
    assert_eq!(listed.len(), files.len() - 1 - LINKS.len(), "{listed:?}");
}

#[tokio::test]
async fn i158_evidence_md_names_links_json_and_the_evidence_zip_holds_none() {
    let w = world(true);
    let (zip, ev) = package(&w).await;
    let files = entries(&zip);
    let listed = contents(&files["EVIDENCE.md"].0);
    let lines: Vec<&str> = listed.lines().collect();
    assert!(lines.contains(&LINKS_LINE), "{listed}");
    assert!(lines.contains(&MANIFEST_LINE), "{listed}");
    // The evidence zip has no `src/`, so it holds no LINKS.json and its list does not name one.
    let ev_files = entries(&ev);
    assert!(
        !ev_files.contains_key("LINKS.json"),
        "{:?}",
        ev_files.keys()
    );
    assert!(ev_files.keys().all(|p| !p.starts_with("src/")));
    let ev_listed = contents(&ev_files["EVIDENCE.md"].0);
    assert!(!ev_listed.contains("LINKS.json"), "{ev_listed}");
    assert!(ev_listed.lines().any(|l| l == MANIFEST_LINE), "{ev_listed}");
    assert!(!manifest(&ev_files).contains_key("LINKS.json"));
}

#[tokio::test]
async fn i158_two_packages_of_the_same_inputs_are_byte_for_byte_the_same() {
    let w = world(true);
    let (zip, ev) = package(&w).await;
    let (again, ev_again) = package(&w).await;
    assert!(zip == again, "the source zip differs between two packages");
    assert!(
        ev == ev_again,
        "the evidence zip differs between two packages"
    );
    // Another world of the same inputs, in another folder, gives the same bytes too.
    let other = world(true);
    assert_eq!(other.head, w.head);
    let (third, _) = package(&other).await;
    assert!(
        zip == third,
        "the source zip differs between two worlds of the same inputs"
    );
}

/// Guard (green on the base too): a head with no link gives no LINKS.json, the manifest of every other file and the Contents list
/// of earlier releases. It prints the SHA-256 of [`zip_but_the_bundle`] and compares it with [`NO_LINK_ZIP_SHA256`], so a change of any
/// byte of the zip but those of `repo.bundle` fails here.
#[tokio::test]
async fn i158_a_head_with_no_link_gives_no_links_json_and_the_zip_of_earlier_releases() {
    let w = world(false);
    let (zip, _) = package(&w).await;
    no_link_zip_guard(&w, &zip);
}

/// The guard of [`i158_a_head_with_no_link_gives_no_links_json_and_the_zip_of_earlier_releases`] over the source zip `zip` of the world `w`.
fn no_link_zip_guard(w: &World, zip: &[u8]) {
    let files = entries(zip);
    assert!(!files.contains_key("LINKS.json"), "{:?}", files.keys());
    assert!(files.values().all(|(_, link)| !link));
    let listed = manifest(&files);
    let others: BTreeMap<String, String> = files
        .iter()
        .filter(|(p, _)| p.as_str() != "MANIFEST.sha256")
        .map(|(p, (b, _))| (p.clone(), sha256_hex(b)))
        .collect();
    assert_eq!(listed, others);
    let md = contents(&files["EVIDENCE.md"].0);
    assert!(!md.contains("LINKS.json"), "{md}");
    assert!(md.lines().any(|l| l == MANIFEST_LINE), "{md}");
    let top = top_dir(REPO, RUN, &w.head);
    assert!(files.contains_key("repo.bundle"), "{:?}", files.keys());
    let got = sha256_hex(zip_but_the_bundle(zip).as_bytes());
    println!("I158-NO-LINK-ZIP {top} sha256 {got} (every entry but repo.bundle)");
    assert_eq!(
        got, NO_LINK_ZIP_SHA256,
        "the zip of a head with no link changed; when a change of what every zip holds is meant, set NO_LINK_ZIP_SHA256 to the hash above"
    );
}

/// Issue 158: the bytes of `repo.bundle` are the host's git and zlib's, and so is its manifest
/// line, so the guard holds for a head whose bundle another host wrote: here the same commits bundled at compression level 0 or 9, whichever
/// gives other bytes than this host's git (level 0 stores the objects and level 9 compresses them, so at least one does).
#[tokio::test]
async fn int_d_564fix_the_no_link_guard_holds_for_a_bundle_another_hosts_git_wrote() {
    let usual = world(false);
    let (usual_zip, _) = package(&usual).await;
    let mut other = None;
    for level in ["0", "9"] {
        let pack = format!("pack.compression={level}");
        let core = format!("core.compression={level}");
        let w = world_with(&[], &["-c", &pack, "-c", &core]);
        assert_eq!(w.head, usual.head, "the same commits");
        let (zip, _) = package(&w).await;
        if entries(&zip)["repo.bundle"].0 != entries(&usual_zip)["repo.bundle"].0 {
            other = Some((w, zip));
            break;
        }
    }
    let (other, zip) =
        other.expect("TRIGGER PRESENT: the bundle's bytes differ between the two hosts");
    no_link_zip_guard(&other, &zip);
}

/// An AWS access key id shape built at run time (no key-shaped literal is committed), as `tests/b458_outgoing_leave_out.rs` builds it.
fn planted_key() -> String {
    format!("{}{}", "AKIA", "Q3VZ7WJ2XK5M4NPL")
}

/// LINKS.json describes `src/`, which the outgoing secret scan does not rewrite (the commit scan covered it, as it covered `repo.bundle`):
/// a link target the scan would flag stays in LINKS.json exactly as the link entry holds it, so the two agree and the check passes.
#[tokio::test]
async fn i158_links_json_holds_the_targets_of_src_as_they_are_even_one_the_secret_scan_would_flag()
{
    let target = format!("keys/{}.txt", planted_key());
    let w = world_with_links(&[("src/key.lnk".to_string(), target.clone())]);
    let out = w.p.package_all(&req(&w)).await.unwrap();
    let sha7 = &w.head[..7];
    let zip =
        w.p.blobs
            .get(&s3::deliverable_key(RUN, REPO, sha7))
            .unwrap();
    let files = entries(&zip);
    assert_eq!(files["src/key.lnk"].0, target.as_bytes());
    let list: Vec<serde_json::Value> = serde_json::from_slice(&files["LINKS.json"].0).unwrap();
    assert_eq!(
        list,
        vec![serde_json::json!({"path": "src/key.lnk", "target": target})],
        "{}",
        String::from_utf8_lossy(&files["LINKS.json"].0)
    );
    assert!(
        out.left_out
            .as_ref()
            .is_none_or(|s| !s.fields.iter().any(|f| f.contains("LINKS"))),
        "LINKS.json is not a text of the engine: {:?}",
        out.left_out
    );
}
