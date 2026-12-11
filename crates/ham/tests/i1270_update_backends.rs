//! Issue 1270 `ham update` over every configured backend. A config with `[[backend]]` tables is updated one backend at a time: each older
//! stage by the `setup.sh --update` of the fetched commit, aimed at that stage alone by a config folder of its own (`XDG_CONFIG_HOME` holds
//! only that backend's endpoint, profile and Region), a backend that is refused or not read is reported while the others go on, the client is
//! checked once, and the user's own `config.toml` is never written. `--check` reports the same per backend, and the look of the terminal app
//! stays on for such a config. The sources are git repositories in scratch folders (`file://`), the stages are local `/v1` stand-ins, and the
//! setup is a stand-in that records what it sees; nothing leaves 127.0.0.1.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::support;

use ham::api::{Api, Retry};
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;
use support::{AKID, BackendHeader, Fake, REGION, SECRET, TOKEN, creds};

/// The version `by` releases after this build's (`5.62` and 1 give `5.63`).
fn next(by: u32) -> String {
    let (major, minor) = ham::version::CLIENT.split_once('.').unwrap();
    format!("{major}.{:02}", minor.parse::<u32>().unwrap() + by)
}

fn git(dir: &Path, args: &[&str]) -> String {
    let o = std::process::Command::new("git")
        .args(args)
        .current_dir(dir)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .env("GIT_CONFIG_GLOBAL", "/dev/null")
        .output()
        .unwrap();
    assert!(
        o.status.success(),
        "git {args:?}: {}",
        String::from_utf8_lossy(&o.stderr)
    );
    String::from_utf8_lossy(&o.stdout).trim().to_string()
}

/// The stand-in of `setup.sh --update`. Asked for its plan (`--dry-run`) it appends a line to `$I1270_RECORD.plan` and prints the plan of an
/// update that deploys, as the real setup does. Otherwise it appends one block to `$I1270_RECORD`: its arguments, its folder, the
/// `XDG_CONFIG_HOME` it was given, where `$XDG_CONFIG_HOME/ham/setup` links to (`none` when it is no link), the mode of the config file and
/// the config file it sees. With `I1270_MOVE_FROM` and `I1270_MOVE_TO` it replaces that text of the config file, as setup writes the endpoint
/// of a stage that moved. It then keeps the installed client as `ham.prev`, installs a client that prints `ham v$I1270_INSTALL_VERSION` and
/// ends after a short pause, in which the test moves the stand-in stage to the new version, with the code `I1270_SETUP_EXIT` (0 by default).
/// With `I1270_SETUP_EARLY` it ends with that code right after its record, before it changes anything, as setup does when it refuses (7), is
/// cancelled (4) or fails before the update. With `I1270_INSTALL_MARK` the client it installs carries a comment that names its config folder,
/// so two setups with two folders install different bytes. With `I1270_SPARE_EARLY` only the setup whose config folder is the one of the
/// backend `spare` ends with that code right after its record.
const SETUP: &str = r#"#!/bin/sh
for arg in "$@"; do
  [ "$arg" = --dry-run ] || continue
  printf 'plan %s xdg %s\n' "$*" "${XDG_CONFIG_HOME:-}" >> "$I1270_RECORD.plan"
  printf '  update:        the stage keeps its resources and gets the new revision; the runner is installed again for the build and removed afterwards\n'
  printf '  guard:         the update takes the deploy lock of the stage, so the stage starts no new runs, and waits for the active runs to end (--wait-for-runs). No run is cancelled.\n'
  printf 'Nothing was created. Run again without --dry-run to do it.\n'
  exit 0
done
cfg="${XDG_CONFIG_HOME:-$HOME/.config}/ham/config.toml"
{
  printf 'args %s\n' "$*"
  printf 'pwd %s\n' "$(pwd -P)"
  printf 'xdg %s\n' "${XDG_CONFIG_HOME:-}"
  if [ -L "${XDG_CONFIG_HOME:-/nowhere}/ham/setup" ]; then printf 'link %s\n' "$(readlink "$XDG_CONFIG_HOME/ham/setup")"; else printf 'link none\n'; fi
  printf 'mode %s\n' "$(stat -c %a "$cfg" 2>/dev/null)"
  printf 'config\n'
  cat "$cfg"
  printf 'end\n'
} >> "$I1270_RECORD"
[ -z "${I1270_SETUP_EARLY:-}" ] || exit "$I1270_SETUP_EARLY"
case "${XDG_CONFIG_HOME:-}" in */spare) [ -z "${I1270_SPARE_EARLY:-}" ] || exit "$I1270_SPARE_EARLY" ;; esac
if [ -n "${I1270_MOVE_FROM:-}" ] && grep -qF "$I1270_MOVE_FROM" "$cfg"; then
  sed "s#$I1270_MOVE_FROM#$I1270_MOVE_TO#" "$cfg" > "$cfg.new" && mv "$cfg.new" "$cfg"
fi
prefix=""
while [ $# -gt 0 ]; do
  case $1 in --prefix) prefix=$2; shift ;; esac
  shift
done
bin=$prefix/bin
rm -f "$bin/ham.prev"
cp -p "$bin/ham" "$bin/ham.prev"
printf '#!/bin/sh\necho "ham v%s"\n' "$I1270_INSTALL_VERSION" > "$bin/.ham.setup-new"
[ -z "${I1270_INSTALL_MARK:-}" ] || printf '# installed with %s\n' "${XDG_CONFIG_HOME:-}" >> "$bin/.ham.setup-new"
chmod 755 "$bin/.ham.setup-new"
mv -f "$bin/.ham.setup-new" "$bin/ham"
sleep 0.4
exit "${I1270_SETUP_EXIT:-0}"
"#;

/// A source repository whose main holds VERSION `version`, a changelog with `version` and this build's version, and the stand-in setup.
fn source_repo(root: &Path, version: &str) -> (PathBuf, String) {
    let repo = root.join("source");
    std::fs::create_dir_all(&repo).unwrap();
    git(&repo, &["init", "-q", "-b", "main"]);
    std::fs::write(repo.join("VERSION"), format!("{version}\n")).unwrap();
    std::fs::write(
        repo.join("CHANGELOG.md"),
        format!(
            "# Changelog\n\n## [Unreleased]\n\n## [{version}] - 2026-12-10\n\n### Added\n\n- The newest change.\n\n## [{}] - 2026-12-01\n\n- An older change.\n",
            ham::version::CLIENT
        ),
    )
    .unwrap();
    let setup = repo.join("setup.sh");
    std::fs::write(&setup, SETUP).unwrap();
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(&setup, std::fs::Permissions::from_mode(0o755)).unwrap();
    git(&repo, &["add", "."]);
    git(
        &repo,
        &[
            "-c",
            "user.name=t",
            "-c",
            "user.email=t@example.com",
            "commit",
            "-q",
            "-m",
            "release",
        ],
    );
    let sha = git(&repo, &["rev-parse", "HEAD"]);
    (repo, sha)
}

