//! Large skills and rules listings are read in full (issue 1194). The engine writes its listing in one call and can exit before the whole
//! listing has passed through a pipe: a run on the engine's own repository listed 133,732 bytes of skills, agentd read 131,072 of them and
//! the run stopped before the engine started, with an error that did not say the listing had been cut off.
//!
//! The stand-in engine here does what that engine does: it makes its standard output non-blocking, writes the whole listing in ONE
//! `write` of more than 128 KiB and exits at once. On a pipe that one write keeps only what the pipe holds; on a file it keeps every byte.
//! A listing that still cannot be read as JSON says how many bytes were read and whether the output ended partway through the list.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::direct::preflight::run_listing;
use agentd::direct::skills::preflight::run_skills_listing;
use agentd::engine::LaunchSpec;
use agentd::engine::direct::{parse_rules_listing, parse_skills_listing};
use common::scratch;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// More than the 131,072 bytes the cut-off run read.
const LARGE: usize = 300 * 1024;

/// The stand-in engine: one non-blocking write of the payload file's bytes to standard output, then an immediate exit with status 0.
const STAND_IN: &str = r#"#!/usr/bin/env python3
import fcntl, os
data = open(os.environ['STAND_IN_PAYLOAD'], 'rb').read()
flags = fcntl.fcntl(1, fcntl.F_GETFL)
fcntl.fcntl(1, fcntl.F_SETFL, flags | os.O_NONBLOCK)
try:
    os.write(1, data)
except BlockingIOError:
    pass
os._exit(0)
"#;

struct World {
    dir: PathBuf,
    tmp: PathBuf,
}

fn world(label: &str, payload: &[u8]) -> (World, LaunchSpec) {
    let dir = scratch(label);
    let (repo, tmp) = (dir.join("repo"), dir.join("tmp"));
    std::fs::create_dir_all(&repo).unwrap();
    std::fs::create_dir_all(&tmp).unwrap();
    let engine = dir.join("stand-in-engine");
    std::fs::write(&engine, STAND_IN).unwrap();
    std::fs::set_permissions(&engine, std::fs::Permissions::from_mode(0o755)).unwrap();
    let file = dir.join("payload.json");
    std::fs::write(&file, payload).unwrap();
    let spec = LaunchSpec {
        argv: vec![
            engine.display().to_string(),
            "config".into(),
            "list".into(),
            "--json".into(),
        ],
        env: [
            ("STAND_IN_PAYLOAD", file.display().to_string()),
            ("TMPDIR", tmp.display().to_string()),
            ("HOME", dir.display().to_string()),
        ]
        .into_iter()
        .map(|(k, v)| (k.to_string(), v))
        .collect(),
        cwd: repo,
        path: vec!["/usr/bin".into(), "/bin".into()],
        stderr_log: dir.join("listing-stderr.log"),
        run_as: None,
        sandbox: None,
    };
    (World { dir, tmp }, spec)
}

fn skills_payload() -> (usize, Vec<u8>) {
    let body = "Follow the step. ".repeat(60);
    let rows: Vec<_> = (0..400)
        .map(|i| {
            let name = format!("skill-{i:03}");
            let description = format!("Use when asked for {name}.");
            json!({
                "name": name,
                "description": description,
                "instructions": body.trim(),
                "frontmatter": {"name": name, "description": description},
                "path": format!("/w/repo/.agents/skills/{name}/SKILL.md"),
            })
        })
        .collect();
    let bytes = serde_json::to_vec(&rows).unwrap();
    assert!(bytes.len() > LARGE, "the payload is {} bytes", bytes.len());
    (rows.len(), bytes)
}

fn left_in(dir: &Path) -> Vec<String> {
    std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect()
}

// ---- the skills listing ---------------------------------------------------------------------------------------------------------

