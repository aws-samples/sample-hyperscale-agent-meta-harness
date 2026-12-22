//! Issue 1406: the end of a session is stored when the root volume refuses writes and the checkout's mount takes them.
//!
//! A run on a microVM filled its root volume during a turn: the disk stop of issue 1375 ended the run without a question, and the end
//! sequence could write neither the bundle nor `summary.json` under agentd's data directory on that volume. turn-complete went out
//! without the records of those files, so the run ended `stalled` with `no_end_record`, and the disk stop's label and the notice that
//! names `ham continue` never reached the run record.
//!
//! A test cannot mount a file system, so it makes the run's own folder on the root volume (`agent_data`) refuse in two real ways, from
//! the moment the first prompt goes out. In the first, the folder loses its write bit: the kernel refuses every new file there
//! (`Permission denied`, os error 13), as a full root volume refuses every new block. In the second, a link to `/dev/full` stands where
//! each end file goes: the kernel answers every write of it with `No space left on device` (os error 28), the errno of the live run.
//! The checkout's mount takes every write in both.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::BoxFuture;
use agentd::direct::Deps;
use agentd::direct::hooks::{DirectHook, FirstPromptAsk, Hooks};
use direct_support::{Direct, Opts, RUN, sha};
use harness_protocol::direct::{DirectOutcome, DirectSummary, s3 as keys};
use std::os::unix::fs::PermissionsExt as _;
use std::path::PathBuf;
use std::sync::Arc;

/// Whether this test runs as root, and so is skipped: as root a mode of 0o500 refuses nothing, and git's lock follows a link to
/// `/dev/full` and renames a file over the device. The check of `direct_tools_rg.rs`; a test calls it first, before it makes any link.
fn skipped_as_root(why: &str) -> bool {
    use std::os::unix::fs::MetadataExt as _;
    let root = std::fs::metadata("/proc/self")
        .map(|m| m.uid())
        .unwrap_or(1)
        == 0;
    if root {
        eprintln!("SKIPPED: running as root, {why}");
    }
    root
}

/// The bound of the RootFull test's run: the rig's own wait for a result (`Direct::wait_result_every`: the run's time limit and 90 s). A
/// bound of that one test, so a run that hashes `/dev/full` without end fails with an assertion; no limit of the product.
const ROOT_FULL_BOUND_EXTRA_S: u64 = 90;

/// A module that takes the write bit off the run's folder on the root volume when the first prompt goes out: from then on no new
/// file can be made there, as on a root volume with no room. The folders below it that exist keep theirs.
struct RootRefuses {
    agent_data: PathBuf,
}

/// A module that puts a link to `/dev/full` where the end files of the session go on the root volume, when the first prompt goes out:
/// every write of such a file answers `No space left on device` (os error 28), as on a full root volume, and the folder stays writable.
struct RootFull {
    agent_data: PathBuf,
}

impl DirectHook for RootFull {
    fn name(&self) -> &'static str {
        "root-full"
    }

    fn on_first_prompt<'a>(
        &'a self,
        _ask: &'a FirstPromptAsk<'a>,
    ) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            let turn = self.agent_data.join("turns/1");
            std::fs::create_dir_all(&turn).unwrap();
            for name in ["summary.json", "bundle"] {
                std::os::unix::fs::symlink("/dev/full", turn.join(name)).unwrap();
            }
            None
        })
    }
}

impl DirectHook for RootRefuses {
    fn name(&self) -> &'static str {
        "root-refuses"
    }

    fn on_first_prompt<'a>(
        &'a self,
        _ask: &'a FirstPromptAsk<'a>,
    ) -> BoxFuture<'a, Option<String>> {
        Box::pin(async move {
            std::fs::set_permissions(&self.agent_data, std::fs::Permissions::from_mode(0o500))
                .unwrap();
            None
        })
    }
}

