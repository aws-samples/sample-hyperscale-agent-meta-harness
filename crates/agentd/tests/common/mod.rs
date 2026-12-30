//! Shared test helpers: scratch dirs under TMPDIR (the workspace tmp), canary credentials, git, and the precondition checks of the tests
//! that need something of the machine (`not_run`, issue 1228).
#![allow(dead_code, clippy::unwrap_used)]

use harness_protocol::api::internal::ProcessCredentials;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicU32, Ordering};

pub const CANARY_SECRET: &str = "canary-secret-agentd-must-never-print";
pub const CANARY_TOKEN: &str = "canary-token-agentd-must-never-print";
pub const CANARY_NONCE: &str = "canary-nonce-agentd-must-never-print";

/// The last 16 characters of the canary session key ID; [`canary_key_id`] joins them to `ASIA` at run
/// time, so no AWS key-ID-shaped literal is committed.
const CANARY_ID_TAIL: &str = "TESTTESTTESTTEST";

/// The canary session access key ID: `ASIA` and 16 base-32 characters, the shape STS issues.
pub fn canary_key_id() -> String {
    format!("ASIA{CANARY_ID_TAIL}")
}

static SEQ: AtomicU32 = AtomicU32::new(0);

/// A short suffix that differs between runs of the same process id: the clock's microseconds modulo 2^20, at most 5 hex digits
/// (the credential socket's path has to stay under 107 bytes).
pub fn unique_suffix() -> String {
    let micros = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_micros());
    format!("{:x}", micros % 0x10_0000)
}

/// Issue 1295: how many ports [`reachable_listener`] tries before it gives up.
pub const REACHABLE_TRIES: usize = 1024;

/// Issue 1295: a listener on `127.0.0.1` at a port the kernel handed out (`bind` to port 0) that this process may connect to. A ham
/// session runs its tests inside the worker's Landlock domain, which closes a few TCP ports to connect (`agentd::sandbox::Policy::for_config`:
/// port 80, agentd's listen port, the credential port) while `bind` to port 0 can still hand one of them out; a fake of the rig on such a
/// port was never reached, and every call of the run failed with `client error (Connect)`. Each port is asked once with a `connect`
/// before the socket listens: a refusal by the machine (`EACCES`, `EPERM`) keeps that socket bound, so the next `bind` gets another port,
/// and any other answer (`ECONNREFUSED`, as nothing listens yet) takes it. Panics after [`REACHABLE_TRIES`] refused ports.
pub fn reachable_listener() -> std::net::TcpListener {
    reachable_socket(true)
}

/// Issue 1322: a socket bound to a port of `127.0.0.1` that this process may connect to, as [`reachable_listener`] finds one, that never
/// listens: a connect to it is refused by the address (`ECONNREFUSED`), never by the machine, and no other process can take the port
/// while the socket is held. It is a `TcpListener` only as the owner of the socket; it accepts nothing.
pub fn reachable_unlistened_port() -> std::net::TcpListener {
    reachable_socket(false)
}

