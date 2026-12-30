//! The verified bundle: the full-history bundle of `refs/heads/harness/<runId>` at the head that
//! passed FinalGates, at `store::s3::verified_bundle_key`; `bundle-validator`,
//! `repo-gateway` `push-pr` and `packager` each load it into a scratch bare repository and refuse
//! a bundle that does not verify or does not hold the expected head on the harness branch.
//!
//! Issue 1527: git indexes a run's history once. `bundle-validator`, the only writer of the bundle, stores the index of its pack beside it
//! ([`Packed`]), under the SHA-256 of the bundle ([`verified_index_key`]). Whoever downloads the bundle hashes it and takes the index of that
//! name: the bytes are then the ones the validator packed. Without one, or with a damaged one, git indexes the bundle, as it does for any bundle.

use crate::checks::harness_ref;
use crate::error::DeliveryError;
use crate::files::{hex, sha256_file};
use crate::git::{Git, Remote};
use crate::ports::{Blobs, PutMeta};
use harness_protocol::store::s3::verified_bundle_key;
use std::fmt;
use std::fs::File;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use tokio::process::Command;

/// `runs/<run>/deliverable/verified.bundle.<sha256>.idx`: the index of the pack of the verified bundle with that SHA-256.
fn verified_index_key(run_id: &str, bundle_sha256: &str) -> String {
    format!("{}.{bundle_sha256}.idx", verified_bundle_key(run_id))
}

/// Why a verified bundle cannot be delivered.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum BundleProblem {
    Missing {
        uri: String,
    },
    Verify {
        reason: String,
    },
    NoBranch {
        branch: String,
    },
    HeadMismatch {
        branch: String,
        found: String,
        expected: String,
    },
}

impl fmt::Display for BundleProblem {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            BundleProblem::Missing { uri } => write!(f, "no verified bundle at {uri}"),
            BundleProblem::Verify { reason } => {
                write!(f, "the verified bundle does not verify: {reason}")
            }
            BundleProblem::NoBranch { branch } => {
                write!(f, "the verified bundle has no {branch}")
            }
            BundleProblem::HeadMismatch {
                branch,
                found,
                expected,
            } => write!(
                f,
                "the verified bundle holds {found} at {branch}, not {expected}"
            ),
        }
    }
}

/// A verified bundle loaded into `repo`, with the harness branch at the expected head.
#[derive(Clone, Debug)]
pub struct Loaded {
    pub repo: PathBuf,
    pub size_bytes: u64,
}

fn reason(e: DeliveryError) -> String {
    match e {
        DeliveryError::Unavailable(m)
        | DeliveryError::Invalid(m)
        | DeliveryError::Refused(m)
        | DeliveryError::AccessDenied(m)
        | DeliveryError::StillFlagged(m)
        | DeliveryError::Throttled(m) => m,
    }
}

/// The run's verified bundle as downloaded to `<work>/verified.bundle` ([`download_verified`]): the one download a delivery Lambda
/// makes of it (issue 1223), read by `export::delivered_head` and then loaded by [`load_downloaded`].
#[derive(Clone, Debug)]
pub struct Downloaded {
    pub path: PathBuf,
    /// The size of the object; `None` when the bucket holds none at the key.
    pub size_bytes: Option<u64>,
    uri: String,
    /// The index of the bundle's pack, when the bucket holds one for exactly these bytes.
    index: Option<PathBuf>,
}

/// Downloads the run's verified bundle to `<work>/verified.bundle` once. The error is transient (S3); a missing object is
/// `size_bytes: None`, which [`load_downloaded`] refuses as [`BundleProblem::Missing`].
pub async fn download_verified<B: Blobs>(
    blobs: &B,
    bucket: &str,
    work: &Path,
    run_id: &str,
) -> Result<Downloaded, DeliveryError> {
    let path = work.join("verified.bundle");
    let key = verified_bundle_key(run_id);
    let size_bytes = blobs.get_to_file(&key, &path).await?;
    let mut index = None;
    if size_bytes.is_some() {
        let at = work.join("verified.idx");
        let index_key = verified_index_key(run_id, &sha256_file(&path)?.0);
        // No index (S3 answers `AccessDenied` for a missing key to a role that cannot list) costs time and nothing else.
        if matches!(blobs.get_to_file(&index_key, &at).await, Ok(Some(_))) {
            match is_whole(&at).await {
                Ok(true) => index = Some(at),
                whole => eprintln!(
                    "run {run_id}: {index_key} is not taken (whole: {whole:?}): git indexes the bundle again"
                ),
            }
        }
    }
    Ok(Downloaded {
        path,
        size_bytes,
        uri: format!("s3://{bucket}/{key}"),
        index,
    })
}