/// The issue's case on a real disk: the engine answers -32603 while the run's folder on the root volume refuses writes and the root
/// volume is below its low mark, which is a disk stop that takes no prompt (issue 1375). The stored summary carries the disk label and
/// the notice that names `ham continue`, the bundle is stored, and turn-complete carries the records of both. On the base the summary
/// is not written and turn-complete carries no record of it.
#[tokio::test(flavor = "multi_thread")]
async fn i1406_a_disk_stop_whose_root_folder_refuses_new_files_still_stores_its_summary_and_bundle()
{
    if skipped_as_root("a mode of 0o500 refuses no write") {
        return;
    }
    let d = Direct::start(Opts {
        scenario: "rpc_error",
        // The low mark far above any real disk: the root volume counts as short, so a refused test write there is a stop that takes
        // no prompt.
        edit_cfg: Some(Box::new(|c| {
            c.direct.disk_low_mb = agentd::direct::disk::MAX_MB;
        })),
        ..Opts::default()
    })
    .await;
    let agent_data = d.agent_data();
    let hooks = Hooks::new(vec![Arc::new(RootRefuses {
        agent_data: agent_data.clone(),
    }) as Arc<dyn DirectHook>]);
    let deps = Deps {
        hooks: Some(hooks),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    // The folder takes files again, so the scratch folder can be cleared.
    std::fs::set_permissions(&agent_data, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        !agent_data.join("turns/1/summary.json").exists(),
        "TRIGGER PRESENT is not shown: summary.json was written on the root volume"
    );
    let complete = d.aws.complete();
    assert_eq!(complete.len(), 1);
    let pins = complete[0].output_pins.clone().unwrap_or_default();
    let stored_summary = d.aws.get(&keys::summary_key(RUN));
    assert!(
        pins.summary.is_some() && stored_summary.is_some(),
        "turn-complete carries no record of summary.json and the bucket holds none: {:?}\n{:?}",
        complete[0],
        d.log.lines()
    );
    let stored_summary = stored_summary.unwrap();
    assert_eq!(pins.summary.as_ref().unwrap().sha256, sha(&stored_summary));
    let s: DirectSummary = serde_json::from_slice(&stored_summary).unwrap();
    s.validate().unwrap();
    assert_eq!(s.outcome, DirectOutcome::StoppedOther, "{s:?}");
    assert!(
        s.label.starts_with(
            "Cline stopped: the harness ended the run (the session disk is read-only or full, workspace "
        ),
        "{}",
        s.label
    );
    let detail = s.detail.as_deref().unwrap_or_default();
    assert!(
        detail.contains("`ham continue`"),
        "the notice that names `ham continue` is not in the stored summary: {detail}"
    );
    let stored_bundle = d
        .aws
        .get(&keys::bundle_key(RUN))
        .expect("the bundle is in the bucket");
    assert_eq!(
        pins.bundle.as_ref().expect("a record of the bundle").sha256,
        sha(&stored_bundle)
    );
    assert!(stored_bundle.starts_with(b"# v2 git bundle"));
    assert!(
        s.git.bundle_uri.is_some() && s.git.head_sha.is_some(),
        "{:?}",
        s.git
    );
    // One create-only put of each, as with room, and nothing replaced.
    assert_eq!(d.aws.put_attempts(&keys::summary_key(RUN)), 1);
    assert_eq!(d.aws.put_attempts(&keys::bundle_key(RUN)), 1);
    assert_eq!(d.aws.head_attempts(&keys::summary_key(RUN)), 0);
    // Each end file that the root volume refused is named once in the log with its path, and no bundle is left on the checkout's mount.
    let lines = d.log.lines();
    for (what, path) in [
        ("summary", agent_data.join("turns/1/summary.json")),
        ("bundle", agent_data.join("turns/1/bundle")),
    ] {
        let named: Vec<&String> = lines
            .iter()
            .filter(|l| l.starts_with(&format!("direct turn {what} not written: ")))
            .collect();
        assert_eq!(named.len(), 1, "{what}: {lines:?}");
        assert!(
            named[0].contains(&path.display().to_string()),
            "{what}: {}",
            named[0]
        );
    }
    assert!(
        !checkout_bundle(&d).exists(),
        "the bundle on the checkout's mount is removed once it is stored"
    );
}

/// The folder of the run on the checkout's mount that agentd makes and the engine's user cannot write (`<workspace root>/<run>`), and
/// the bundle of a session's end there when the root volume refuses it.
fn checkout_bundle(d: &Direct) -> PathBuf {
    d.app.cfg.workspace_root.join(RUN).join("end.bundle")
}

/// A module that gives the root folder its write bit back at the start of the end sequence: the root volume had room again by then.
struct RoomAgain {
    agent_data: PathBuf,
}

impl DirectHook for RoomAgain {
    fn name(&self) -> &'static str {
        "room-again"
    }

    fn on_shutdown<'a>(
        &'a self,
        _end: &'a agentd::direct::hooks::Shutdown<'a>,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            std::fs::set_permissions(&self.agent_data, std::fs::Permissions::from_mode(0o700))
                .unwrap();
        })
    }
}

