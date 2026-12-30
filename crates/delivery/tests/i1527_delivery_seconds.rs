//! Issue 1527, the seconds of a delivery: the history of a run is indexed once, by the bundle validator, which stores the index of the
//! verified bundle's pack beside the bundle, under the SHA-256 of the bundle. `push-pr`, the packager and the stage of a follow-up hash the
//! bundle they downloaded and load it with the index of that name; without one they index the bundle themselves. The stage of a repository
//! bundles the pack it received. The tests that say so pin the checks that stay.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

#[allow(unused_imports)]
use crate::common;

use common::*;
use delivery::bundle::download_verified;
use delivery::error::DeliveryError;
use delivery::files::sha256_hex;
use delivery::gateway::Gateway;
use delivery::git::Git;
use delivery::packager::{PackageRequest, Packager};
use delivery::validator::{Gitleaks, ValidateRequest, Validator};
use harness_protocol::store::s3::{deliverable_key, repo_bundle_key, verified_bundle_key};
use serde_json::{Value, json};
use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

struct World {
    _tmp: tempfile::TempDir,
    root: PathBuf,
    base: String,
    head: String,
    blobs: MemBlobs,
}

impl World {
    /// A run of one commit on `main`, whose source bundle also names a commit the run's head does not hold.
    fn new() -> World {
        let tmp = tmp();
        let root = tmp.path().to_path_buf();
        for d in ["home", "codecommit"] {
            std::fs::create_dir_all(root.join(d)).unwrap();
        }
        let (work, shas) = work_repo(&root, "work", &[&[("src/calc.py", "a = 1\n")]]);
        publish(&work, &root.join("codecommit"), FIXTURE);
        git(&work, &["checkout", "-q", "-b", "aside"]);
        commit(&work, &[("aside.txt", Some("left behind\n"))], "aside");
        git(&work, &["checkout", "-q", "main"]);
        let head = commit(&work, &[("src/calc.py", Some("a = 2\n"))], "turn");
        let run = format!("harness/{RUN}");
        git(&work, &["branch", &run]);
        let f = root.join("source.bundle");
        let out = f.to_str().unwrap();
        git(&work, &["bundle", "create", "-q", out, &run, "aside"]);
        let blobs = MemBlobs::default();
        blobs.insert(&source_key(), std::fs::read(&f).unwrap());
        let log = root.join("git.log");
        let shim = format!(
            "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nexec git \"$@\"\n",
            log.display()
        );
        std::fs::write(root.join("git"), shim).unwrap();
        std::fs::set_permissions(root.join("git"), std::fs::Permissions::from_mode(0o755)).unwrap();
        World {
            _tmp: tmp,
            base: shas[0].clone(),
            root,
            head,
            blobs,
        }
    }

    /// The key of the index of the verified bundle that is stored now.
    fn index_key(&self) -> String {
        let bundle = self.blobs.get(&verified_bundle_key(RUN)).unwrap();
        format!(
            "runs/{RUN}/deliverable/verified.bundle.{}.idx",
            sha256_hex(&bundle)
        )
    }

    fn git(&self) -> Git {
        Git::new(self.root.join("git"), self.root.join("home"))
    }

    /// The git calls since the last question that read or write a whole history, by subcommand.
    fn whole_history_calls(&self) -> Vec<String> {
        let log = self.root.join("git.log");
        let text = std::fs::read_to_string(&log).unwrap_or_default();
        let _ = std::fs::remove_file(&log);
        text.split_whitespace()
            .filter(|w| ["fetch", "index-pack", "pack-objects", "create"].contains(w))
            .map(str::to_string)
            .collect()
    }

    async fn validate(&mut self) {
        self.validate_as(false).await;
    }

    /// `flatten`: the validation after a secret repair, which publishes an export of the harness as the verified bundle.
    async fn validate_as(&mut self, flatten: bool) {
        let v = self.validator();
        let out = v.validate(&self.request(flatten)).await.unwrap();
        assert!(out.pass, "{:?}", out.violations);
        self.blobs = v.blobs;
    }

    fn validator(&mut self) -> Validator<MemBlobs, Gitleaks> {
        Validator {
            blobs: std::mem::take(&mut self.blobs),
            scanner: Gitleaks {
                bin: common_gitleaks_bin(),
                home: self.root.join("home"),
            },
            git: self.git(),
            bucket: BUCKET.into(),
            work_root: self.root.join("v"),
            secret_repair_history: Default::default(),
        }
    }