struct Home {
    root: PathBuf,
    downloads: PathBuf,
    record: PathBuf,
}

impl Home {
    fn config(&self) -> PathBuf {
        self.root.join("config/ham/config.toml")
    }
}

/// A backend table of the config: its alias, its address and its profile.
fn table(alias: &str, endpoint: &str, profile: &str) -> String {
    format!(
        "\n[[backend]]\nalias = \"{alias}\"\napiEndpoint = \"{endpoint}\"\nregion = \"{REGION}\"\nawsProfile = \"{profile}\"\n"
    )
}

/// A home whose `config.toml` is `config` after the update source. The profile `ham-test` prints the test stand-ins of a session; the profile
/// `lab-out` is one whose sign-in has lapsed.
fn home(label: &str, source: &str, config: &str) -> Home {
    let root = support::scratch(label);
    let h = Home {
        downloads: root.join("downloads"),
        record: root.join("setup-record.txt"),
        root,
    };
    std::fs::create_dir_all(h.root.join("config/ham")).unwrap();
    std::fs::create_dir_all(&h.downloads).unwrap();
    std::fs::write(
        h.config(),
        format!("configVersion = 1\nupdateSource = \"{source}\"\n{config}"),
    )
    .unwrap();
    use std::os::unix::fs::PermissionsExt;
    let script = h.root.join("creds.sh");
    std::fs::write(
        &script,
        format!(
            "#!/bin/sh\necho '{{\"Version\": 1, \"AccessKeyId\": \"{AKID}\", \"SecretAccessKey\": \"{SECRET}\", \"SessionToken\": \"{TOKEN}\", \"Expiration\": \"2099-01-01T00:00:00Z\"}}'\n"
        ),
    )
    .unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o755)).unwrap();
    let lapsed = h.root.join("lapsed.sh");
    std::fs::write(
        &lapsed,
        "#!/bin/sh\necho 'Error when retrieving token from sso: Token has expired and refresh failed' >&2\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&lapsed, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(
        h.root.join("aws-config"),
        format!(
            "[profile ham-test]\ncredential_process = {}\nregion = {REGION}\n\n[profile lab-out]\ncredential_process = {}\nregion = {REGION}\n",
            script.display(),
            lapsed.display()
        ),
    )
    .unwrap();
    std::fs::write(h.root.join("aws-credentials"), "").unwrap();
    h
}

/// This build's `ham` in `<root>/bin`, the layout setup installs.
fn installed(h: &Home) -> PathBuf {
    let bin = h.root.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let to = bin.join("ham");
    if std::fs::hard_link(env!("CARGO_BIN_EXE_ham"), &to).is_err() {
        std::fs::copy(env!("CARGO_BIN_EXE_ham"), &to).unwrap();
    }
    to
}