/// The run of the first test: the same stop, with `more` modules after the one that takes the root folder's write bit away.
async fn disk_stop_run(d: &Direct, more: Vec<Arc<dyn DirectHook>>) {
    let agent_data = d.agent_data();
    let mut hooks: Vec<Arc<dyn DirectHook>> = vec![Arc::new(RootRefuses {
        agent_data: agent_data.clone(),
    })];
    hooks.extend(more);
    let deps = Deps {
        hooks: Some(Hooks::new(hooks)),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    std::fs::set_permissions(&agent_data, std::fs::Permissions::from_mode(0o700)).unwrap();
}

fn disk_stop_opts() -> Opts {
    Opts {
        scenario: "rpc_error",
        edit_cfg: Some(Box::new(|c| {
            c.direct.disk_low_mb = agentd::direct::disk::MAX_MB;
        })),
        ..Opts::default()
    }
}

/// The same stop, and the root volume has room again when the end sequence begins: the end writes its files on the root volume and
/// stores them with one create-only put each, as on the base; nothing goes to the checkout's mount and the log names no refused end
/// file. The stored summary names `ham continue`, as the notice of the stop does.
#[tokio::test(flavor = "multi_thread")]
async fn i1406_with_room_again_at_the_end_the_files_and_puts_are_those_of_the_base() {
    if skipped_as_root("a mode of 0o500 refuses no write") {
        return;
    }
    let d = Direct::start(disk_stop_opts()).await;
    let agent_data = d.agent_data();
    disk_stop_run(
        &d,
        vec![Arc::new(RoomAgain {
            agent_data: agent_data.clone(),
        })],
    )
    .await;
    let stored_summary = d
        .aws
        .get(&keys::summary_key(RUN))
        .expect("summary.json in the bucket");
    assert_eq!(
        std::fs::read(agent_data.join("turns/1/summary.json")).unwrap(),
        stored_summary,
        "the summary is the file on the root volume"
    );
    assert_eq!(
        std::fs::read(agent_data.join("turns/1/bundle")).unwrap(),
        d.aws.get(&keys::bundle_key(RUN)).unwrap(),
        "the bundle is the file on the root volume"
    );
    assert_eq!(d.aws.put_attempts(&keys::summary_key(RUN)), 1);
    assert_eq!(d.aws.put_attempts(&keys::bundle_key(RUN)), 1);
    assert_eq!(d.aws.head_attempts(&keys::summary_key(RUN)), 0);
    assert_eq!(d.aws.head_attempts(&keys::bundle_key(RUN)), 0);
    assert!(!checkout_bundle(&d).exists());
    let lines = d.log.lines();
    assert!(
        !lines.iter().any(|l| l.contains(" not written: ")),
        "{lines:?}"
    );
    let pins = d.aws.complete()[0].output_pins.clone().unwrap();
    assert_eq!(pins.summary.unwrap().sha256, sha(&stored_summary));
    let s: DirectSummary = serde_json::from_slice(&stored_summary).unwrap();
    assert!(
        s.label.starts_with(
            "Cline stopped: the harness ended the run (the session disk is read-only or full"
        ),
        "{}",
        s.label
    );
    let detail = s.detail.as_deref().unwrap_or_default();
    assert!(detail.contains("`ham continue`"), "{detail}");
    assert!(!detail.contains("ham say"), "{detail}");
}

/// A summary key that already holds another writer's object, while the root volume refuses writes: the summary that comes from memory
/// takes the base's conflict path. One create-only put is refused (no HEAD), the conflict is recorded once, and agentd's own summary,
/// reclassified as the conflict, is written over the foreign one; turn-complete carries the record of that write.
#[tokio::test(flavor = "multi_thread")]
async fn i1406_a_foreign_summary_object_takes_the_conflict_path_when_the_summary_comes_from_memory()
{
    if skipped_as_root("a mode of 0o500 refuses no write") {
        return;
    }
    let d = Direct::start(disk_stop_opts()).await;
    let forged = b"{\"forged\":true}".to_vec();
    d.aws.put(&keys::summary_key(RUN), forged.clone());
    disk_stop_run(&d, Vec::new()).await;
    assert!(
        !d.agent_data().join("turns/1/summary.json").exists(),
        "TRIGGER PRESENT is not shown: summary.json was written on the root volume"
    );
    assert_eq!(
        d.aws.put_attempts(&keys::summary_key(RUN)),
        2,
        "one refused create-only put, then the replacing put: {:?}",
        d.log.lines()
    );
    assert_eq!(d.aws.head_attempts(&keys::summary_key(RUN)), 0);
    let stored = d.aws.get(&keys::summary_key(RUN)).unwrap();
    assert_ne!(stored, forged);
    let own: DirectSummary = serde_json::from_slice(&stored).unwrap();
    own.validate().unwrap();
    assert_eq!(own.run_id, RUN);
    assert_eq!(own.outcome, DirectOutcome::StoppedOther, "{own:?}");
    assert!(own.label.contains("turns/1/summary.json"), "{}", own.label);
    let conflicts = d.aws.progress("upload-conflict");
    assert_eq!(conflicts.len(), 1, "{conflicts:?}");
    assert_eq!(conflicts[0].1["object"], "turns/1/summary.json");
    assert!(
        d.log
            .lines()
            .iter()
            .any(|l| l.starts_with("direct turn summary replaced:")),
        "{:?}",
        d.log.lines()
    );
    let complete = d.aws.complete();
    assert_eq!(complete.len(), 1);
    let pin = complete[0]
        .output_pins
        .clone()
        .and_then(|p| p.summary)
        .expect("a record of the summary that replaced the foreign one");
    assert_eq!(pin.sha256, sha(&stored));
    let error = complete[0].error.as_deref().unwrap_or_default();
    assert!(
        error.contains("already existed") && error.contains("summary.json"),
        "{error}"
    );
}

/// The words of the stop: a disk stop that takes no prompt (issue 1375) carries the end of its notice, which names `ham continue`, in
/// its detail, which the stored summary and the run record read. A stop that a message can still help keeps the detail it had.
#[test]
fn i1406_the_detail_of_a_stop_with_no_root_room_names_ham_continue() {
    use agentd::direct::disk::{Limits, Reading, Signal};
    let no_room = Limits::default()
        .full_with(
            &Reading {
                root_free_mb: Some(0),
                workspace_used_mb: Some(245),
                workspace_partial: false,
                writable: None,
            },
            Some(Signal::ReadOnly),
        )
        .unwrap();
    assert!(no_room.takes_no_prompt());
    let detail = no_room.detail();
    assert!(
        detail.starts_with(
            "The harness ended the run: the session disk is read-only or full, workspace 245 MiB against a stop mark of 960 MiB, root 0 MiB free."
        ),
        "{detail}"
    );
    assert!(detail.contains("`ham continue`"), "{detail}");
    assert!(!detail.contains("ham say"), "{detail}");
    assert_eq!(harness_protocol::direct::banned_claim_word(&detail), None);
    assert!(detail.chars().count() <= harness_protocol::direct::MAX_DIRECT_DETAIL_CHARS);
    let with_room = Limits::default()
        .full(&Reading {
            root_free_mb: Some(2400),
            workspace_used_mb: Some(975),
            workspace_partial: false,
            writable: None,
        })
        .unwrap();
    assert!(!with_room.takes_no_prompt());
    assert!(
        with_room
            .detail()
            .ends_with("More prompts would fail the same way until space is freed."),
        "{}",
        with_room.detail()
    );
}

/// The errno of the live run: the end files of the session meet `No space left on device` (os error 28) on the root volume and the
/// folder itself still takes the rest. The summary and the bundle are stored from outside the root volume with their records in
/// turn-complete, the log names each refused end file once with its path (the summary's line with the errno), and the end that was not
/// a done keeps its disk label.
///
/// The run is bounded (`tokio::time::timeout`, the rig's own wait for a result) on a runtime of the test's own: a regression that uploads
/// the summary from its path on the root volume hashes `/dev/full` without end on a blocking thread, which a `#[tokio::test]` runtime
/// would wait for when it is dropped. The bound fires, the runtime is left with `shutdown_background()` and the test fails by name.
#[test]
fn i1406_end_files_that_answer_no_space_left_on_device_are_stored_from_outside_the_root_volume() {
    if skipped_as_root("git's lock would rename a file over /dev/full") {
        return;
    }
    let rt = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    // The body runs in this block, so the bound and its failure are this test's own: `Err` with the bound when the run did not end.
    let ran: Result<(), std::time::Duration> = rt.block_on(async {
        let d = Direct::start(disk_stop_opts()).await;
        let agent_data = d.agent_data();
        let hooks: Vec<Arc<dyn DirectHook>> = vec![Arc::new(RootFull {
            agent_data: agent_data.clone(),
        })];
        let deps = Deps {
            hooks: Some(Hooks::new(hooks)),
            ..Deps::default()
        };
        // The low mark far above any real disk and the engine's -32603 are the stop; the links make the end files refuse.
        let bound =
            std::time::Duration::from_secs(u64::from(d.req.timeout_s) + ROOT_FULL_BOUND_EXTRA_S);
        if tokio::time::timeout(
            bound,
            agentd::direct::run_with(&d.app, d.req.clone(), &deps),
        )
        .await
        .is_err()
        {
            return Err(bound);
        }
        let complete = d.aws.complete();
        assert_eq!(complete.len(), 1);
        let pins = complete[0].output_pins.clone().unwrap_or_default();
        let summary = d.aws.get(&keys::summary_key(RUN));
        let bundle = d.aws.get(&keys::bundle_key(RUN));
        assert!(
            pins.summary.is_some()
                && pins.bundle.is_some()
                && summary.is_some()
                && bundle.is_some(),
            "turn-complete carries no record of the end files: {:?}\n{:?}",
            complete[0],
            d.log.lines()
        );
        assert_eq!(pins.summary.unwrap().sha256, sha(&summary.clone().unwrap()));
        assert_eq!(pins.bundle.unwrap().sha256, sha(&bundle.unwrap()));
        let s: DirectSummary = serde_json::from_slice(&summary.unwrap()).unwrap();
        s.validate().unwrap();
        assert_eq!(s.outcome, DirectOutcome::StoppedOther, "{s:?}");
        assert!(
            s.label
                .starts_with("Cline stopped: the harness ended the run (the session disk is "),
            "{}",
            s.label
        );
        let lines = d.log.lines();
        for (what, name) in [("summary", "summary.json"), ("bundle", "bundle")] {
            let named: Vec<&String> = lines
                .iter()
                .filter(|l| l.starts_with(&format!("direct turn {what} not written: ")))
                .collect();
            assert_eq!(named.len(), 1, "{what}: {lines:?}");
            let path = agent_data.join("turns/1").join(name);
            assert!(
                named[0].contains(&path.display().to_string()),
                "{what}: {}",
                named[0]
            );
        }
        // The summary is written by agentd itself and meets the errno of the device. git takes the lock of the bundle through the link
        // (`/dev/full.lock`), so the bundle's line carries git's own words, not this errno.
        assert!(
            lines
                .iter()
                .any(|l| l.starts_with("direct turn summary not written: ")
                    && l.contains("os error 28")),
            "{lines:?}"
        );
        assert!(!checkout_bundle(&d).exists());
        Ok(())
    });
    if let Err(bound) = ran {
        rt.shutdown_background();
        panic!(
            "the run did not end within {bound:?}: the summary was uploaded from its path on the root volume, a link to /dev/full that reads without end"
        );
    }
}

/// The bundle of the end alone is refused on the root volume, and the checkout's mount takes it: the bundle comes from there with one
/// create-only put and its record, and the one under agentd's own folder on the checkout's mount is removed once it is stored. A link
/// that the engine's user could plant there is never written through: the run's folder on that mount is agentd's own.
#[tokio::test(flavor = "multi_thread")]
async fn i1406_a_bundle_refused_on_the_root_volume_goes_through_the_checkouts_mount_and_is_removed()
{
    if skipped_as_root("git's lock would rename a file over /dev/full") {
        return;
    }
    let d = Direct::start(Opts::default()).await;
    let turn = d.agent_data().join("turns/1");
    std::fs::create_dir_all(&turn).unwrap();
    std::os::unix::fs::symlink("/dev/full", turn.join("bundle")).unwrap();
    let (_, resp) = d.invoke().await;
    d.wait_healthy().await;
    let bundle = d
        .aws
        .get(&keys::bundle_key(RUN))
        .expect("the bundle is in the bucket");
    assert!(bundle.starts_with(b"# v2 git bundle"));
    assert!(resp.bundle_uri.is_some(), "{resp:?}");
    assert_eq!(d.aws.put_attempts(&keys::bundle_key(RUN)), 1);
    let complete = d.aws.complete();
    let pin = complete[0]
        .output_pins
        .clone()
        .and_then(|p| p.bundle)
        .expect("a record of the bundle");
    assert_eq!(pin.sha256, sha(&bundle));
    assert!(!checkout_bundle(&d).exists());
    // The summary had room: it is the file on the root volume, as on the base.
    assert_eq!(
        std::fs::read(turn.join("summary.json")).unwrap(),
        d.aws.get(&keys::summary_key(RUN)).unwrap()
    );
}

// ---- the pieces of `direct::end_files` --------------------------------------------------------------------------------------------------

/// The errnos of a storage that refuses a file are a refusal; a name that stands for something else is not, and the end goes on as
/// before.
#[test]
fn i1406_only_a_refusal_of_the_storage_leaves_the_root_volume() {
    use agentd::direct::end_files::refused_by_storage;
    // Issue 1428: an I/O error of the device (EIO) is a refusal of the storage too; agentd's own write of an end file then takes
    // issue 1406's ways around the root volume.
    for errno in [
        libc::ENOSPC,
        libc::EDQUOT,
        libc::EROFS,
        libc::EACCES,
        libc::EPERM,
        libc::EIO,
    ] {
        assert!(
            refused_by_storage(&std::io::Error::from_raw_os_error(errno)),
            "{errno}"
        );
    }
    for errno in [libc::EISDIR, libc::ENOTDIR, libc::ENOENT] {
        assert!(
            !refused_by_storage(&std::io::Error::from_raw_os_error(errno)),
            "{errno}"
        );
    }
    assert!(!refused_by_storage(&std::io::Error::other("no errno")));
}

/// A summary whose file the storage takes is that file; one it refuses is held in memory with the same bytes and the refusal beside it;
/// a name that is a folder is the error it always was. A rewrite replaces the bytes in either place.
#[test]
fn i1406_a_summary_file_is_the_disk_or_memory_and_a_rewrite_replaces_its_bytes() {
    use agentd::direct::end_files::SummaryFile;
    let dir = common::scratch("i1406-summary-file");
    // The storage takes it.
    let path = dir.join("turns/1/summary.json");
    let (mut on_disk, refused) = SummaryFile::write(&path, b"{\"a\":1}").unwrap();
    assert!(refused.is_none());
    assert!(matches!(on_disk, SummaryFile::Disk(_)));
    assert_eq!(on_disk.path(), path);
    on_disk.rewrite(b"{\"b\":2}").unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), b"{\"b\":2}");
    // A file that is gone under its folder cannot be written again: the error names the path.
    std::fs::remove_file(&path).unwrap();
    std::fs::create_dir(&path).unwrap();
    let e = on_disk.rewrite(b"x").unwrap_err();
    assert!(e.contains(&path.display().to_string()), "{e}");
    // The storage refuses it (os error 28): memory holds the same bytes, and a rewrite there holds the new ones.
    let full = dir.join("full");
    std::fs::create_dir_all(&full).unwrap();
    let link = full.join("summary.json");
    std::os::unix::fs::symlink("/dev/full", &link).unwrap();
    let (mut in_memory, refused) = SummaryFile::write(&link, b"{\"c\":3}").unwrap();
    assert_eq!(refused.and_then(|e| e.raw_os_error()), Some(libc::ENOSPC));
    assert!(matches!(in_memory, SummaryFile::Memory(_)));
    assert!(in_memory.path().starts_with("/proc/self/fd/"));
    assert_eq!(std::fs::read(in_memory.path()).unwrap(), b"{\"c\":3}");
    in_memory.rewrite(b"{\"d\":4}").unwrap();
    assert_eq!(std::fs::read(in_memory.path()).unwrap(), b"{\"d\":4}");
    // A name that is a folder is no refusal of the storage.
    let folder = dir.join("folder/summary.json");
    std::fs::create_dir_all(&folder).unwrap();
    let e = SummaryFile::write(&folder, b"x").unwrap_err();
    assert_eq!(e.raw_os_error(), Some(libc::EISDIR));
}