    fn request(&self, flatten: bool) -> ValidateRequest {
        serde_json::from_value(json!({
            "runId": RUN, "baseSha": self.base, "headSha": self.head, "allowedGlobs": ["**"],
            "sourceBundleUri": format!("s3://{BUCKET}/{}", source_key()), "flatten": flatten,
        }))
        .unwrap()
    }

    async fn gateway(&mut self, request: Value) -> Result<Value, DeliveryError> {
        let remotes = self.root.join("codecommit");
        let gw = Gateway {
            codecommit: FakeCodeCommit::new(&remotes),
            allowlist: FakeAllowlist::with(&[&format!("cc:{FIXTURE}")]),
            blobs: std::mem::take(&mut self.blobs),
            remotes: LocalRemotes::new(&remotes),
            git: self.git(),
            stage: "live".into(),
            owner: "team-a".into(),
            bucket: BUCKET.into(),
            work_root: self.root.join("gw"),
            gitleaks_bin: common_gitleaks_bin(),
            clock: || 1_790_337_600,
            repo_names: Default::default(),
            throttle: Default::default(),
        };
        let done = gw.handle(serde_json::from_value(request).unwrap()).await;
        self.blobs = gw.blobs;
        done
    }

    async fn push(&mut self) -> Result<Value, DeliveryError> {
        self.gateway(json!({
            "operation": "push-pr", "runId": RUN, "target": format!("cc:{FIXTURE}"), "headSha": self.head,
            "title": "Deliver", "description": "d", "comments": [],
        }))
        .await
    }

    fn pushed(&self) -> Option<String> {
        let bare = self.root.join("codecommit").join(format!("{FIXTURE}.git"));
        refs(&bare).remove(&format!("refs/heads/harness/{RUN}"))
    }

    /// Packages the run; the bytes of the zip's `repo.bundle`.
    async fn package(&mut self) -> Vec<u8> {
        let p = Packager {
            blobs: std::mem::take(&mut self.blobs),
            artifacts: FakeArtifacts::default(),
            git: self.git(),
            bucket: BUCKET.into(),
            work_root: self.root.join("pk"),
            gitleaks_bin: common_gitleaks_bin(),
        };
        let r: PackageRequest = serde_json::from_value(json!({
            "runId": RUN, "repo": FIXTURE, "baseSha": self.base, "headSha": self.head, "objective": "o",
            "direct": {"outcome": "reported_done", "label": "Cline reported done", "modelId": "m", "rules": [], "headSource": "final"},
        }))
        .unwrap();
        p.package(&r).await.unwrap();
        self.blobs = p.blobs;
        let zip = self
            .blobs
            .get(&deliverable_key(RUN, FIXTURE, &self.head[..7]))
            .unwrap();
        let mut zip = zip::ZipArchive::new(std::io::Cursor::new(zip)).unwrap();
        let name = zip
            .file_names()
            .map(|n| n.unwrap().to_string())
            .find(|n| n.ends_with("/repo.bundle"))
            .unwrap();
        let mut bytes = Vec::new();
        zip.by_name(&name).unwrap().read_to_end(&mut bytes).unwrap();
        bytes
    }

    /// A bare clone of `bundle`, in which git has read and hashed every object.
    fn cloned(&self, bundle: &[u8], name: &str) -> PathBuf {
        let f = self.root.join(format!("{name}.bundle"));
        std::fs::write(&f, bundle).unwrap();
        let to = self.root.join(name);
        let (from, into) = (f.to_str().unwrap(), to.to_str().unwrap());
        git(&self.root, &["clone", "-q", "--mirror", from, into]);
        git(&to, &["fsck", "--full", "--strict"]);
        to
    }
}

fn source_key() -> String {
    format!("runs/{RUN}/agents/direct/turns/1/bundle")
}

fn holds_aside(repo: &Path) -> bool {
    git(
        repo,
        &[
            "cat-file",
            "--batch-all-objects",
            "--batch-check=%(objectsize) %(objecttype)",
        ],
    )
    .lines()
    .any(|l| l == "12 blob")
}