async fn run(
    h: &Home,
    program: &Path,
    args: &[&str],
    extra: &[(&str, &str)],
) -> std::process::Output {
    let mut cmd = tokio::process::Command::new(program);
    cmd.env_clear();
    for (k, v) in std::env::vars() {
        if k.starts_with("LLVM_") || k.starts_with("CARGO_LLVM_COV") {
            cmd.env(k, v);
        }
    }
    cmd.args(args)
        .env("PATH", std::env::var("PATH").unwrap_or_default())
        .env("TMPDIR", std::env::temp_dir())
        .env("HOME", &h.root)
        .env("XDG_CONFIG_HOME", h.root.join("config"))
        .env("XDG_STATE_HOME", h.root.join("state"))
        .env("XDG_CACHE_HOME", h.root.join("cache"))
        .env("HAMH_DOWNLOAD_DIR", &h.downloads)
        .env("HAMH_NO_DEPRECATION_NOTICES", "1")
        .env("AWS_CONFIG_FILE", h.root.join("aws-config"))
        .env(
            "AWS_SHARED_CREDENTIALS_FILE",
            h.root.join("aws-credentials"),
        )
        .env("AWS_EC2_METADATA_DISABLED", "true")
        .env("I1270_RECORD", &h.record)
        .env("I1270_INSTALL_VERSION", next(1))
        .envs(extra.iter().copied())
        .stdin(std::process::Stdio::null())
        .kill_on_drop(true);
    for _ in 0..50 {
        match tokio::time::timeout(Duration::from_secs(240), cmd.output()).await {
            Err(_) => panic!("ham did not end within 240 s"),
            Ok(Err(e)) if e.kind() == std::io::ErrorKind::ExecutableFileBusy => {
                tokio::time::sleep(Duration::from_millis(100)).await;
            }
            Ok(other) => return other.unwrap(),
        }
    }
    panic!("{} stayed busy", program.display())
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn url(repo: &Path) -> String {
    format!("file://{}", repo.display())
}

fn sha256(path: &Path) -> String {
    ham::update::sha256_file(path).unwrap()
}

/// One run of the stand-in setup, as it recorded itself.
#[derive(Debug, Default)]
struct Ran {
    args: String,
    pwd: String,
    xdg: String,
    link: String,
    mode: String,
    config: String,
}

fn setups(h: &Home) -> Vec<Ran> {
    let Ok(record) = std::fs::read_to_string(&h.record) else {
        return Vec::new();
    };
    let mut out: Vec<Ran> = Vec::new();
    let mut in_config = false;
    for line in record.lines() {
        if in_config {
            if line == "end" {
                in_config = false;
            } else if let Some(r) = out.last_mut() {
                r.config.push_str(line);
                r.config.push('\n');
            }
            continue;
        }
        if let Some(a) = line.strip_prefix("args ") {
            out.push(Ran {
                args: a.to_string(),
                ..Ran::default()
            });
        } else if let Some(r) = out.last_mut() {
            if let Some(v) = line.strip_prefix("pwd ") {
                r.pwd = v.to_string();
            } else if let Some(v) = line.strip_prefix("xdg ") {
                r.xdg = v.to_string();
            } else if let Some(v) = line.strip_prefix("link ") {
                r.link = v.to_string();
            } else if let Some(v) = line.strip_prefix("mode ") {
                r.mode = v.to_string();
            } else if line == "config" {
                in_config = true;
            }
        }
    }
    out
}

/// The three keys of one backend at the top level of a file, as `ham update` writes the config folder of that backend.
fn only_keys(endpoint: &str, profile: &str) -> String {
    format!("apiEndpoint = \"{endpoint}\"\nawsProfile = \"{profile}\"\nregion = \"{REGION}\"\n")
}

/// The folder that holds the config folders of the backends of one update: beside the copy of the commit in the download folder.
fn folders(h: &Home, sha: &str) -> PathBuf {
    h.downloads
        .canonicalize()
        .unwrap()
        .join(format!("ham-update-{}-backends", &sha[..12]))
}

/// Moves each stand-in stage to `newest` once the stand-in setup has recorded a run with its address, as a deploy does.
fn deploys(h: &Home, stages: &[Arc<Fake>], newest: &str) -> Arc<AtomicBool> {
    let stop = Arc::new(AtomicBool::new(false));
    let (record, stages, newest, until) = (
        h.record.clone(),
        stages.to_vec(),
        newest.to_string(),
        Arc::clone(&stop),
    );
    tokio::spawn(async move {
        let mut moved = vec![false; stages.len()];
        while !until.load(Ordering::SeqCst) {
            let seen = std::fs::read_to_string(&record).unwrap_or_default();
            for (i, s) in stages.iter().enumerate() {
                if !moved[i] && seen.contains(&s.endpoint) {
                    *s.faults.backend_header.lock().unwrap() = BackendHeader::Value(newest.clone());
                    moved[i] = true;
                }
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
        }
    });
    stop
}

fn at(fake: &Fake, version: &str) {
    *fake.faults.backend_header.lock().unwrap() = BackendHeader::Value(version.to_string());
}

fn api(fake: &Fake) -> Api<HttpsPlane> {
    Api::new(Arc::new(
        HttpsPlane::new(&fake.endpoint, Signer::new(REGION, creds())).unwrap(),
    ))
    .with_retry(Retry {
        attempts: 2,
        base: Duration::from_millis(10),
    })
}

async fn new_run(fake: &Fake, prompt: &str) -> String {
    let req = serde_json::from_value::<harness_protocol::api::v1::StartDirectRunRequest>(
        json!({"prompt": prompt, "target": {"mode": "s3-only"}, "model": support::MODEL}),
    )
    .unwrap();
    api(fake)
        .start_direct_run(&req, &format!("k-{}", prompt.replace(' ', "-")))
        .await
        .unwrap()
        .run_id
}

fn nothing_cancelled(fake: &Fake) {
    for s in fake.mem.seen() {
        assert!(
            !(s.path.ends_with("/cancel") || s.path.ends_with("/input"))
                && (s.method == "GET" || s.path.ends_with("/direct/runs")),
            "an update sends no request that changes a run: {} {}",
            s.method,
            s.path
        );
    }
}

/// An address that refuses every connection for as long as the test process lives.
async fn closed_port() -> String {
    let held = tokio::net::TcpSocket::new_v4().unwrap();
    held.bind(std::net::SocketAddr::from(([127, 0, 0, 1], 0)))
        .unwrap();
    let port = held.local_addr().unwrap().port();
    std::mem::forget(held);
    format!("http://127.0.0.1:{port}/direct")
}

/// The entries of the user's own config folder.
fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

/// The two stand-in stages `work` and `spare` in two tables, the source of `newest` and a home with that config.
async fn two(label: &str, newest: &str) -> (Arc<Fake>, Arc<Fake>, Home, String) {
    let (work, spare) = (Fake::start().await, Fake::start().await);
    let root = support::scratch(&format!("{label}-src"));
    let (repo, sha) = source_repo(&root, newest);
    let config = format!(
        "{}{}",
        table("work", &work.endpoint, "ham-test"),
        table("spare", &spare.endpoint, "ham-test")
    );
    let h = home(label, &url(&repo), &config);
    (work, spare, h, sha)
}

/// The lines `want` are lines of `out`, each whole.
fn has_lines(out: &str, err: &str, want: &[String]) {
    for line in want {
        assert!(
            out.lines().any(|l| l == line),
            "{line:?} missing:\n{out}\n{err}"
        );
    }
}

// ---- --check ---------------------------------------------------------------------------------------------------------------------------------

/// `--check` reads every backend: one line per backend in config order with its version and what an update would do, a backend that does not
/// answer is `not read` with the reason `ham runs` gives, and `--json` has one object per backend.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1270_check_prints_a_line_per_backend_and_one_that_does_not_answer_is_not_read() {
    let newest = next(1);
    let (work, spare) = (Fake::start().await, Fake::start().await);
    at(&spare, &newest);
    let down = closed_port().await;
    let root = support::scratch("i1270-check-src");
    let (repo, sha) = source_repo(&root, &newest);
    let config = format!(
        "{}{}{}",
        table("work", &work.endpoint, "ham-test"),
        table("spare", &spare.endpoint, "ham-test"),
        table("lab", &down, "ham-test")
    );
    let h = home("i1270-check", &url(&repo), &config);
    let ham = Path::new(env!("CARGO_BIN_EXE_ham"));
    let o = run(&h, ham, &["update", "--check"], &[]).await;
    let (out, err) = (text(&o.stdout), text(&o.stderr));
    assert_eq!(o.status.code(), Some(0), "{out}\n{err}");
    let client = ham::version::CLIENT;
    let lines: Vec<&str> = out.lines().collect();
    assert_eq!(lines[0], format!("Installed: ham v{client}"), "{out}");
    assert_eq!(
        lines[1],
        format!("  work: backend v{client}: update to v{newest}"),
        "{out}"
    );
    assert_eq!(
        lines[2],
        format!("  spare: backend v{newest}: up to date"),
        "{out}"
    );
    assert!(
        lines[3].starts_with("  lab: not read: not reachable: "),
        "{out}"
    );
    assert!(
        lines[4].starts_with(&format!("Newest:    v{newest} (commit {}", &sha[..12])),
        "{out}"
    );
    assert!(out.contains("- The newest change."), "{out}");
    assert!(!out.contains("An older change"), "{out}");
    assert!(
        lines.last().unwrap().starts_with(&format!(
            "Run ham update to install v{newest}: the backend work, then ham."
        )),
        "{out}"
    );
    assert!(!err.contains("more than one backend"), "{err}");
    assert!(!h.record.exists(), "--check runs no setup");

    let o = run(&h, ham, &["update", "--check", "--json"], &[]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["client"], json!(client));
    assert!(v.get("backend").is_none(), "{v}");
    assert_eq!(v["newest"], json!(newest));
    assert_eq!(v["commit"], json!(sha));
    assert_eq!(v["updateAvailable"], json!(true));
    assert_eq!(v["changes"][0]["version"], json!(newest));
    let b = v["backends"].as_array().unwrap();
    assert_eq!(b.len(), 3, "{v}");
    assert_eq!(
        b[0],
        json!({"backend": "work", "version": client, "updateAvailable": true, "refusal": null, "error": null})
    );
    assert_eq!(
        b[1],
        json!({"backend": "spare", "version": newest, "updateAvailable": false, "refusal": null, "error": null})
    );
    assert_eq!(b[2]["backend"], json!("lab"));
    assert_eq!(b[2]["version"], Value::Null);
    assert_eq!(b[2]["updateAvailable"], json!(false));
    assert_eq!(b[2]["refusal"], Value::Null);
    assert!(
        b[2]["error"]
            .as_str()
            .unwrap()
            .starts_with("not reachable: "),
        "{v}"
    );
    assert!(
        std::fs::read_dir(&h.downloads).unwrap().next().is_none(),
        "--check leaves nothing in the download folder"
    );
}

// ---- the look of the terminal app ------------------------------------------------------------------------------------------------------------

/// An environment whose config folder holds `config`.
fn env_with(label: &str, config: &str) -> impl Fn(&str) -> Option<String> + use<> {
    let root = support::scratch(label);
    std::fs::create_dir_all(root.join("config/ham")).unwrap();
    std::fs::write(root.join("config/ham/config.toml"), config).unwrap();
    let base = root.join("config").display().to_string();
    move |name| (name == "XDG_CONFIG_HOME").then(|| base.clone())
}

/// The look of the terminal app is on for a config with `[[backend]]` tables: `ham update` can take it.
#[test]
fn i1270_the_look_is_on_for_a_config_with_backend_tables() {
    let source = "file:///srv/mirror/ham.git";
    let endpoint = "https://example.execute-api.us-east-1.amazonaws.com/direct";
    let plain = format!(
        "configVersion = 1\napiEndpoint = \"{endpoint}\"\nregion = \"us-east-1\"\nupdateSource = \"{source}\"\n"
    );
    let lab = table(
        "lab",
        "https://lab.execute-api.us-east-1.amazonaws.com/direct",
        "lab",
    );
    for (what, config) in [
        ("two backends", format!("{plain}{lab}")),
        (
            "one backend in a [[backend]] table",
            format!("configVersion = 1\nupdateSource = \"{source}\"\n{lab}"),
        ),
    ] {
        assert_eq!(
            ham::update::look_source(&env_with("i1270-look", &config)),
            Ok(Some(source.to_string())),
            "{what}"
        );
    }
}

// ---- the update ------------------------------------------------------------------------------------------------------------------------------

/// Two older backends: setup runs twice, in config order, each time with a config folder that holds only that backend's three keys (mode
/// 0600) and a link to the user's own setup folder; the user's `config.toml` keeps its SHA-256; the summary names both and the client.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1270_update_runs_setup_once_per_older_backend_each_with_a_folder_of_its_own() {
    let newest = next(1);
    let (work, spare, h, sha) = two("i1270-both", &newest).await;
    let own_setup = h.root.join("config/ham/setup");
    std::fs::create_dir_all(own_setup.join("111111111111/us-west-2")).unwrap();
    let before = sha256(&h.config());
    let bin = installed(&h);
    let stop = deploys(&h, &[work.clone(), spare.clone()], &newest);
    let o = run(&h, &bin, &["update", "--yes"], &[]).await;
    stop.store(true, Ordering::SeqCst);
    let (out, err) = (text(&o.stdout), text(&o.stderr));
    assert_eq!(o.status.code(), Some(0), "{out}\n{err}");
    let ran = setups(&h);
    assert_eq!(ran.len(), 2, "{ran:?}\n{out}\n{err}");
    let dirs = folders(&h, &sha);
    let prefix = h.root.canonicalize().unwrap();
    let copy = h
        .downloads
        .canonicalize()
        .unwrap()
        .join(format!("ham-update-{}", &sha[..12]));
    for (r, (alias, fake)) in ran.iter().zip([("work", &work), ("spare", &spare)]) {
        assert_eq!(
            r.args,
            format!(
                "--update --prefix {} --yes --wait-for-runs 60",
                prefix.display()
            ),
            "{alias}"
        );
        assert_eq!(r.pwd, copy.display().to_string(), "{alias}");
        assert_eq!(r.xdg, dirs.join(alias).display().to_string(), "{alias}");
        assert_eq!(r.config, only_keys(&fake.endpoint, "ham-test"), "{alias}");
        assert_eq!(r.mode, "600", "{alias}");
        assert_eq!(r.link, own_setup.display().to_string(), "{alias}");
    }
    assert_eq!(
        sha256(&h.config()),
        before,
        "the user's config.toml is never written"
    );
    assert_eq!(
        entries(&h.root.join("config/ham")),
        ["config.toml", "setup"]
    );
    let client = ham::version::CLIENT;
    has_lines(
        &out,
        &err,
        &[
            format!("work: backend v{client} -> v{newest}"),
            format!("spare: backend v{client} -> v{newest}"),
            format!("ham: v{client} -> v{newest}"),
            format!("Updated: ham v{newest} | backends v{newest}."),
        ],
    );
    nothing_cancelled(&work);
    nothing_cancelled(&spare);
}