/// Whether git's `index` ends with the SHA-1 of the bytes before it, as git writes it. Without a `sha1sum` that works no index counts as whole.
async fn is_whole(index: &Path) -> Result<bool, std::io::Error> {
    let bytes = std::fs::read(index)?;
    let Some((body, sum)) = bytes.split_last_chunk::<20>() else {
        return Ok(false);
    };
    let mut file = tempfile::NamedTempFile::new_in(index.parent().unwrap_or(index))?;
    file.write_all(body)?;
    let out = Command::new("sha1sum").arg(file.path()).output().await?;
    if !out.status.success() {
        return Err(std::io::Error::other(format!("sha1sum: {}", out.status)));
    }
    Ok(out.stdout.starts_with(hex(sum).as_bytes()))
}

impl Downloaded {
    /// Puts the bundle's history into the empty bare repository `repo`, with `branch` at `head`: its pack with the validator's index, or
    /// a fetch, in which git reads and hashes every object.
    pub(crate) async fn unpack(
        &self,
        git: &Git,
        repo: &Path,
        branch: &str,
        head: &str,
    ) -> Result<(), DeliveryError> {
        let Some(index) = &self.index else {
            let refspec = format!("+{branch}:{branch}");
            return git
                .fetch(repo, &Remote::local(&self.path), &[refspec.as_str()])
                .await;
        };
        let mut bundle = BufReader::new(File::open(&self.path)?);
        // The pack follows the blank line that ends the header.
        while bundle.read_until(b'\n', &mut Vec::new())? > 1 {}
        let packs = repo.join("objects/pack");
        let mut pack = File::create(packs.join("pack-verified.pack"))?;
        std::io::copy(&mut bundle, &mut pack)?;
        std::fs::copy(index, packs.join("pack-verified.idx"))?;
        git.update_ref(repo, branch, head).await
    }
}

/// A verified bundle that is not published yet: everything the head holds and nothing else, packed once, with the index of the pack.
pub(crate) struct Packed {
    bundle: PathBuf,
    index: PathBuf,
    pub sha256_hex: String,
    pub size_bytes: u64,
}

impl Packed {
    /// Packs what `head` holds in `repo` as the bundle of the run's harness branch, in `work`.
    pub(crate) async fn new(
        git: &Git,
        repo: &Path,
        work: &Path,
        run_id: &str,
        head: &str,
    ) -> Result<Packed, DeliveryError> {
        let branch = harness_ref(run_id)?;
        let sum = git.pack(repo, head, &work.join("packed")).await?;
        let at = |end: &str| work.join(format!("packed-{sum}.{end}"));
        let (pack, bundle) = (at("pack"), at("bundle"));
        write_bundle(&bundle, head, &[branch.as_str()], &pack)?;
        std::fs::remove_file(pack)?;
        let (sha256_hex, size_bytes) = sha256_file(&bundle)?;
        Ok(Packed {
            index: at("idx"),
            bundle,
            sha256_hex,
            size_bytes,
        })
    }

    /// Writes the index and then the run's verified bundle, and answers them as [`download_verified`] would. An index that cannot be
    /// written is logged: the readers do without it.
    pub(crate) async fn publish<B: Blobs>(
        self,
        blobs: &B,
        bucket: &str,
        run_id: &str,
    ) -> Result<Downloaded, DeliveryError> {
        let meta = |sha256_hex| PutMeta {
            content_type: "application/octet-stream",
            sha256_hex,
        };
        let index_key = verified_index_key(run_id, &self.sha256_hex);
        let index_meta = meta(sha256_file(&self.index)?.0);
        if let Err(e) = blobs.put_file(&index_key, &self.index, &index_meta).await {
            eprintln!(
                "bundle-validator: run {run_id}: the index of the verified bundle was not written: {e}"
            );
        }
        let key = verified_bundle_key(run_id);
        blobs
            .put_file(&key, &self.bundle, &meta(self.sha256_hex))
            .await?;
        Ok(Downloaded {
            path: self.bundle,
            size_bytes: Some(self.size_bytes),
            uri: format!("s3://{bucket}/{key}"),
            index: Some(self.index),
        })
    }
}

/// Writes the bundle `out`: the header that names `refs`, all at `head`, and the pack, as `git bundle create` writes them.
fn write_bundle(out: &Path, head: &str, refs: &[&str], pack: &Path) -> Result<(), DeliveryError> {
    let names: String = refs.iter().map(|r| format!("{head} {r}\n")).collect();
    let header = format!("# v2 git bundle\n{names}\n");
    let mut whole = header.as_bytes().chain(File::open(pack)?);
    std::io::copy(&mut whole, &mut File::create(out)?)?;
    Ok(())
}

