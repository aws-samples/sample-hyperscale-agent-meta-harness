//! Issue 1188: an executable of an unpacked toolchain runs through the engine's sandboxed launch. The file's name puts it in the
//! `seccomp-children` group of `.config/nextest.toml` (it starts `agentd sandbox-exec`).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::sandbox::Policy;
use agentd::toolchains::unpack::{Counts, unpack_file};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicU64};

fn kernel_has_abi_six() -> bool {
    let release = std::fs::read_to_string("/proc/sys/kernel/osrelease").unwrap_or_default();
    let mut parts = release.trim().split(['.', '-']);
    let major: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    let minor: u32 = parts.next().and_then(|s| s.parse().ok()).unwrap_or(0);
    (major, minor) >= (6, 12)
}

#[test]
fn i1188_an_unpacked_executable_runs_inside_the_engines_landlock_domain() {
    if !kernel_has_abi_six() {
        eprintln!(
            "NOT RUN: this kernel has no Landlock ABI 6; the sandboxed launch of a toolchain runs on the Instances machine"
        );
        return;
    }
    let dir = common::scratch("i1188-sandbox");
    let body = b"#!/bin/sh\necho sandboxed-toolchain-ran\n";
    let mut b = tar::Builder::new(Vec::new());
    let mut h = tar::Header::new_gnu();
    h.set_entry_type(tar::EntryType::Directory);
    h.set_mode(0o755);
    h.set_size(0);
    b.append_data(&mut h, "bin/", std::io::empty()).unwrap();
    let mut h = tar::Header::new_gnu();
    h.set_entry_type(tar::EntryType::Regular);
    h.set_mode(0o755);
    h.set_size(body.len() as u64);
    b.append_data(&mut h, "bin/tool", &body[..]).unwrap();
    let tar = b.into_inner().unwrap();
    let archive = dir.join("t.tar.zst");
    std::fs::write(&archive, zstd::encode_all(&tar[..], 3).unwrap()).unwrap();
    let tree = dir.join("home");
    std::fs::create_dir(&tree).unwrap();
    let want = Counts {
        tar_bytes: tar.len() as u64,
        unpacked_bytes: body.len() as u64,
        members: 2,
        files: 1,
    };
    unpack_file(
        &archive,
        &tree,
        &want,
        &AtomicBool::new(false),
        &AtomicU64::new(0),
    )
    .unwrap();
    // The run's home is a writable grant of the engine: the toolchain lies inside it.
    let policy = Policy::for_config(&agentd::config::Config::from_vars(|_| None), None)
        .with_read_write(&tree);
    let out = Command::new(env!("CARGO_BIN_EXE_agentd"))
        .args(["sandbox-exec", "--policy-json", &policy.to_json(), "--"])
        .arg(Path::new(&tree).join("bin/tool"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .output()
        .unwrap();
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        "sandboxed-toolchain-ran\n",
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}