/// A run of the caller is active on one backend and `--no-wait` waits for none: that backend is reported as refused and the other one is
/// updated; no run is cancelled; the exit code is 7.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1270_a_backend_with_an_active_run_under_no_wait_is_refused_and_the_other_is_updated() {
    let newest = next(1);
    let (work, spare, h, sha) = two("i1270-nowait", &newest).await;
    let id = new_run(&work, "i1270 nowait").await;
    let before = sha256(&h.config());
    let bin = installed(&h);
    let stop = deploys(&h, &[work.clone(), spare.clone()], &newest);
    let o = run(&h, &bin, &["update", "--yes", "--no-wait"], &[]).await;
    stop.store(true, Ordering::SeqCst);
    let (out, err) = (text(&o.stdout), text(&o.stderr));
    assert_eq!(o.status.code(), Some(7), "{out}\n{err}");
    let ran = setups(&h);
    assert_eq!(ran.len(), 1, "{ran:?}");
    assert_eq!(
        ran[0].xdg,
        folders(&h, &sha).join("spare").display().to_string()
    );
    assert!(!ran[0].args.contains("--wait-for-runs"), "{ran:?}");
    let plan = std::fs::read_to_string(format!("{}.plan", h.record.display())).unwrap();
    assert!(
        plan.contains(&format!("xdg {}", folders(&h, &sha).join("work").display())),
        "setup's plan is asked with the folder of the backend whose run is active: {plan}"
    );
    let client = ham::version::CLIENT;
    let refused = out
        .lines()
        .find(|l| l.starts_with("work: not updated: "))
        .unwrap_or_else(|| panic!("{out}\n{err}"));
    assert!(
        refused.contains("1 run(s) are active")
            && refused.contains(&id)
            && refused.contains("--no-wait"),
        "{refused}"
    );
    has_lines(
        &out,
        &err,
        &[
            format!("spare: backend v{client} -> v{newest}"),
            format!("ham: v{client} -> v{newest}"),
        ],
    );
    assert!(!out.contains("Updated:"), "{out}");
    assert_eq!(sha256(&h.config()), before);
    nothing_cancelled(&work);
    nothing_cancelled(&spare);
}