#[tokio::test]
async fn i1527_the_validator_indexes_the_history_once_and_reads_no_object_it_wrote() {
    let mut w = World::new();
    w.validate().await;
    assert_eq!(w.whole_history_calls(), ["fetch", "pack-objects"]);
    assert_eq!(*w.blobs.reads.lock().unwrap(), [source_key()]);
}

#[tokio::test]
async fn i1527_the_validator_stores_the_index_of_the_verified_bundles_pack() {
    let mut w = World::new();
    w.validate().await;
    let index = w
        .blobs
        .get(&w.index_key())
        .expect("the index beside the bundle");
    let meta = w.blobs.meta(&w.index_key()).unwrap();
    assert_eq!(meta.sha256_hex, sha256_hex(&index));
    let bundle = w.blobs.get(&verified_bundle_key(RUN)).unwrap();
    let start = bundle.windows(2).position(|b| b == b"\n\n").unwrap() + 2;
    std::fs::write(w.root.join("p.pack"), &bundle[start..]).unwrap();
    git(&w.root, &["index-pack", "p.pack"]);
    assert!(index == std::fs::read(w.root.join("p.idx")).unwrap());
}

#[tokio::test]
async fn i1527_push_and_package_of_a_validated_run_index_and_repack_nothing() {
    let mut w = World::new();
    w.validate().await;
    w.whole_history_calls();
    w.push().await.unwrap();
    assert_eq!(w.whole_history_calls(), [""; 0], "push-pr");
    assert_eq!(w.pushed().as_ref(), Some(&w.head));
    let bundle = w.package().await;
    assert_eq!(w.whole_history_calls(), [""; 0], "package");
    let clone = w.cloned(&bundle, "clone");
    assert_eq!(git(&clone, &["rev-parse", "HEAD"]), w.head);
}

/// The zip's `src/` is deflated at git's fastest level.
#[tokio::test]
async fn i1527_the_files_of_the_head_are_deflated_at_the_fastest_level() {
    let mut w = World::new();
    w.validate().await;
    w.package().await;
    let log = std::fs::read_to_string(w.root.join("git.log")).unwrap();
    let archive = log.lines().find(|l| l.contains(" archive ")).unwrap();
    assert!(archive.contains(" -1 "), "{archive}");
}

/// The export after a secret repair takes the place of the verified bundle and has an index of its own. The first index stays in the bucket, since
/// the validator may delete nothing, and nobody reads it: it is named by the SHA-256 of a bundle that is gone.
#[tokio::test]
async fn i1527_an_export_after_a_secret_repair_has_an_index_of_its_own() {
    let mut w = World::new();
    w.validate_as(true).await;
    w.whole_history_calls();
    w.push().await.unwrap();
    assert_eq!(w.whole_history_calls(), [""; 0]);
    let export = w.pushed().unwrap();
    assert_ne!(export, w.head, "the export is a commit of the harness");
    let verified = w.blobs.get(&verified_bundle_key(RUN)).unwrap();
    let clone = w.cloned(&verified, "export");
    let branch = format!("refs/heads/harness/{RUN}");
    assert_eq!(git(&clone, &["rev-parse", &branch]), export);
}

/// Pins what stays: with no index beside the bundle, or no grant to read it, the functions index the bundle themselves.
#[tokio::test]
async fn i1527_without_an_index_the_functions_index_the_bundle_themselves() {
    let mut w = World::new();
    w.validate().await;
    let index = w.index_key();
    for denied in [true, false] {
        if denied {
            w.blobs.deny(&index);
        } else {
            w.blobs.denied.lock().unwrap().clear();
            w.blobs.objects.lock().unwrap().remove(&index);
        }
        w.whole_history_calls();
        w.push().await.unwrap();
        assert!(w.whole_history_calls().contains(&"fetch".to_string()));
        assert_eq!(w.pushed().as_ref(), Some(&w.head));
        let bundle = w.package().await;
        let clone = w.cloned(&bundle, &format!("denied-{denied}"));
        assert_eq!(git(&clone, &["rev-parse", "HEAD"]), w.head);
    }
}