#[tokio::test(flavor = "multi_thread")]
async fn a_skills_listing_of_one_large_write_by_an_engine_that_exits_at_once_is_read_in_full() {
    let (n, payload) = skills_payload();
    let (w, spec) = world("i1194-skills", &payload);
    let rows = run_skills_listing(&spec, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(rows.len(), n);
    assert_eq!(rows[n - 1].name, format!("skill-{:03}", n - 1));
    // The listing's file in the run's temp folder is gone once it was read.
    assert_eq!(left_in(&w.tmp), Vec::<String>::new(), "{}", w.dir.display());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_skills_listing_that_ends_partway_through_the_list_says_so_and_how_many_bytes_were_read()
{
    let (_, payload) = skills_payload();
    let (_w, spec) = world("i1194-skills-cut", &payload[..1000]);
    let e = run_skills_listing(&spec, Duration::from_secs(60))
        .await
        .unwrap_err();
    assert!(e.starts_with("skills preflight: the skills listing"), "{e}");
    assert!(e.contains("1000 bytes read"), "{e}");
    assert!(e.contains("ends partway through the list"), "{e}");
    assert!(!e.contains("Follow the step"), "no output is quoted: {e}");
}

#[test]
fn a_whole_skills_output_that_is_not_the_list_says_how_many_bytes_were_read_and_that_it_is_not_cut_off()
 {
    let e = parse_skills_listing("{\"name\":\"x\"}").unwrap_err();
    assert!(e.contains("12 bytes read"), "{e}");
    assert!(e.contains("not cut off"), "{e}");
    let e = parse_skills_listing("").unwrap_err();
    assert!(e.contains("0 bytes read"), "{e}");
    // An array after a notice line that stops before its end is cut off; the notice is not quoted.
    let cut = "notice\n[{\"name\":\"a\",\"instructions\":\"x\",";
    let e = parse_skills_listing(cut).unwrap_err();
    assert!(e.contains(&format!("{} bytes read", cut.len())), "{e}");
    assert!(e.contains("ends partway through the list"), "{e}");
    assert!(!e.contains("notice"), "{e}");
}

// ---- the rules listing: the same safeguard --------------------------------------------------------------------------------------

fn rules_payload() -> (usize, Vec<u8>) {
    let body = "Keep the rule. ".repeat(80);
    let rows: Vec<_> = (0..300)
        .map(|i| {
            json!({
                "name": format!("{i:03}-rule"),
                "instructions": body.trim(),
                "path": format!("/w/config/rules/{i:03}-rule.md"),
            })
        })
        .collect();
    let bytes = serde_json::to_vec(&rows).unwrap();
    assert!(bytes.len() > LARGE, "the payload is {} bytes", bytes.len());
    (rows.len(), bytes)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rules_listing_of_one_large_write_by_an_engine_that_exits_at_once_is_read_in_full() {
    let (n, payload) = rules_payload();
    let (w, spec) = world("i1194-rules", &payload);
    let rows = run_listing(&spec).await.unwrap();
    assert_eq!(rows.len(), n);
    assert_eq!(rows[n - 1].name, format!("{:03}-rule", n - 1));
    assert_eq!(left_in(&w.tmp), Vec::<String>::new(), "{}", w.dir.display());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_rules_listing_that_ends_partway_through_the_list_says_so_and_how_many_bytes_were_read() {
    let (_, payload) = rules_payload();
    let (_w, spec) = world("i1194-rules-cut", &payload[..1000]);
    let e = run_listing(&spec).await.unwrap_err();
    assert!(e.starts_with("rules preflight: the rules listing"), "{e}");
    assert!(e.contains("1000 bytes read"), "{e}");
    assert!(e.contains("ends partway through the list"), "{e}");
    assert!(!e.contains("Keep the rule"), "no output is quoted: {e}");
}

#[test]
fn a_whole_rules_output_that_is_not_the_list_says_how_many_bytes_were_read_and_that_it_is_not_cut_off()
 {
    let e = parse_rules_listing("{\"name\":\"x\"}").unwrap_err();
    assert!(e.contains("12 bytes read"), "{e}");
    assert!(e.contains("not cut off"), "{e}");
    let cut = "notice\n[{\"name\":\"a\",\"instructions\":\"x\",";
    let e = parse_rules_listing(cut).unwrap_err();
    assert!(e.contains(&format!("{} bytes read", cut.len())), "{e}");
    assert!(e.contains("ends partway through the list"), "{e}");
    assert!(!e.contains("notice"), "{e}");
}

// ---- what the listing command writes to, and where ------------------------------------------------------------------------------

/// A stand-in that writes the list only when its standard output is a regular file of mode 0600; on anything else it writes nothing.
const FILE_CHECK: &str = r#"#!/usr/bin/env python3
import os, stat
st = os.fstat(1)
if stat.S_ISREG(st.st_mode) and stat.S_IMODE(st.st_mode) == 0o600:
    os.write(1, b'[]')
os._exit(0)
"#;

#[tokio::test(flavor = "multi_thread")]
async fn the_listing_command_writes_to_a_regular_file_of_mode_0600_and_not_to_a_pipe() {
    let (w, spec) = world("i1194-file", b"");
    std::fs::write(&spec.argv[0], FILE_CHECK).unwrap();
    assert!(
        run_skills_listing(&spec, Duration::from_secs(60))
            .await
            .unwrap()
            .is_empty()
    );
    assert!(run_listing(&spec).await.unwrap().is_empty());
    assert_eq!(left_in(&w.tmp), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_launch_without_tmpdir_keeps_the_listing_in_the_folder_of_its_stderr_log_and_removes_it()
{
    let (n, payload) = skills_payload();
    let (w, mut spec) = world("i1194-no-tmpdir", &payload);
    spec.env.remove("TMPDIR");
    let before = {
        let mut v = left_in(&w.dir);
        v.sort();
        v
    };
    let rows = run_skills_listing(&spec, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(rows.len(), n);
    let mut after = left_in(&w.dir);
    after.sort();
    assert_eq!(after, before, "the output file is removed");
    assert_eq!(left_in(&w.tmp), Vec::<String>::new());
}

#[tokio::test(flavor = "multi_thread")]
async fn a_listing_with_a_byte_that_is_not_utf8_inside_a_text_is_read_as_before() {
    // The output was read as text with each invalid byte replaced before it was parsed; a stray byte inside a skill's text keeps working.
    let payload = b"[{\"name\":\"a\",\"instructions\":\"caf\xe9\",\"path\":\"/p\"}]".to_vec();
    let (_w, spec) = world("i1194-latin1", &payload);
    let rows = run_skills_listing(&spec, Duration::from_secs(60))
        .await
        .unwrap();
    assert_eq!(rows[0].instructions, "caf\u{fffd}");
    let rows = run_listing(&spec).await.unwrap();
    assert_eq!(rows[0].instructions, "caf\u{fffd}");
}