/// The bundle of the end on the checkout's mount is the run's own folder there, beside the engine's folder and outside it.
#[test]
fn i1406_the_bundle_on_the_checkouts_mount_is_in_the_runs_own_folder() {
    use agentd::direct::end_files::{CHECKOUT_BUNDLE, checkout_bundle};
    let root = std::path::Path::new("/mnt/workspace");
    let p = checkout_bundle(root, RUN);
    assert_eq!(p, root.join(RUN).join(CHECKOUT_BUNDLE));
    assert!(!p.starts_with(root.join(RUN).join("direct")));
}

/// A bundle that is gone from the checkout's mount when the end removes it (the engine cannot reach that folder, so a test takes it):
/// the log says once that it was not removed, with its path, and the run's end is as it was.
#[tokio::test(flavor = "multi_thread")]
async fn i1406_a_checkout_bundle_that_cannot_be_removed_is_named_in_the_log() {
    if skipped_as_root("git's lock would rename a file over /dev/full") {
        return;
    }
    let d = Direct::start(Opts::default()).await;
    let turn = d.agent_data().join("turns/1");
    std::fs::create_dir_all(&turn).unwrap();
    std::os::unix::fs::symlink("/dev/full", turn.join("bundle")).unwrap();
    let hooks: Vec<Arc<dyn DirectHook>> = vec![Arc::new(TakeCheckoutBundle {
        file: checkout_bundle(&d),
    })];
    let deps = Deps {
        hooks: Some(Hooks::new(hooks)),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    assert!(d.aws.get(&keys::bundle_key(RUN)).is_some());
    let lines = d.log.lines();
    let named: Vec<&String> = lines
        .iter()
        .filter(|l| l.starts_with("direct turn bundle on the checkout's mount not removed: "))
        .collect();
    assert_eq!(named.len(), 1, "{lines:?}");
    assert!(
        named[0].contains(&checkout_bundle(&d).display().to_string()),
        "{}",
        named[0]
    );
}

/// A module that takes the bundle of the end off the checkout's mount once it is stored (its report step runs before the end removes it).
struct TakeCheckoutBundle {
    file: PathBuf,
}

impl DirectHook for TakeCheckoutBundle {
    fn name(&self) -> &'static str {
        "take-checkout-bundle"
    }

    fn on_report<'a>(
        &'a self,
        _report: &'a agentd::direct::hooks::Report<'a>,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            std::fs::remove_file(&self.file).unwrap();
        })
    }
}