/// An index that is empty, cut or changed costs the time of a fetch; what is pushed and packaged is what a run without an index gives.
#[tokio::test]
async fn i1527_a_damaged_index_costs_time_only() {
    let mut w = World::new();
    w.validate().await;
    let whole = w.blobs.get(&w.index_key()).unwrap();
    // The place of one object, before the two sums of 20 bytes that end the file: git takes the index and finds the wrong object.
    let mut changed = whole.clone();
    let at = whole.len() - 41;
    changed[at] ^= 1;
    let cut = whole[..at].to_vec();
    for (name, index) in [
        ("empty", Vec::new()),
        ("short", vec![0; 9]),
        ("cut", cut),
        ("changed", changed),
    ] {
        w.blobs.insert(&w.index_key(), index);
        w.whole_history_calls();
        let pushed = w.push().await;
        assert!(pushed.is_ok(), "{name}: {pushed:?}");
        assert_eq!(w.whole_history_calls(), ["fetch"], "{name}");
        assert_eq!(w.pushed().as_ref(), Some(&w.head), "{name}");
        let bundle = w.package().await;
        let clone = w.cloned(&bundle, name);
        assert_eq!(git(&clone, &["rev-parse", "HEAD"]), w.head, "{name}");
        // Issue 1541: the copy that `sha1sum` reads is gone however the question ended.
        let work = w.root.join(format!("{name}-asked"));
        std::fs::create_dir(&work).unwrap();
        let got = download_verified(&w.blobs, BUCKET, &work, RUN).await;
        assert!(got.is_ok(), "{name}: {got:?}");
        let left = std::fs::read_dir(&work).unwrap().count();
        assert_eq!(left, 2, "{name}: the bundle and its index");
    }
}

/// Each function that does not take an index logs one line that says why, and a machine without `sha1sum` delivers too. Issue 1541: so does one
/// whose `sha1sum` starts and fails, and no index is called damaged there for that.
#[test]
fn i1527_an_index_that_is_not_taken_is_logged_with_its_reason() {
    let tmp = tmp();
    let path = std::env::var_os("PATH").unwrap();
    for (name, program) in [("git", "git".into()), ("gitleaks", common_gitleaks_bin())] {
        let mut found = std::env::split_paths(&path).map(|dir| dir.join(&program));
        let found = found.find(|f| f.is_file()).unwrap();
        std::os::unix::fs::symlink(found, tmp.path().join(name)).unwrap();
    }
    let fails = tmp.path().join("fails");
    std::fs::create_dir(&fails).unwrap();
    std::fs::write(fails.join("sha1sum"), "#!/bin/sh\nexit 1\n").unwrap();
    std::fs::set_permissions(
        fails.join("sha1sum"),
        std::fs::Permissions::from_mode(0o755),
    )
    .unwrap();
    let fails = std::env::join_paths([fails.as_path(), tmp.path()]).unwrap();
    for (path, damaged, unread, why) in [
        (path.as_os_str(), 12, 0, "Err("),
        (tmp.path().as_os_str(), 6, 6, "NotFound"),
        (fails.as_os_str(), 6, 6, "Err("),
    ] {
        let out = std::process::Command::new(std::env::current_exe().unwrap())
            .args(["--nocapture", "--exact"])
            .arg("i1527_delivery_seconds::i1527_a_damaged_index_costs_time_only")
            .env("PATH", path)
            .env("GITLEAKS_BIN", tmp.path().join("gitleaks"))
            .output()
            .unwrap();
        let said = String::from_utf8_lossy(&out.stderr);
        assert!(out.status.success(), "{said}");
        let lines = |why: &str| {
            said.lines()
                .filter(|l| l.contains(".idx is not taken") && l.contains(why))
                .count()
        };
        assert_eq!(
            (lines("Ok(false)"), lines(why)),
            (damaged, unread),
            "{said}"
        );
    }
}

/// An index that cannot be written costs the readers time; the delivery passes.
#[tokio::test]
async fn i1527_an_index_that_cannot_be_written_stops_no_delivery() {
    let mut w = World::new();
    w.blobs.deny(&format!("{}.", verified_bundle_key(RUN)));
    w.validate().await;
    assert!(w.blobs.get(&w.index_key()).is_none());
    w.push().await.unwrap();
    assert_eq!(w.pushed().as_ref(), Some(&w.head));
}