/// A backend whose sign-in has lapsed is reported in the words `ham runs` gives it, by `--check` and by the update, and the other one is
/// updated; the exit code is 7.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1270_a_signed_out_backend_is_reported_and_the_other_is_updated() {
    let newest = next(1);
    let (work, lab) = (Fake::start().await, Fake::start().await);
    let root = support::scratch("i1270-signedout-src");
    let (repo, sha) = source_repo(&root, &newest);
    let config = format!(
        "{}{}",
        table("work", &work.endpoint, "ham-test"),
        table("lab", &lab.endpoint, "lab-out")
    );
    let h = home("i1270-signedout", &url(&repo), &config);
    let ham = Path::new(env!("CARGO_BIN_EXE_ham"));
    let o = run(&h, ham, &["update", "--check"], &[]).await;
    let out = text(&o.stdout);
    assert_eq!(o.status.code(), Some(0), "{out}\n{}", text(&o.stderr));
    assert!(
        out.lines()
            .any(|l| l.starts_with("  lab: not read: sign in needed: ")),
        "{out}"
    );
    let bin = installed(&h);
    let stop = deploys(&h, std::slice::from_ref(&work), &newest);
    let o = run(&h, &bin, &["update", "--yes"], &[]).await;
    stop.store(true, Ordering::SeqCst);
    let (out, err) = (text(&o.stdout), text(&o.stderr));
    assert_eq!(o.status.code(), Some(7), "{out}\n{err}");
    let ran = setups(&h);
    assert_eq!(ran.len(), 1, "{ran:?}");
    assert_eq!(
        ran[0].xdg,
        folders(&h, &sha).join("work").display().to_string()
    );
    assert!(
        out.lines()
            .any(|l| l.starts_with("lab: not updated: sign in needed: ")),
        "{out}\n{err}"
    );
    let client = ham::version::CLIENT;
    has_lines(
        &out,
        &err,
        &[format!("work: backend v{client} -> v{newest}")],
    );
    assert!(
        lab.mem.seen().is_empty(),
        "the signed-out backend was never called"
    );
}

/// One backend is older and the other is up to date: setup runs once, for the older one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1270_one_older_backend_and_one_up_to_date_run_setup_once() {
    let newest = next(1);
    let (work, spare, h, sha) = two("i1270-one", &newest).await;
    at(&work, &newest);
    let bin = installed(&h);
    let stop = deploys(&h, std::slice::from_ref(&spare), &newest);
    let o = run(&h, &bin, &["update", "--yes"], &[]).await;
    stop.store(true, Ordering::SeqCst);
    let (out, err) = (text(&o.stdout), text(&o.stderr));
    assert_eq!(o.status.code(), Some(0), "{out}\n{err}");
    let ran = setups(&h);
    assert_eq!(ran.len(), 1, "{ran:?}");
    assert_eq!(
        ran[0].xdg,
        folders(&h, &sha).join("spare").display().to_string()
    );
    assert_eq!(ran[0].config, only_keys(&spare.endpoint, "ham-test"));
    let client = ham::version::CLIENT;
    has_lines(
        &out,
        &err,
        &[
            format!("work: up to date (v{newest})"),
            format!("spare: backend v{client} -> v{newest}"),
            format!("Updated: ham v{newest} | backends v{newest}."),
        ],
    );
}

/// Every backend is up to date and the client is older: setup runs once, with the folder of the first backend, to install the client. Without
/// a setup folder of the user's own the folder holds no link, and nothing is made in the user's config folder.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1270_backends_up_to_date_and_an_older_client_run_setup_once_with_the_first_folder() {
    let newest = next(1);
    let (work, spare, h, sha) = two("i1270-client", &newest).await;
    at(&work, &newest);
    at(&spare, &newest);
    let before = sha256(&h.config());
    let bin = installed(&h);
    let o = run(&h, &bin, &["update", "--yes"], &[]).await;
    let (out, err) = (text(&o.stdout), text(&o.stderr));
    assert_eq!(o.status.code(), Some(0), "{out}\n{err}");
    let ran = setups(&h);
    assert_eq!(ran.len(), 1, "{ran:?}");
    assert_eq!(
        ran[0].xdg,
        folders(&h, &sha).join("work").display().to_string()
    );
    assert_eq!(ran[0].link, "none", "{ran:?}");
    assert_eq!(entries(&h.root.join("config/ham")), ["config.toml"]);
    assert_eq!(sha256(&h.config()), before);
    let client = ham::version::CLIENT;
    has_lines(
        &out,
        &err,
        &[
            format!("work: up to date (v{newest})"),
            format!("spare: up to date (v{newest})"),
            format!("ham: v{client} -> v{newest}"),
            format!("Updated: ham v{newest} | backends v{newest}."),
        ],
    );
}

/// One backend written as a `[[backend]]` table is updated through a folder of its own too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1270_one_backend_in_a_table_runs_setup_with_its_folder() {
    let newest = next(1);
    let work = Fake::start().await;
    let root = support::scratch("i1270-onetable-src");
    let (repo, sha) = source_repo(&root, &newest);
    let h = home(
        "i1270-onetable",
        &url(&repo),
        &table("work", &work.endpoint, "ham-test"),
    );
    let before = sha256(&h.config());
    let bin = installed(&h);
    let stop = deploys(&h, std::slice::from_ref(&work), &newest);
    let o = run(&h, &bin, &["update", "--yes"], &[]).await;
    stop.store(true, Ordering::SeqCst);
    let (out, err) = (text(&o.stdout), text(&o.stderr));
    assert_eq!(o.status.code(), Some(0), "{out}\n{err}");
    let ran = setups(&h);
    assert_eq!(ran.len(), 1, "{ran:?}");
    assert_eq!(
        ran[0].xdg,
        folders(&h, &sha).join("work").display().to_string()
    );
    assert_eq!(ran[0].config, only_keys(&work.endpoint, "ham-test"));
    assert_eq!(sha256(&h.config()), before);
    let client = ham::version::CLIENT;
    has_lines(
        &out,
        &err,
        &[
            format!("work: backend v{client} -> v{newest}"),
            format!("Updated: ham v{newest} | backends v{newest}."),
        ],
    );
}