/// A module of the report step that reads the bundle it is given, as the clean-checkout report clones it.
struct ReadsReportBundle {
    seen: std::sync::Mutex<Option<(PathBuf, Vec<u8>)>>,
}

impl DirectHook for ReadsReportBundle {
    fn name(&self) -> &'static str {
        "reads-report-bundle"
    }

    fn on_report<'a>(&'a self, report: &'a agentd::direct::hooks::Report<'a>) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            // At most a MiB more than any bundle of the test: the link of the root volume to `/dev/full` reads zeros without end.
            let mut bytes = Vec::new();
            if let Ok(file) = std::fs::File::open(report.bundle) {
                use std::io::Read as _;
                let _ = file.take(1 << 20).read_to_end(&mut bytes);
            }
            *self.seen.lock().unwrap() = Some((report.bundle.to_path_buf(), bytes));
        })
    }
}

/// The report step reads the bundle the end stored: with the root volume refusing it, that is the one on the checkout's mount, whose
/// bytes are the stored object's. A path on the root volume would hand the report the device that refused it.
#[tokio::test(flavor = "multi_thread")]
async fn i1406_the_report_step_reads_the_bundle_the_end_stored_on_the_checkouts_mount() {
    if skipped_as_root("git's lock would rename a file over /dev/full") {
        return;
    }
    let d = Direct::start(Opts::default()).await;
    let turn = d.agent_data().join("turns/1");
    std::fs::create_dir_all(&turn).unwrap();
    std::os::unix::fs::symlink("/dev/full", turn.join("bundle")).unwrap();
    let reader = Arc::new(ReadsReportBundle {
        seen: std::sync::Mutex::new(None),
    });
    let deps = Deps {
        hooks: Some(Hooks::new(vec![reader.clone() as Arc<dyn DirectHook>])),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    let stored = d
        .aws
        .get(&keys::bundle_key(RUN))
        .expect("the bundle is in the bucket");
    let (path, bytes) = reader
        .seen
        .lock()
        .unwrap()
        .clone()
        .expect("the report step ran");
    assert_eq!(path, checkout_bundle(&d));
    assert_eq!(bytes, stored, "the report read the bundle that was stored");
    assert!(
        !checkout_bundle(&d).exists(),
        "removed after the report step"
    );
}

/// A summary that comes from memory whose first create-only put stored the object and lost its answer: the retry is refused (412) and
/// the HEAD that follows finds the checksum agentd sent, so the object counts as agentd's own, as on the base: no conflict, one HEAD,
/// and turn-complete carries the record of the stored bytes.
#[tokio::test(flavor = "multi_thread")]
async fn i1406_a_summary_from_memory_whose_answer_was_lost_counts_as_stored_after_one_head() {
    if skipped_as_root("a mode of 0o500 refuses no write") {
        return;
    }
    let d = Direct::start(disk_stop_opts()).await;
    d.aws.fail_puts_after_store(
        &keys::summary_key(RUN),
        1,
        direct_support::PutFailure::Status500,
    );
    disk_stop_run(&d, Vec::new()).await;
    assert!(
        !d.agent_data().join("turns/1/summary.json").exists(),
        "TRIGGER PRESENT is not shown: summary.json was written on the root volume"
    );
    assert_eq!(d.aws.put_attempts(&keys::summary_key(RUN)), 2);
    assert_eq!(d.aws.head_attempts(&keys::summary_key(RUN)), 1);
    assert!(d.aws.progress("upload-conflict").is_empty());
    let stored = d.aws.get(&keys::summary_key(RUN)).unwrap();
    let pin = d.aws.complete()[0]
        .output_pins
        .clone()
        .and_then(|p| p.summary)
        .expect("a record of the summary");
    assert_eq!(pin.sha256, sha(&stored));
}

// ---- the hygiene of this file's own tests ------------------------------------------------------------------------------------------------

/// This file, as the two tests below read it.
const SOURCE: &str = include_str!("i1406_end_record_on_full_root.rs");

/// The tests of this file: (the attribute line, the name, the body between the line of the opening brace and the closing brace at column 0).
fn tests_of_this_file() -> Vec<(String, String, String)> {
    let lines: Vec<&str> = SOURCE.lines().collect();
    let mut out = Vec::new();
    for (i, line) in lines.iter().enumerate() {
        if !(line.starts_with("#[test]") || line.starts_with("#[tokio::test")) {
            continue;
        }
        let Some(at) = lines[i + 1..].iter().position(|l| l.contains("fn i1406_")) else {
            continue;
        };
        let sig = i + 1 + at;
        let name = lines[sig]
            .split("fn ")
            .nth(1)
            .and_then(|rest| rest.split('(').next())
            .unwrap()
            .trim()
            .to_string();
        let open = sig
            + lines[sig..]
                .iter()
                .position(|l| l.trim_end().ends_with('{'))
                .unwrap();
        let close = open + lines[open..].iter().position(|l| *l == "}").unwrap();
        out.push((line.to_string(), name, lines[open + 1..close].join("\n")));
    }
    out
}

/// The two tests of this section, which name the marks they look for and are no such test themselves.
const HYGIENE_TESTS: [&str; 2] = [
    "i1406_the_tests_that_link_dev_full_where_git_writes_or_take_a_write_bit_skip_as_root_first",
    "i1406_the_root_full_test_bounds_its_wait_and_names_the_defect",
];

/// As root a mode of 0o500 refuses nothing, and git's lock follows a link to `/dev/full` and renames a file over the device. So every
/// test that puts such a link where git writes the bundle (directly or through `RootFull`), or takes the write bit of the run's folder
/// (`RootRefuses`, `disk_stop_run`, mode 0o500), skips as root as its first statement, before it makes any link.
#[test]
fn i1406_the_tests_that_link_dev_full_where_git_writes_or_take_a_write_bit_skip_as_root_first() {
    let marks = [
        "symlink(\"/dev/full\", turn.join(\"bundle\"))",
        "RootFull {",
        "RootRefuses {",
        "disk_stop_run(",
        "0o500",
    ];
    let tests = tests_of_this_file();
    let needs: Vec<&(String, String, String)> = tests
        .iter()
        .filter(|(_, name, body)| {
            !HYGIENE_TESTS.contains(&name.as_str()) && marks.iter().any(|m| body.contains(m))
        })
        .collect();
    let names: Vec<&str> = needs.iter().map(|(_, name, _)| name.as_str()).collect();
    for expected in [
        "i1406_a_disk_stop_whose_root_folder_refuses_new_files_still_stores_its_summary_and_bundle",
        "i1406_with_room_again_at_the_end_the_files_and_puts_are_those_of_the_base",
        "i1406_a_foreign_summary_object_takes_the_conflict_path_when_the_summary_comes_from_memory",
        "i1406_end_files_that_answer_no_space_left_on_device_are_stored_from_outside_the_root_volume",
        "i1406_a_bundle_refused_on_the_root_volume_goes_through_the_checkouts_mount_and_is_removed",
        "i1406_a_checkout_bundle_that_cannot_be_removed_is_named_in_the_log",
        "i1406_the_report_step_reads_the_bundle_the_end_stored_on_the_checkouts_mount",
        "i1406_a_summary_from_memory_whose_answer_was_lost_counts_as_stored_after_one_head",
    ] {
        assert!(
            names.contains(&expected),
            "{expected} is not found: {names:?}"
        );
    }
    let unguarded: Vec<&str> = needs
        .iter()
        .filter(|(_, _, body)| {
            !body
                .lines()
                .map(str::trim)
                .find(|l| !l.is_empty())
                .is_some_and(|first| first.starts_with("if skipped_as_root("))
        })
        .map(|(_, name, _)| name.as_str())
        .collect();
    assert!(
        unguarded.is_empty(),
        "these tests do not skip as root before they link /dev/full or take a write bit: {unguarded:?}"
    );
}

/// A regression that uploads the summary from its path on the root volume again would hash `/dev/full` without end. The RootFull test
/// bounds its run with `tokio::time::timeout` on a runtime of its own that it leaves with `shutdown_background()` (a `#[tokio::test]`
/// runtime waits for its blocking threads when it is dropped, so the endless read would hold the test there), and fails with an assertion
/// that names the defect.
#[test]
fn i1406_the_root_full_test_bounds_its_wait_and_names_the_defect() {
    let tests = tests_of_this_file();
    let (attribute, _, body) = tests
        .iter()
        .find(|(_, name, _)| {
            name == "i1406_end_files_that_answer_no_space_left_on_device_are_stored_from_outside_the_root_volume"
        })
        .expect("the RootFull test");
    assert_eq!(
        attribute, "#[test]",
        "the RootFull test runs on a #[tokio::test] runtime, which waits for an endless read of /dev/full when it is dropped"
    );
    for part in [
        "tokio::time::timeout(",
        "shutdown_background()",
        "the summary was uploaded from its path on the root volume",
    ] {
        assert!(
            body.contains(part),
            "the RootFull test does not bound its wait: `{part}` is missing"
        );
    }
}

/// The root check skips exactly when the kernel says this process runs as root (its effective user): a check that skipped as any
/// other user would let every guarded test pass without running, and one that ran as root would let git rename a file over `/dev/full`.
#[test]
fn i1406_the_root_check_skips_exactly_when_the_process_runs_as_root() {
    let euid = rustix::process::geteuid();
    assert_eq!(
        skipped_as_root("the check of its own answer"),
        euid.is_root(),
        "skipped_as_root does not answer as the effective user {} is",
        euid.as_raw()
    );
}
