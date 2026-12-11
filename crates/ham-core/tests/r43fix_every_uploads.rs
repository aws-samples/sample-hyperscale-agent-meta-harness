//! Review of row R43, finding 1: `--every` is refused when a file of `--attach` would go up as an upload. Such a file is put under the
//! first run's own input before that run starts; the next run of the series copies the request with its `uploads` list and finds no
//! file under its own id, so every later run would fail before its prompt. `attachments::fit_request`, which every start calls once it
//! knows which files go up, refuses the request before anything is sent, with the path as the user typed it. A file that fits in the
//! request, and an upload without `--every`, are taken as before.
#![allow(clippy::unwrap_used)]

use ham_core::attachments::{fit_request, read_files};
use ham_core::command::{Command, parse};
use ham_core::config::parse_config;
use ham_core::request::{DirectInputs, resolve_run_settings};
use harness_protocol::direct::MAX_REQUEST_BYTES;
use std::path::PathBuf;

/// A scratch folder of one test, removed when the test ends.
struct Scratch(PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// The folder is made new with `create_dir`, which refuses a name that is there: a later process with the same id is never handed an
/// earlier one's folder. A name that is taken is passed over for the next count.
fn scratch(tag: &str) -> Scratch {
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    for n in 0u32.. {
        let d =
            std::env::temp_dir().join(format!("r43fix-{tag}-{}-{nanos}-{n}", std::process::id()));
        match std::fs::create_dir(&d) {
            Ok(()) => return Scratch(d),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(e) => panic!("cannot make {}: {e}", d.display()),
        }
    }
    unreachable!("a free scratch name")
}

/// A file of `len` zero bytes at `name` in `d`, made with a hole so it takes no disk.
fn file(d: &Scratch, name: &str, len: u64) -> String {
    let p = d.0.join(name);
    std::fs::File::create(&p).unwrap().set_len(len).unwrap();
    p.display().to_string()
}

/// What the start does with `paths` for the options `extra`: the request it builds, then the files placed beside it.
fn placed(extra: &[&str], paths: &[String]) -> Result<usize, String> {
    let mut a = vec!["Run the nightly dependency audit", "--s3-only", "--direct"];
    for p in paths {
        a.extend_from_slice(&["--attach", p.as_str()]);
    }
    a.extend_from_slice(extra);
    let Command::StartDirect(args) = parse(&a).unwrap().command else {
        panic!("not a start");
    };
    let cfg = parse_config("configVersion = 1\n").unwrap();
    let run = resolve_run_settings(&cfg, &|_| None, &args, false).unwrap();
    let files = read_files(&run.args.attach).unwrap();
    let inputs = DirectInputs {
        attachments: files.attachments,
        uploads: files.uploads.clone(),
        ..DirectInputs::default()
    };
    let request = run.request(inputs).unwrap();
    fit_request(request, files.uploads, &run.args.attach)
        .map(|(_, sent)| sent.len())
        .map_err(|e| e.to_string())
}

#[test]
fn r43fix_every_with_a_file_that_goes_up_as_an_upload_is_refused_before_anything_is_sent() {
    let d = scratch("upload");
    let big = file(&d, "launch.tgz", MAX_REQUEST_BYTES as u64 + 1);
    let e = placed(&["--every", "day"], std::slice::from_ref(&big)).unwrap_err();
    assert!(e.starts_with(&format!("--attach {big:?} ")), "{e}");
    assert!(
        e.contains("goes up as an upload before the run starts, which a series cannot bring to its next run"),
        "{e}"
    );
    assert!(
        e.contains("a run with --every takes only files that fit in the request"),
        "{e}"
    );
    // Without --every the same file is an upload, as before.
    assert_eq!(placed(&[], &[big]), Ok(1));
}

#[test]
fn r43fix_every_with_files_that_fit_in_the_request_is_taken() {
    let d = scratch("fits");
    let small = file(&d, "notes.md", 64);
    assert_eq!(placed(&["--every", "12h"], &[small]), Ok(0));
    assert_eq!(placed(&["--every", "week"], &[]), Ok(0));
}