/// Setup wrote another endpoint into the folder of a backend than its table holds (a stage that moved): the summary names the backend, the
/// table's value and the new one, and says that the person edits that table; the user's file is not changed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1270_a_stage_that_setup_repointed_is_named_and_the_users_file_is_unchanged() {
    let newest = next(1);
    let (work, spare, h, _) = two("i1270-moved", &newest).await;
    at(&work, &newest);
    let before = sha256(&h.config());
    let bin = installed(&h);
    let moved_to = "https://moved.example.test/direct";
    let stop = deploys(&h, std::slice::from_ref(&spare), &newest);
    let o = run(
        &h,
        &bin,
        &["update", "--yes"],
        &[
            ("I1270_MOVE_FROM", spare.endpoint.as_str()),
            ("I1270_MOVE_TO", moved_to),
        ],
    )
    .await;
    stop.store(true, Ordering::SeqCst);
    let (out, err) = (text(&o.stdout), text(&o.stderr));
    assert_eq!(o.status.code(), Some(0), "{out}\n{err}");
    let said = out
        .lines()
        .find(|l| l.starts_with("spare: setup pointed this backend at "))
        .unwrap_or_else(|| panic!("{out}\n{err}"));
    for part in [
        format!("api_endpoint {moved_to}"),
        format!("your [[backend]] table spare says {}", spare.endpoint),
        "edit the [[backend]] table spare".to_string(),
        "ham changed nothing in it".to_string(),
    ] {
        assert!(said.contains(&part), "{part:?} missing: {said}");
    }
    assert_eq!(
        sha256(&h.config()),
        before,
        "ham changes nothing in the user's file"
    );
}

/// Guard (green before issue 1270 too): a config of top-level keys only runs setup with the user's own config folder, and no folder of a
/// backend is made.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1270_top_level_keys_only_run_setup_with_the_users_own_config_folder() {
    let newest = next(1);
    let work = Fake::start().await;
    let root = support::scratch("i1270-top-src");
    let (repo, sha) = source_repo(&root, &newest);
    let config = format!(
        "apiEndpoint = \"{}\"\nregion = \"{REGION}\"\nawsProfile = \"ham-test\"\n",
        work.endpoint
    );
    let h = home("i1270-top", &url(&repo), &config);
    let bin = installed(&h);
    let stop = deploys(&h, std::slice::from_ref(&work), &newest);
    let o = run(&h, &bin, &["update", "--yes"], &[]).await;
    stop.store(true, Ordering::SeqCst);
    let (out, err) = (text(&o.stdout), text(&o.stderr));
    assert_eq!(o.status.code(), Some(0), "{out}\n{err}");
    let ran = setups(&h);
    assert_eq!(ran.len(), 1, "{ran:?}");
    assert_eq!(ran[0].xdg, h.root.join("config").display().to_string());
    assert!(
        out.contains(&format!("Updated: ham v{newest} | backend v{newest}.")),
        "{out}"
    );
    assert!(
        !h.downloads
            .join(format!("ham-update-{}-backends", &sha[..12]))
            .exists(),
        "no folder of a backend"
    );
}

/// Ctrl-C while setup runs: setup ends with 4 (cancelled), and the update stops there, with no further backend, as an update of one stage
/// stops. The exit code is setup's 4.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1270_a_setup_that_was_cancelled_stops_the_update_before_the_next_backend() {
    let newest = next(1);
    let (work, spare, h, _) = two("i1270-cancelled", &newest).await;
    let bin = installed(&h);
    let o = run(&h, &bin, &["update", "--yes"], &[("I1270_SETUP_EXIT", "4")]).await;
    let (out, err) = (text(&o.stdout), text(&o.stderr));
    assert_eq!(o.status.code(), Some(4), "{out}\n{err}");
    let ran = setups(&h);
    assert_eq!(ran.len(), 1, "no setup after the cancelled one: {ran:?}");
    assert!(
        out.lines()
            .any(|l| l == "spare: not updated: the update was stopped before this backend"),
        "{out}\n{err}"
    );
    nothing_cancelled(&work);
    nothing_cancelled(&spare);
}

// ---- the review of issue 1270 (i1270fix_) ----------------------------------------------------------------------------------------------

/// The lines of standard error that speak of a newly installed ham: the client check after a setup.
fn new_ham_lines(err: &str) -> Vec<&str> {
    err.lines().filter(|l| l.contains("the new ham")).collect()
}

/// The client is older and the only older backend's setup stops with 7 before the update (someone else's run is active on that stage):
/// no setup took effect, so the client is not checked, no line names a new ham, the client line says `not updated`, and the exit code is 7.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1270fix_a_setup_that_stopped_with_7_counts_as_no_setup_and_the_exit_is_7() {
    let newest = next(1);
    let (work, _spare, h, _) = two("i1270fix-seven", &newest).await;
    at(&work, &newest);
    let bin = installed(&h);
    let o = run(
        &h,
        &bin,
        &["update", "--yes"],
        &[("I1270_SETUP_EARLY", "7")],
    )
    .await;
    let (out, err) = (text(&o.stdout), text(&o.stderr));
    assert_eq!(setups(&h).len(), 1, "{out}\n{err}");
    assert_eq!(new_ham_lines(&err), Vec::<&str>::new(), "{out}\n{err}");
    let client = ham::version::CLIENT;
    has_lines(&out, &err, &[format!("ham: v{client}, not updated")]);
    assert!(
        out.lines()
            .any(|l| l.starts_with("spare: not updated: setup.sh --update stopped with exit 7")),
        "{out}\n{err}"
    );
    assert_eq!(o.status.code(), Some(7), "{out}\n{err}");
}

/// A setup that was cancelled (4) or failed before the update (5) took no effect either: the client is not checked and no line names a new
/// ham; the exit code stays setup's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1270fix_a_cancelled_or_failed_setup_counts_as_no_setup_for_the_client_check() {
    let newest = next(1);
    let client = ham::version::CLIENT;
    for code in ["4", "5"] {
        let (work, _spare, h, _) = two(&format!("i1270fix-early{code}"), &newest).await;
        at(&work, &newest);
        let bin = installed(&h);
        let o = run(
            &h,
            &bin,
            &["update", "--yes"],
            &[("I1270_SETUP_EARLY", code)],
        )
        .await;
        let (out, err) = (text(&o.stdout), text(&o.stderr));
        assert_eq!(setups(&h).len(), 1, "{code}: {out}\n{err}");
        assert_eq!(
            new_ham_lines(&err),
            Vec::<&str>::new(),
            "{code}: {out}\n{err}"
        );
        has_lines(&out, &err, &[format!("ham: v{client}, not updated")]);
        assert_eq!(
            o.status.code(),
            Some(code.parse().unwrap()),
            "{code}: {out}\n{err}"
        );
    }
}