/// Writes the bundle `out` of `branch`, at `head`, with `HEAD` on it, from a repository that one fetch of that branch or one
/// [`Downloaded::unpack`] filled. One pack with no loose object beside it holds what the branch holds, so it is taken as it is; git unpacks a
/// fetch of fewer than 100 objects, and packs them here.
pub(crate) async fn whole_bundle(
    git: &Git,
    repo: &Path,
    out: &Path,
    branch: &str,
    head: &str,
) -> Result<(), DeliveryError> {
    let mut packs = Vec::new();
    for entry in std::fs::read_dir(repo.join("objects/pack"))? {
        let path = entry?.path();
        if path.extension().is_some_and(|e| e == "pack") {
            packs.push(path);
        }
    }
    // A loose object lies in a folder named by the first two digits of its id.
    let loose =
        std::fs::read_dir(repo.join("objects"))?.any(|e| e.is_ok_and(|e| e.file_name().len() == 2));
    if let ([pack], false) = (&packs[..], loose) {
        return write_bundle(out, head, &["HEAD", branch], pack);
    }
    git.symbolic_head(repo, branch).await?;
    git.bundle_create(repo, out, &["HEAD", branch]).await
}

/// Downloads and verifies the run's verified bundle and loads it into `<work>/repo.git`. The outer
/// error is transient (S3, git missing); the inner one is a property of the bundle.
pub async fn load_verified<B: Blobs>(
    git: &Git,
    blobs: &B,
    bucket: &str,
    work: &Path,
    run_id: &str,
    head_sha: &str,
) -> Result<Result<Loaded, BundleProblem>, DeliveryError> {
    let downloaded = download_verified(blobs, bucket, work, run_id).await?;
    load_downloaded(git, &downloaded, work, run_id, head_sha).await
}

/// [`load_verified`] of a bundle [`download_verified`] downloaded already: verifies it and loads it into `<work>/repo.git`.
pub async fn load_downloaded(
    git: &Git,
    downloaded: &Downloaded,
    work: &Path,
    run_id: &str,
    head_sha: &str,
) -> Result<Result<Loaded, BundleProblem>, DeliveryError> {
    let hr = harness_ref(run_id)?;
    let repo = work.join("repo.git");
    git.init_bare(&repo).await?;
    let bundle = &downloaded.path;
    let Some(size_bytes) = downloaded.size_bytes else {
        return Ok(Err(BundleProblem::Missing {
            uri: downloaded.uri.clone(),
        }));
    };
    if let Err(e) = git.bundle_verify(&repo, bundle).await {
        return Ok(Err(BundleProblem::Verify { reason: reason(e) }));
    }
    let heads = git.bundle_heads(&repo, bundle).await?;
    let branch = hr.as_str().to_string();
    let Some((found, _)) = heads.iter().find(|(_, r)| *r == branch) else {
        return Ok(Err(BundleProblem::NoBranch { branch }));
    };
    if found != head_sha {
        return Ok(Err(BundleProblem::HeadMismatch {
            branch,
            found: found.clone(),
            expected: head_sha.to_string(),
        }));
    }
    downloaded.unpack(git, &repo, &branch, head_sha).await?;
    Ok(Ok(Loaded { repo, size_bytes }))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Issue 1527: a pack is the whole history only when nothing lies beside it.
    #[tokio::test]
    async fn i1527_a_loose_tip_beside_one_pack_is_in_the_bundle() {
        let t = tempfile::tempdir().unwrap();
        let git = Git::new("git", t.path());
        let (repo, out) = (t.path().join("repo.git"), t.path().join("out.bundle"));
        git.init_bare(&repo).await.unwrap();
        let first = git.empty_commit(&repo, "first", 1).await.unwrap();
        let packs = repo.join("objects/pack/pack");
        git.pack(&repo, &first, &packs).await.unwrap();
        let tree = crate::git::EMPTY_TREE;
        let tip = git.commit_tree(&repo, tree, Some(&first), "tip", 2);
        let tip = tip.await.unwrap();
        let main = "refs/heads/main";
        git.update_ref(&repo, main, &tip).await.unwrap();
        whole_bundle(&git, &repo, &out, main, &tip).await.unwrap();
        let clone = std::process::Command::new("git")
            .args(["clone", "-q", "out.bundle", "clone"])
            .current_dir(t.path())
            .output()
            .unwrap();
        assert!(clone.status.success(), "{clone:?}");
        let head = git.rev_parse(&t.path().join("clone"), "HEAD").await;
        assert_eq!(head.unwrap(), Some(tip));
    }

    /// Issue 1395 part two, the diff coverage of the reason of a bundle that does not verify: whatever the kind of the error, the problem
    /// says the error's own words, never the kind's prefix (`invalid input: `, `throttled: `, ...).
    #[test]
    fn d1395bfixfixfix_cov_a_bundle_that_does_not_verify_says_the_errors_words_whatever_its_kind() {
        let said = "git bundle: error: the bundle is cut short";
        for e in [
            DeliveryError::Unavailable(said.into()),
            DeliveryError::Invalid(said.into()),
            DeliveryError::Refused(said.into()),
            DeliveryError::AccessDenied(said.into()),
            DeliveryError::StillFlagged(said.into()),
            DeliveryError::Throttled(said.into()),
        ] {
            let kind = e.error_type();
            assert_eq!(
                BundleProblem::Verify { reason: reason(e) }.to_string(),
                format!("the verified bundle does not verify: {said}"),
                "{kind}"
            );
        }
    }
}