/// The port search of [`reachable_listener`]; `listens` says whether the socket it returns listens.
fn reachable_socket(listens: bool) -> std::net::TcpListener {
    use rustix::net::{AddressFamily, SocketFlags, SocketType, bind, listen, socket_with};
    let mut refused = Vec::new();
    for _ in 0..REACHABLE_TRIES {
        let fd = socket_with(
            AddressFamily::INET,
            SocketType::STREAM,
            SocketFlags::CLOEXEC,
            None,
        )
        .unwrap();
        bind(&fd, &std::net::SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();
        let socket = std::net::TcpListener::from(fd);
        let addr = socket.local_addr().unwrap();
        match std::net::TcpStream::connect(addr) {
            Err(e) if matches!(e.raw_os_error(), Some(libc::EACCES) | Some(libc::EPERM)) => {
                refused.push((addr.port(), socket));
            }
            _ => {
                if listens {
                    listen(&socket, 1024).unwrap();
                }
                return socket;
            }
        }
    }
    let ports: Vec<u16> = refused.iter().map(|(port, _)| *port).collect();
    panic!(
        "no port of 127.0.0.1 that bind handed out may be connected to from this process: {} refused ({ports:?})",
        ports.len()
    )
}

/// Issue 1295: [`reachable_listener`] for a server of the tokio runtime the caller runs on.
pub fn reachable_tokio_listener() -> tokio::net::TcpListener {
    let listener = reachable_listener();
    listener.set_nonblocking(true).unwrap();
    tokio::net::TcpListener::from_std(listener).unwrap()
}

/// Issue 1387: how long a stand-in waits after an accept error before it accepts again ([`accept_retrying`], and the std loop of
/// `tests/i925_credential_burst.rs`).
pub const ACCEPT_RETRY_AFTER: std::time::Duration = std::time::Duration::from_millis(10);

/// Issue 1387: the next connection that `accept` gives, for the accept loop of a tokio stand-in (call it as
/// `accept_retrying(|| listener.accept()).await`): an accept error is waited out for [`ACCEPT_RETRY_AFTER`] and the accept is made
/// again, so the stand-in keeps listening (the base's loops ended at the first error, and every later connection was refused).
pub async fn accept_retrying<T, F, Fut>(mut accept: F) -> T
where
    F: FnMut() -> Fut,
    Fut: std::future::Future<Output = std::io::Result<T>>,
{
    loop {
        match accept().await {
            Ok(conn) => return conn,
            Err(_) => tokio::time::sleep(ACCEPT_RETRY_AFTER).await,
        }
    }
}

/// Review of issue 1322: a listener on the wildcard address (`0.0.0.0`) at a port of `127.0.0.1` that this process may connect to, for
/// a test that checks that the product serves nothing on a listener off the loopback address: a connect to the loopback address at
/// that port is then refused by the address, never by the machine (`EACCES`, a port the session closes), so the test's refusal is the
/// product's. The port is found as [`reachable_unlistened_port`] finds one, let go and bound again on the wildcard address; a port
/// another process took in between is passed over. Panics after [`REACHABLE_TRIES`] ports another process took.
pub fn reachable_wildcard_tokio_listener() -> tokio::net::TcpListener {
    let mut taken = Vec::new();
    for _ in 0..REACHABLE_TRIES {
        let port = reachable_unlistened_port().local_addr().unwrap().port();
        match std::net::TcpListener::bind(std::net::SocketAddr::from(([0, 0, 0, 0], port))) {
            Ok(listener) => {
                listener.set_nonblocking(true).unwrap();
                return tokio::net::TcpListener::from_std(listener).unwrap();
            }
            Err(e) if e.kind() == std::io::ErrorKind::AddrInUse => taken.push(port),
            Err(e) => panic!("the wildcard address at the reachable port {port}: {e}"),
        }
    }
    panic!(
        "every reachable port was taken before it was bound again on the wildcard address: {} ({taken:?})",
        taken.len()
    )
}

/// A fresh directory under TMPDIR (env.sh points it at the workspace tmp).
pub fn scratch(label: &str) -> PathBuf {
    // The process id alone is not unique over a host's days: nextest starts one process per test, ids are reused, and a run
    // leaves read-only directories (the rules and locked settings) that `remove_dir_all` cannot clear, so a reused id found the
    // earlier run's repository and rules and failed tests that assume a fresh tree. The time makes the name new, and `create_dir`
    // refuses a name that is there, so a folder an earlier process left is passed over and never handed to a test. The
    // prefix is short because the credential socket tests put a unix socket in the directory (107 bytes for the whole path).
    loop {
        let n = SEQ.fetch_add(1, Ordering::SeqCst);
        let candidate = std::env::temp_dir().join(format!(
            "at-{}-{}-{n}-{label}",
            std::process::id(),
            unique_suffix()
        ));
        match std::fs::create_dir(&candidate) {
            Ok(()) => break candidate,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => panic!("{}: {e}", candidate.display()),
        }
    }
}

/// Where it is given, a pytest that does not run is a failure and no `NOT RUN`.
pub fn given_pytest() -> Option<PathBuf> {
    std::env::var_os("HAMH_TEST_PYTEST_BIN").map(PathBuf::from)
}

/// Issue 1228: the line a test prints when the machine it runs on lacks what it needs: `NOT RUN: <test>: <the missing precondition>`.
pub fn not_run_line(test: &str, missing: &str) -> String {
    format!("NOT RUN: {test}: {missing}")
}

/// Issue 1228: the one check at the start of a test that needs something of the machine (`precondition`, from one of the probes below).
/// `true` when it is missing: the line of [`not_run_line`] is printed, with the running test's name, and the caller returns. `false` when
/// it holds: the caller's body runs as it would without the check. A test is named by its thread, which the test runner names after it.
pub fn not_run(precondition: Result<(), String>) -> bool {
    match precondition {
        Ok(()) => false,
        Err(missing) => {
            let thread = std::thread::current();
            eprintln!(
                "{}",
                not_run_line(thread.name().unwrap_or("this test"), &missing)
            );
            true
        }
    }
}

/// Issue 1228: whether a file can be given to `owner` (uid, gid) here, asked of the kernel with a new file. In a ham session the test's
/// own uid is one the kernel will not name in a chown (`Invalid argument`), even to the user that already owns the file.
pub fn chown_to(owner: (u32, u32)) -> Result<(), String> {
    let file = scratch("chown-probe").join("probe");
    std::fs::write(&file, "").map_err(|e| format!("{}: {e}", file.display()))?;
    std::os::unix::fs::chown(&file, Some(owner.0), Some(owner.1)).map_err(|e| {
        format!(
            "chown of a file to uid {} gid {} is refused here: {e}",
            owner.0, owner.1
        )
    })
}

/// Issue 1228: whether a copy of `program` runs as itself, so that `/proc/<pid>/exe` of the copy names the copy: true of an ELF program,
/// not of a script. In a ham session `/bin/sleep` is a script of a multicall coreutils, so its copy runs as `/usr/bin/coreutils`.
pub fn runs_as_itself(program: &Path) -> Result<(), String> {
    use std::io::Read;
    let mut head = [0u8; 4];
    std::fs::File::open(program)
        .and_then(|mut f| f.read_exact(&mut head))
        .map_err(|e| format!("{}: {e}", program.display()))?;
    if head == *b"\x7fELF" {
        return Ok(());
    }
    Err(format!(
        "{} is no ELF program here (it starts with {:?}), so a copy of it runs as another file",
        program.display(),
        String::from_utf8_lossy(&head)
    ))
}

/// Issue 1228: what the answer of an unconfined `sendto(MSG_FASTOPEN)` says of the precondition of a test that needs TCP fast open: a
/// refusal (`EPERM`, `EACCES`, which a filter of the machine gives) means it is missing; any other answer leaves it to the test.
pub fn fast_open_answer(answer: std::io::Result<usize>) -> Result<(), String> {
    match answer {
        Err(e) if matches!(e.raw_os_error(), Some(libc::EPERM) | Some(libc::EACCES)) => {
            Err(format!(
                "TCP fast open is refused to this process before any filter of the test: sendto(MSG_FASTOPEN): {e}"
            ))
        }
        _ => Ok(()),
    }
}

/// Issue 1228: asks the kernel once, from this process, for a TCP fast open connection to a loopback listener of its own and reads the
/// answer with [`fast_open_answer`]. In a ham session the session's own seccomp filter refuses it.
pub fn fast_open() -> Result<(), String> {
    use rustix::net::{AddressFamily, SendFlags, SocketType, sendto, socket};
    // Issue 1322: a listener this process may connect to, so that a port the session closes is not taken for a refusal of fast open.
    let listener = reachable_listener();
    let addr = listener.local_addr().map_err(|e| e.to_string())?;
    let fd = socket(AddressFamily::INET, SocketType::STREAM, None).map_err(|e| e.to_string())?;
    let flags = SendFlags::from_bits_retain(libc::MSG_FASTOPEN as u32);
    fast_open_answer(sendto(&fd, b"x", flags, &addr).map_err(std::io::Error::from))
}

pub fn creds(expiration: &str) -> ProcessCredentials {
    ProcessCredentials {
        version: 1,
        access_key_id: canary_key_id(),
        secret_access_key: CANARY_SECRET.into(),
        session_token: CANARY_TOKEN.into(),
        expiration: expiration.into(),
    }
}

pub fn repo_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

/// The files of the stand-in goal plugin folder of [`plugin_folder`]: the five names the worker image's lock lists for `goal/`.
pub const GOAL_STAND_IN: [(&str, &str); 5] = [
    (
        "index.js",
        "// stand-in for the goal plugin bundle that the image build fetches\nexport default { name: 'goal', hooks: {} };\n",
    ),
    ("package.json", "{\"name\":\"goal\",\"type\":\"module\"}\n"),
    ("LICENSE", "stand-in licence text\n"),
    ("NOTICE", "stand-in notice\n"),
    ("PROVENANCE", "stand-in provenance\n"),
];

fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// A plugin folder like the one the worker image carries at `/opt/harness/engine/plugins`, made new for a test.
///
/// The goal plugin is not in the repository: `scripts/engine-fetch build goal-plugin` fetches and bundles it when the image is built.
/// These tests place files, check them against a lock, and supervise a loop. They never run the plugin's JavaScript, which the image
/// build checks with the 15 checks of `engine/plugins/build/plugin-unit.mjs`. So `goal/` holds the five stand-in files of [`GOAL_STAND_IN`],
/// `harness-rounds/` is the repository's own observer plugin, and `lock.json` lists the SHA-256 of all seven files. The observer's hashes are read
/// back against the tracked `engine/plugins/lock.json`, so the real lock stays under test.
pub fn plugin_folder() -> PathBuf {
    let dir = scratch("plugins").join("plugins");
    let goal = dir.join("goal");
    let rounds = dir.join("harness-rounds");
    std::fs::create_dir_all(&goal).unwrap();
    std::fs::create_dir_all(&rounds).unwrap();
    let mut files = serde_json::Map::new();
    for (name, body) in GOAL_STAND_IN {
        std::fs::write(goal.join(name), body).unwrap();
        files.insert(format!("goal/{name}"), sha256_hex(body.as_bytes()).into());
    }
    let tracked: serde_json::Value = serde_json::from_slice(
        &std::fs::read(repo_root().join("engine/plugins/lock.json")).unwrap(),
    )
    .unwrap();
    for name in ["index.js", "package.json"] {
        let bytes =
            std::fs::read(repo_root().join("engine/plugins/harness-rounds").join(name)).unwrap();
        let key = format!("harness-rounds/{name}");
        assert_eq!(
            tracked["files"][&key].as_str(),
            Some(sha256_hex(&bytes).as_str()),
            "the tracked engine/plugins/lock.json holds {key}"
        );
        std::fs::write(rounds.join(name), &bytes).unwrap();
        files.insert(key, sha256_hex(&bytes).into());
    }
    let lock = serde_json::json!({"version": 1, "files": files});
    std::fs::write(
        dir.join("lock.json"),
        serde_json::to_vec_pretty(&lock).unwrap(),
    )
    .unwrap();
    dir
}

/// Both dates of every commit the test support makes: 2026-01-01T00:00:00Z, in the form git reads from its environment.
/// git stamps a commit with the second of the clock when no date is given, so the same fixture was another repository in every
/// second: each stand-in store of a test held a starting repository of its own, and whether the copies of a later session left
/// out what the run's base holds followed the clock. With both dates fixed the same fixture is the same commits whenever it is
/// made. The date lies more than 90 days back, so git's expiry of reflog entries reads these repositories the same way on every
/// day. A test that needs a commit with another date runs git itself.
pub const FIXTURE_DATE: &str = "@1767225600 +0000";

/// How often [`git`] starts the program again when the kernel refuses the start with "Text file busy", and how long it waits
/// between two starts.
const BUSY_STARTS: u32 = 100;
const BUSY_WAIT: std::time::Duration = std::time::Duration::from_millis(20);

/// Runs git in `dir` as the author and committer of the fixtures, with [`FIXTURE_DATE`] as both dates of a commit it makes.
///
/// A start that the kernel refuses with "Text file busy" is made again, [`BUSY_STARTS`] times at the most. A test that
/// writes a stand-in for git leads the search path with it; when several tests of one file run as threads of one process, a
/// program that another thread starts in the moment of that write holds the written file open until it has become its own
/// program, and a `git` that is started in that moment is refused. Under the repository's runner every test is a process of its
/// own, so this happens only when a test program is started directly.
pub fn git(dir: &Path, args: &[&str]) -> String {
    let mut starts = 0;
    let out = loop {
        starts += 1;
        let out = Command::new("git")
            .args(args)
            .current_dir(dir)
            .env("GIT_AUTHOR_NAME", "t")
            .env("GIT_AUTHOR_EMAIL", "t@example.com")
            .env("GIT_AUTHOR_DATE", FIXTURE_DATE)
            .env("GIT_COMMITTER_NAME", "t")
            .env("GIT_COMMITTER_EMAIL", "t@example.com")
            .env("GIT_COMMITTER_DATE", FIXTURE_DATE)
            .output();
        match out {
            Err(e)
                if e.kind() == std::io::ErrorKind::ExecutableFileBusy && starts < BUSY_STARTS =>
            {
                std::thread::sleep(BUSY_WAIT);
            }
            out => break out.unwrap(),
        }
    };
    assert!(
        out.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    String::from_utf8_lossy(&out.stdout).trim().to_string()
}

pub const BASE_CALC: &str =
    "\"\"\"Small calculator used by the E2E fixture.\"\"\"\n\n\ndef add(a, b):\n    return a + b\n";
pub const BASE_TEST: &str =
    "from src.calc import add\n\n\ndef test_add():\n    assert add(2, 3) == 5\n";

/// A python-calc repository like the E2E fixture, committed on main.
pub fn python_calc(dir: &Path) -> PathBuf {
    let repo = dir.join("python-calc");
    std::fs::create_dir_all(repo.join("src")).unwrap();
    std::fs::create_dir_all(repo.join("tests")).unwrap();
    std::fs::write(repo.join("src/calc.py"), BASE_CALC).unwrap();
    std::fs::write(repo.join("tests/test_calc.py"), BASE_TEST).unwrap();
    std::fs::create_dir_all(repo.join(".cline/hooks")).unwrap();
    std::fs::write(
        repo.join(".cline/hooks/pre.sh"),
        "echo repo-supplied hook\n",
    )
    .unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    git(&repo, &["add", "."]);
    git(&repo, &["commit", "-q", "-m", "base"]);
    repo
}

/// The names among `names` (an environment) that a helper's `cargo build` must not inherit from the
/// test run, so that build behaves like the plain `cargo` of the CI's cargo step:
///
/// - the variables `cargo test` and `cargo nextest` set for the test's own package
///   (`CARGO_MANIFEST_DIR`, `CARGO_PKG_*`, `CARGO_BIN_EXE_*`, `OUT_DIR` and the like, and `NEXTEST*`).
///   The build script of `ring` tracks `CARGO_MANIFEST_DIR` and `OUT_DIR`, so a build that inherits
///   them recompiles `ring` and everything that depends on it, the fake engine included, and flips
///   that fingerprint back for every plain run after;
/// - `RUSTFLAGS`, `CARGO_ENCODED_RUSTFLAGS`, `LLVM_PROFILE_FILE` and `__LLVM_PROFILE_RT_INIT_ONCE`;
/// - everything `cargo llvm-cov` 0.9.1 adds: it instruments through `RUSTC_WRAPPER` (and
///   `RUSTC_WORKSPACE_WRAPPER`) with `__CARGO_LLVM_COV_*`, and `CARGO_LLVM_COV*` describe the run. A
///   rebuild that keeps them yields an instrumented binary that writes `default_*.profraw` into the
///   directory it runs in. A `RUSTC_WRAPPER` of the user's own (sccache) stays unless llvm-cov is running;
///   then [`plain_build_env_sets`] puts back the one llvm-cov displaced.
///
/// `CARGO_HOME`, `RUSTUP_HOME`, `CARGO_TARGET_DIR`, `PATH` and the rest stay.
pub fn plain_build_env_removals(names: &[String]) -> Vec<String> {
    let llvm_cov = names.iter().any(|n| n == "__CARGO_LLVM_COV_RUSTC_WRAPPER");
    names
        .iter()
        .filter(|n| {
            let n = n.as_str();
            matches!(
                n,
                "RUSTFLAGS"
                    | "CARGO_ENCODED_RUSTFLAGS"
                    | "LLVM_PROFILE_FILE"
                    | "CARGO_MANIFEST_DIR"
                    | "CARGO_MANIFEST_PATH"
                    | "CARGO_CRATE_NAME"
                    | "CARGO_BIN_NAME"
                    | "CARGO_PRIMARY_PACKAGE"
                    | "CARGO_TARGET_TMPDIR"
                    | "OUT_DIR"
                    | "__LLVM_PROFILE_RT_INIT_ONCE"
            ) || n.starts_with("NEXTEST")
                || n.starts_with("CARGO_PKG_")
                || n.starts_with("CARGO_BIN_EXE_")
                || n.starts_with("CARGO_LLVM_COV")
                || n.starts_with("__CARGO_LLVM_COV")
                || (llvm_cov && matches!(n, "RUSTC_WRAPPER" | "RUSTC_WORKSPACE_WRAPPER"))
        })
        .cloned()
        .collect()
}

/// Variables a helper's `cargo build` gets set, from `env` (name, value pairs of this process): while
/// `cargo llvm-cov` 0.9.1 runs, the `RUSTC_WRAPPER` it displaced (`__CARGO_LLVM_COV_RUSTC_WRAPPER_PRE_EXISTING`,
/// sccache in the CI), so the helper build has the cargo step's environment and its compiler cache.
pub fn plain_build_env_sets(env: &[(String, String)]) -> Vec<(String, String)> {
    let value = |name: &str| env.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str());
    match (
        value("__CARGO_LLVM_COV_RUSTC_WRAPPER"),
        value("__CARGO_LLVM_COV_RUSTC_WRAPPER_PRE_EXISTING"),
    ) {
        (Some(_), Some(wrapper)) if !wrapper.is_empty() => {
            vec![("RUSTC_WRAPPER".to_string(), wrapper.to_string())]
        }
        _ => Vec::new(),
    }
}

/// Removes from `cmd` what [`plain_build_env_removals`] names in this process's environment and sets what
/// [`plain_build_env_sets`] returns.
pub fn scrub_build_env(cmd: &mut Command) -> &mut Command {
    let env: Vec<(String, String)> = std::env::vars_os()
        .filter_map(|(k, v)| Some((k.into_string().ok()?, v.into_string().ok()?)))
        .collect();
    let names: Vec<String> = env.iter().map(|(k, _)| k.clone()).collect();
    for name in plain_build_env_removals(&names) {
        cmd.env_remove(name);
    }
    for (name, value) in plain_build_env_sets(&env) {
        cmd.env(name, value);
    }
    cmd
}

/// Builds the fake engine once and returns the directory holding `fake-acp-engine`. `HAMH_FAKE_ENGINE_DIR` names a directory that
/// already holds it and skips the build: the root tests run in a container that has no toolchain (`direct_uid_split`).
pub fn fake_engine_dir() -> PathBuf {
    if let Some(dir) = std::env::var_os("HAMH_FAKE_ENGINE_DIR").map(PathBuf::from) {
        assert!(
            dir.join("fake-acp-engine").is_file(),
            "{} lacks fake-acp-engine",
            dir.display()
        );
        return dir;
    }
    let target = std::env::var_os("CARGO_TARGET_DIR")
        .map(PathBuf::from)
        .unwrap_or_else(|| repo_root().join("target"));
    let status = scrub_build_env(
        Command::new(env!("CARGO"))
            .args(["build", "-q", "-p", "ham-e2e", "--bin", "fake-acp-engine"])
            .current_dir(repo_root())
            .env("CARGO_TARGET_DIR", &target),
    )
    .status()
    .unwrap();
    assert!(status.success(), "building fake-acp-engine");
    let dir = target.join("debug");
    assert!(
        dir.join("fake-acp-engine").is_file(),
        "{} lacks fake-acp-engine",
        dir.display()
    );
    dir
}

/// Issue 1346: figures of a volume with no byte left, for the tests of what a report says about a full disk: the words of a full disk in an
/// output count as one only together with such figures. No test fills a disk.
#[derive(Debug)]
pub struct FullDisk;

impl agentd::direct::report::volumes::VolumeProbe for FullDisk {
    fn read(&self, _path: &Path) -> Option<agentd::direct::report::volumes::Volume> {
        Some(agentd::direct::report::volumes::Volume {
            device: 1,
            size: 8_000 << 20,
            free: 0,
            inodes: 500_000,
            free_inodes: 400_000,
            kind: agentd::direct::report::volumes::VolumeKind::Disk,
        })
    }
}

/// What the reason of a command that ran out of disk says of [`FullDisk`].
pub const FULL_DISK: &str =
    "ran out of disk (0 of 8000 MiB and 400000 of 500000 inodes free on the report's volume): ";

/// Runs `work` as a report whose volumes read as [`FullDisk`].
pub async fn on_a_full_disk<F: std::future::Future>(work: F) -> F::Output {
    let rule = agentd::direct::report::volumes::DiskRule {
        probe: std::sync::Arc::new(FullDisk),
        low_mb: 512,
    };
    agentd::direct::report::volumes::DISK_RULE
        .scope(rule, work)
        .await
}

/// Issue 1346: figures of a volume that has room until the file is there, and then no byte left: a command of a test "fills the disk" by
/// making the file.
#[derive(Debug)]
struct FilledBy(PathBuf);

impl agentd::direct::report::volumes::VolumeProbe for FilledBy {
    fn read(&self, path: &Path) -> Option<agentd::direct::report::volumes::Volume> {
        let full = agentd::direct::report::volumes::VolumeProbe::read(&FullDisk, path)?;
        Some(agentd::direct::report::volumes::Volume {
            free: if self.0.exists() { 0 } else { 5_000 << 20 },
            ..full
        })
    }
}

/// Runs `work` as a report whose volumes are full from the moment the file `filled` is there.
pub async fn on_a_disk_filled_by<F: std::future::Future>(filled: &Path, work: F) -> F::Output {
    let rule = agentd::direct::report::volumes::DiskRule {
        probe: std::sync::Arc::new(FilledBy(filled.to_path_buf())),
        low_mb: 512,
    };
    agentd::direct::report::volumes::DISK_RULE
        .scope(rule, work)
        .await
}

/// Issue 1543: what a stand-in for `cargo nextest run` does to give the report counts: it puts `file` of its folder where the settings it was
/// given say.
pub const WRITES_RESULTS: &str = "for a; do case $a in hamh:*) f=$(sed -n 's/^path = \"\\(.*\\)\"$/\\1/p' \"${a#hamh:}\");; esac; done\ntest -z \"$f\" || test ! -e file || cp -P file \"$f\"\n";

/// Issue 1543: a stand-in for cargo in `dir` that is a program and no script, as cargo is: a shell of the name, which runs the file of the
/// checkout that its first word names (`nextest`), with the words after it.
pub fn cargo_stand_in(dir: &Path) {
    std::fs::create_dir_all(dir).unwrap();
    std::fs::copy("/bin/bash", dir.join("cargo")).unwrap();
}

/// Issue 1543: makes `./cargo nextest run` in `dir` write `results` and then do what the shell lines `then` say.
pub fn nextest_stand_in(dir: &Path, results: &str, then: &str) {
    cargo_stand_in(dir);
    std::fs::write(dir.join("file"), results).unwrap();
    std::fs::write(dir.join("nextest"), format!("{WRITES_RESULTS}{then}")).unwrap();
}

/// Issue 1543: a result file of nextest with one suite for each `[tests, skipped, errors, failures]`.
pub fn nextest_results(suites: &[[u64; 4]]) -> String {
    let suite = |[tests, skipped, errors, failures]: &[u64; 4]| {
        format!(
            "<testsuite name=\"a\" tests=\"{tests}\" skipped=\"{skipped}\" errors=\"{errors}\" failures=\"{failures}\"/>\n"
        )
    };
    let suites: String = suites.iter().map(suite).collect();
    format!("<?xml version=\"1.0\"?>\n<testsuites>\n{suites}</testsuites>\n")
}