/// The client is older and no backend could be read: no setup runs, and the client line says `not updated`, never `up to date`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1270fix_no_backend_read_and_an_older_client_say_not_updated() {
    let newest = next(1);
    let (one, other) = (closed_port().await, closed_port().await);
    let root = support::scratch("i1270fix-noread-src");
    let (repo, _) = source_repo(&root, &newest);
    let config = format!(
        "{}{}",
        table("work", &one, "ham-test"),
        table("spare", &other, "ham-test")
    );
    let h = home("i1270fix-noread", &url(&repo), &config);
    let bin = installed(&h);
    let o = run(&h, &bin, &["update", "--yes"], &[]).await;
    let (out, err) = (text(&o.stdout), text(&o.stderr));
    assert!(!h.record.exists(), "no setup runs: {out}\n{err}");
    let client = ham::version::CLIENT;
    has_lines(&out, &err, &[format!("ham: v{client}, not updated")]);
    assert!(
        !out.lines()
            .any(|l| l.starts_with("ham: ") && l.contains("up to date")),
        "{out}\n{err}"
    );
    assert_eq!(o.status.code(), Some(7), "{out}\n{err}");
}

/// Every version is right after setups that ended with 3 (ham doctor found a problem) or 8 (the runner was not removed): the update exits
/// with that code, as the update of one stage passes setup's code through.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1270fix_a_setup_that_ended_3_or_8_gives_that_code_when_every_version_is_right() {
    let newest = next(1);
    for code in ["3", "8"] {
        let (work, spare, h, _) = two(&format!("i1270fix-done{code}"), &newest).await;
        let bin = installed(&h);
        let stop = deploys(&h, &[work.clone(), spare.clone()], &newest);
        let o = run(
            &h,
            &bin,
            &["update", "--yes"],
            &[("I1270_SETUP_EXIT", code)],
        )
        .await;
        stop.store(true, Ordering::SeqCst);
        let (out, err) = (text(&o.stdout), text(&o.stderr));
        assert_eq!(setups(&h).len(), 2, "{code}: {out}\n{err}");
        has_lines(
            &out,
            &err,
            &[format!("Updated: ham v{newest} | backends v{newest}.")],
        );
        assert_eq!(
            o.status.code(),
            Some(code.parse().unwrap()),
            "{code}: {out}\n{err}"
        );
    }
}

/// Two setups install different client bytes, and the client they leave reports another version: setup kept the first setup's client as
/// `ham.prev`, yet the client that ran before the update is put back, byte for byte, and the exit code is 3.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1270fix_two_setups_with_different_clients_still_put_back_the_client_that_ran() {
    let newest = next(1);
    let (work, spare, h, sha) = two("i1270fix-twoclients", &newest).await;
    let bin = installed(&h);
    let ran_before = sha256(Path::new(env!("CARGO_BIN_EXE_ham")));
    let stop = deploys(&h, &[work.clone(), spare.clone()], &newest);
    let o = run(
        &h,
        &bin,
        &["update", "--yes"],
        &[
            ("I1270_INSTALL_VERSION", "9.99"),
            ("I1270_INSTALL_MARK", "1"),
        ],
    )
    .await;
    stop.store(true, Ordering::SeqCst);
    let (out, err) = (text(&o.stdout), text(&o.stderr));
    assert_eq!(setups(&h).len(), 2, "{out}\n{err}");
    assert_ne!(
        sha256(&h.root.join("bin/ham.prev")),
        ran_before,
        "the stand-in kept the first setup's client as ham.prev"
    );
    assert_eq!(
        sha256(&bin),
        ran_before,
        "the client that ran is back: {out}\n{err}"
    );
    assert!(err.contains("restored"), "{out}\n{err}");
    // The copy kept before the first setup, and its SHA-256 beside it, in the folder of the backends.
    let kept = folders(&h, &sha).join(ham::update::KEPT_CLIENT);
    assert_eq!(sha256(&kept), ran_before);
    let sum = std::fs::read_to_string(
        folders(&h, &sha).join(format!("{}.sha256", ham::update::KEPT_CLIENT)),
    )
    .unwrap();
    assert!(sum.starts_with(&ran_before), "{sum}");
    assert_eq!(o.status.code(), Some(3), "{out}\n{err}");
}

/// Issue 1270: the running ham cannot be read (mode 0111: it runs, but its bytes cannot be hashed). No copy is kept, and the
/// warning says that no client can be put back, since nothing can be compared with the client that ran; it does not promise `ham.prev`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1270fix_an_unreadable_running_ham_is_said_and_nothing_is_promised_back() {
    use std::os::unix::fs::PermissionsExt;
    let newest = next(1);
    let (work, spare, h, sha) = two("i1270fix-unreadable", &newest).await;
    let bin_dir = h.root.join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let bin = bin_dir.join("ham");
    std::fs::copy(env!("CARGO_BIN_EXE_ham"), &bin).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o111)).unwrap();
    let stop = deploys(&h, &[work.clone(), spare.clone()], &newest);
    let o = run(&h, &bin, &["update", "--yes"], &[]).await;
    stop.store(true, Ordering::SeqCst);
    let _ = std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755));
    let (out, err) = (text(&o.stdout), text(&o.stderr));
    assert_eq!(setups(&h).len(), 2, "{out}\n{err}");
    let line = err
        .lines()
        .find(|l| l.contains("could not be read"))
        .unwrap_or_else(|| panic!("no warning about the running ham:\n{err}"));
    assert!(line.contains("no copy of it is kept"), "{line}");
    assert!(line.contains("no client can be put back"), "{line}");
    assert!(!line.contains("only the ham.prev"), "{line}");
    assert!(!folders(&h, &sha).join(ham::update::KEPT_CLIENT).exists());
}

/// Review of issue 1270 (a guard: the base gives the same): the first backend's setup ends with 3 (it took effect) and the second's fails
/// with 5 before it changes anything: the failing setup's code wins over setup's 3, and the client the first setup installed is still checked.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1270fix_a_failed_setup_after_one_that_ended_3_keeps_the_failing_code() {
    let newest = next(1);
    let (work, spare, h, _) = two("i1270fix-3then5", &newest).await;
    let bin = installed(&h);
    let stop = deploys(&h, &[work.clone(), spare.clone()], &newest);
    let o = run(
        &h,
        &bin,
        &["update", "--yes"],
        &[("I1270_SETUP_EXIT", "3"), ("I1270_SPARE_EARLY", "5")],
    )
    .await;
    stop.store(true, Ordering::SeqCst);
    let (out, err) = (text(&o.stdout), text(&o.stderr));
    assert_eq!(setups(&h).len(), 2, "{out}\n{err}");
    has_lines(
        &out,
        &err,
        &[
            format!("ham: v{} -> v{newest}", ham::version::CLIENT),
            "spare: not updated: setup.sh --update ended with exit 5".to_string(),
        ],
    );
    assert_eq!(o.status.code(), Some(5), "{out}\n{err}");
}