/// A pack that git does not finish is an error the run machine tries again, with git's words, and no bundle is published.
#[tokio::test]
async fn i1527_a_pack_that_fails_publishes_nothing() {
    let mut w = World::new();
    let refuses = "#!/bin/sh\ncase \"$*\" in *pack-objects*) echo 'fatal: no space' >&2; exit 128 ;; esac\nexec git \"$@\"\n";
    std::fs::write(w.root.join("git"), refuses).unwrap();
    let v = w.validator();
    let done = v.validate(&w.request(false)).await;
    assert!(
        matches!(&done, Err(DeliveryError::Unavailable(m)) if m == "git pack-objects: fatal: no space"),
        "{done:?}"
    );
    assert!(v.blobs.get(&verified_bundle_key(RUN)).is_none());
}

/// Pins what stays: a bundle with a changed byte is refused before anything is pushed, with the index of the right bundle in the bucket.
#[tokio::test]
async fn i1527_a_bundle_with_a_changed_byte_is_not_pushed() {
    let mut w = World::new();
    w.validate().await;
    let mut bundle = w.blobs.get(&verified_bundle_key(RUN)).unwrap();
    let at = bundle.len() - 30;
    bundle[at] ^= 1;
    w.blobs.insert(&verified_bundle_key(RUN), bundle);
    assert!(w.push().await.is_err());
    assert_eq!(w.pushed(), None);
}

/// The pack a repository sent is bundled as it came: nothing is packed a second time.
#[tokio::test]
async fn i1527_the_stage_of_a_repository_packs_nothing_again() {
    let mut w = World::new();
    // git keeps the pack of a fetch of 100 objects or more; a smaller one is unpacked.
    let files: Vec<(String, String)> = (0..120)
        .map(|i| (format!("f{i}"), format!("{i}\n")))
        .collect();
    let files: Vec<(&str, &str)> = files.iter().map(|(p, b)| (&**p, &**b)).collect();
    let (work, shas) = work_repo(&w.root, "many", &[&files]);
    let bare = w.root.join("codecommit").join(format!("{FIXTURE}.git"));
    std::fs::remove_dir_all(bare).unwrap();
    publish(&work, &w.root.join("codecommit"), FIXTURE);
    let stage = json!({"operation": "stage", "runId": RUN, "target": format!("cc:{FIXTURE}")});
    let out = w.gateway(stage).await.unwrap();
    assert_eq!(out["baseSha"], shas[0]);
    assert_eq!(w.whole_history_calls(), ["fetch"]);
    let staged = w.blobs.get(&repo_bundle_key(RUN)).unwrap();
    let clone = w.cloned(&staged, "staged");
    assert_eq!(
        git(&clone, &["rev-parse", "HEAD", "main"]),
        [&*shas[0]; 2].join("\n")
    );
}

#[tokio::test]
async fn i1527_the_stage_of_a_follow_up_indexes_and_repacks_nothing() {
    let mut w = World::new();
    w.validate().await;
    w.whole_history_calls();
    let next = "01K5ZQ4T8M3N6P7R9S0V1W2X4Z";
    let stage = json!({"operation": "stage", "runId": next, "target": {"mode": "s3-only"},
                       "fromRun": {"runId": RUN, "headSha": w.head}});
    w.gateway(stage).await.unwrap();
    assert_eq!(w.whole_history_calls(), [""; 0]);
    let staged = w.blobs.get(&repo_bundle_key(next)).unwrap();
    let clone = w.cloned(&staged, "staged");
    assert_eq!(
        git(&clone, &["rev-parse", "HEAD", "main"]),
        [&*w.head; 2].join("\n")
    );
}

/// Pins what stays: what the source holds beside the run's head is scanned by nothing, so neither bundle that leaves may hold it.
#[tokio::test]
async fn i1527_a_commit_the_head_does_not_hold_leaves_in_no_bundle() {
    let mut w = World::new();
    let source = w.blobs.get(&source_key()).unwrap();
    assert!(holds_aside(&w.cloned(&source, "source")));
    w.validate().await;
    let verified = w.blobs.get(&verified_bundle_key(RUN)).unwrap();
    assert!(!holds_aside(&w.cloned(&verified, "verified")));
    let zipped = w.package().await;
    assert!(!holds_aside(&w.cloned(&zipped, "zipped")));
}