/// Review of issue 1270 (a guard: the base gives the same): the first backend's setup installs the client and the second's stops with 7
/// before the update: the setup that took effect still counts, so the client is checked and reported as updated; the exit code is 7 for
/// the backend that was not updated.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1270fix_a_setup_that_took_effect_still_counts_when_a_later_one_stops_with_7() {
    let newest = next(1);
    let (work, _spare, h, _) = two("i1270fix-0then7", &newest).await;
    let bin = installed(&h);
    let stop = deploys(&h, std::slice::from_ref(&work), &newest);
    let o = run(
        &h,
        &bin,
        &["update", "--yes"],
        &[("I1270_SPARE_EARLY", "7")],
    )
    .await;
    stop.store(true, Ordering::SeqCst);
    let (out, err) = (text(&o.stdout), text(&o.stderr));
    assert_eq!(setups(&h).len(), 2, "{out}\n{err}");
    let client = ham::version::CLIENT;
    has_lines(
        &out,
        &err,
        &[
            format!("work: backend v{client} -> v{newest}"),
            format!("ham: v{client} -> v{newest}"),
        ],
    );
    assert_eq!(o.status.code(), Some(7), "{out}\n{err}");
}

/// Review of issue 1270: the kept copy of the running client is put back only while its SHA-256 is the one taken before the update; a copy
/// that changed is left, the wrong client stays, and the reason names the copy. With the right copy the client that ran is back.
#[test]
fn i1270fix_a_kept_client_whose_checksum_changed_is_not_put_back() {
    use ham::update::{ClientFit, client_fit_kept};
    use std::os::unix::fs::PermissionsExt;
    let root = support::scratch("i1270fix-kept");
    let bin_dir = root.join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    let bin = bin_dir.join("ham");
    let wrong = "#!/bin/sh\necho 'ham v9.99'\n";
    std::fs::write(&bin, wrong).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(bin_dir.join("ham.prev"), "the first setup's client").unwrap();
    let kept = root.join("ham.before-update");
    std::fs::write(&kept, "the client that ran").unwrap();
    let before = sha256(&kept);
    std::fs::write(&kept, "the client that ran, changed").unwrap();
    let fit = client_fit_kept(&bin, "5.16", Some(&before), Some(&kept));
    let ClientFit::NotRestored { reported, why } = fit else {
        panic!("{fit:?}")
    };
    assert_eq!(reported, "9.99");
    assert!(why.contains(&kept.display().to_string()), "{why}");
    assert_eq!(
        std::fs::read_to_string(&bin).unwrap(),
        wrong,
        "the wrong client stays"
    );
    std::fs::write(&kept, "the client that ran").unwrap();
    let fit = client_fit_kept(&bin, "5.16", Some(&before), Some(&kept));
    assert!(matches!(fit, ClientFit::Restored { .. }), "{fit:?}");
    assert_eq!(sha256(&bin), before, "the client that ran is back");
}

/// The slug GitHub gives a heading: lower case, punctuation but `-` and `_` removed, each space a `-`.
fn slug(heading: &str) -> String {
    heading
        .replace('`', "")
        .trim()
        .to_lowercase()
        .chars()
        .filter(|c| c.is_alphanumeric() || *c == '-' || *c == '_' || c.is_whitespace())
        .map(|c| if c.is_whitespace() { '-' } else { c })
        .collect()
}

/// Ids with the 0-based line each stands on.
type Anchors = Vec<(String, usize)>;

/// The headings (slug numbered for repeats as GitHub numbers them, `x`, `x-1`, ..., with their line) and the links to a heading of the page
/// (`](#slug)`, with their line) of a Markdown text. A heading is an ATX heading: one to six `#` then a space or the end of the line (issue
/// 1270: `#hashtag` and `####### seven` are text). A line inside a fence of three or more backticks or tildes, closed by a fence of
/// the same character, is neither.
fn headings_and_links(text: &str) -> (Anchors, Anchors) {
    let mut seen: std::collections::BTreeMap<String, usize> = std::collections::BTreeMap::new();
    let mut headings: Vec<(String, usize)> = Vec::new();
    let mut links: Vec<(String, usize)> = Vec::new();
    let mut fence: Option<char> = None;
    for (n, line) in text.lines().enumerate() {
        let t = line.trim_start();
        let opens = ['`', '~']
            .into_iter()
            .find(|c| t.starts_with(&c.to_string().repeat(3)));
        match (fence, opens) {
            (None, Some(c)) => {
                fence = Some(c);
                continue;
            }
            (Some(f), Some(c)) if f == c => {
                fence = None;
                continue;
            }
            (Some(_), _) => continue,
            (None, None) => {}
        }
        let hashes = line.chars().take_while(|c| *c == '#').count();
        let rest = &line[hashes..];
        if (1..=6).contains(&hashes) && (rest.is_empty() || rest.starts_with(' ')) {
            let s = slug(rest.trim().trim_end_matches('#').trim());
            let k = seen.entry(s.clone()).or_insert(0);
            headings.push((
                if *k == 0 {
                    s.clone()
                } else {
                    format!("{s}-{k}")
                },
                n,
            ));
            *k += 1;
            continue;
        }
        for part in line.split("](#").skip(1) {
            if let Some(anchor) = part.split(')').next() {
                links.push((anchor.to_string(), n));
            }
        }
    }
    (headings, links)
}

/// Issue 1270: the reader of [`headings_and_links`] takes only ATX headings and skips the lines of a `~~~` fence too.
#[test]
fn i1270fix_the_guide_reader_takes_atx_headings_and_both_fences() {
    let text = "# Top\n#hashtag is text\n####### seven is text\n~~~\n# not a heading [x](#gone)\n```\n~~~\n## Two ##\nsee [t](#two)\n```\n# in a backtick fence\n```\n#\n";
    let (headings, links) = headings_and_links(text);
    let ids: Vec<&str> = headings.iter().map(|(id, _)| id.as_str()).collect();
    assert_eq!(ids, ["top", "two", ""], "{headings:?}");
    assert_eq!(links, [("two".to_string(), 8)], "{links:?}");
}

/// Review of issue 1270: every link of the user guide to one of its own headings (`](#slug)`) names a heading of the page, and never the
/// section the link sits in. The guide had two headings "Several backends", so the link meant for the update of several backends
/// (`#several-backends-1`) landed on the section it was written in. The rule holds for any valid guide; it pins no wording.
#[test]
fn i1270fix_the_guide_links_the_update_of_several_backends_to_that_section() {
    let guide = std::fs::read_to_string(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../docs/user-guide.md"
    ))
    .unwrap();
    let (headings, links) = headings_and_links(&guide);
    assert!(!links.is_empty(), "the guide links its own headings");
    for (anchor, n) in &links {
        let at = headings
            .iter()
            .find(|(id, _)| id == anchor)
            .map(|(_, at)| *at)
            .unwrap_or_else(|| panic!("line {}: #{anchor} is no heading of the guide", n + 1));
        let own = headings.iter().rev().find(|(_, h)| h < n).map(|(_, h)| *h);
        assert_ne!(
            Some(at),
            own,
            "line {}: #{anchor} is the section the link sits in",
            n + 1
        );
    }
}
