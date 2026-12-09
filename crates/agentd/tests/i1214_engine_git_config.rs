//! Issue 1214: the engine's safe folders for git live in its home's `.gitconfig`, not in git's variables.
//!
//! simple-git 4.1 and newer refuse a task whose `.env()` holds a variable that starts with `GIT_` and is not named in its allow list, so a
//! project test that spreads `process.env` into `.env()` failed in every run while the engine's environment carried `GIT_CONFIG_COUNT`
//! with its pairs. agentd now writes the three `safe.directory` values of a run (`engine::launch::git_safe_directories`) as a `[safe]`
//! section of the engine's `<home>/.gitconfig`, the file that holds the agent identity, and adds no `GIT_` variable to the engine's
//! environment. These tests run the driver in process against the fake AWS and the fake engine, which writes down its environment, and
//! the standalone launch of both engines, and then run real git with exactly that environment. No AWS call is made.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::engine::launch::{Launch, Standalone, standalone};
use common::{git, repo_root, scratch};
use direct_support::{Direct, Opts};
use std::collections::BTreeMap;
use std::path::Path;
use std::process::{Command, Output};

const ENGINES: [&str; 2] = ["cline", "opencode"];
const REFUSED: &str = "dubious ownership";
/// git's own switch (its test suite uses it): every path counts as another user's, so only `safe.directory` decides.
const OTHER_OWNER: &str = "GIT_TEST_ASSUME_DIFFERENT_OWNER";

/// The environment the fake engine was started with, as it wrote it down.
fn engine_env(d: &Direct) -> BTreeMap<String, String> {
    d.engine_probe()
        .lines()
        .skip_while(|l| *l != "--- env")
        .skip(1)
        .take_while(|l| !l.starts_with("---"))
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect()
}

/// git as the engine's shell runs it: the engine's environment and nothing else, `PATH` from the test to find git, no system
/// configuration (the worker image has none) and `extra` last.
fn git_as_engine(
    env: &BTreeMap<String, String>,
    dir: &Path,
    args: &[&str],
    extra: &[(&str, &str)],
) -> Output {
    Command::new("git")
        .args(args)
        .current_dir(dir)
        .env_clear()
        .envs(env)
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env("LANG", "C.UTF-8")
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .envs(extra.iter().copied())
        .output()
        .unwrap()
}

fn lines(o: &Output) -> Vec<String> {
    String::from_utf8_lossy(&o.stdout)
        .lines()
        .map(str::to_string)
        .collect()
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).trim().to_string()
}

/// `git config --global --get-all safe.directory` in the environment: its exit code and the values, one per line.
fn global_safe(
    env: &BTreeMap<String, String>,
    extra: &[(&str, &str)],
) -> (Option<i32>, Vec<String>) {
    let o = git_as_engine(
        env,
        Path::new("/"),
        &["config", "--global", "--get-all", "safe.directory"],
        extra,
    );
    (o.status.code(), lines(&o))
}

/// The keys of `env` that start with `GIT_`.
fn git_keys(env: &BTreeMap<String, String>) -> Vec<&String> {
    env.keys().filter(|k| k.starts_with("GIT_")).collect()
}

/// The launch agentd builds for `engine` in a scratch folder: the repository at `<root>/repo`, the temp folder at
/// `<root>/tmp` and the home at `<root>/home`.
fn launch_of(engine: &str, root: &Path) -> Launch {
    standalone(&Standalone {
        engine,
        profiles_dir: &repo_root().join("engine/profiles"),
        root,
        model: "anthropic.claude-sonnet-5-5",
        region: "us-west-2",
        command_timeout_s: None,
        endpoint: None,
        idle_timeout: None,
    })
    .unwrap()
}

/// The three values for a run with `repo` and `tmp`, in their order.
fn three(repo: &Path, tmp: &Path) -> Vec<String> {
    let (repo, tmp) = (repo.display(), tmp.display());
    vec![format!("{repo}"), format!("{repo}/*"), format!("{tmp}/*")]
}

#[tokio::test(flavor = "multi_thread")]
async fn i1214_a_direct_runs_engine_environment_holds_no_git_variable() {
    let d = Direct::start(Opts::default()).await;
    d.invoke().await;
    let env = engine_env(&d);
    assert!(env.contains_key("HOME"), "the probe wrote the environment");
    assert_eq!(
        git_keys(&env),
        Vec::<&String>::new(),
        "the engine's environment holds a GIT_ variable: simple-git 4.1 refuses a task whose .env() carries one"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn i1214_git_reads_the_three_safe_folders_from_the_engines_home() {
    let d = Direct::start(Opts::default()).await;
    d.invoke().await;
    let mut env = engine_env(&d);
    // Only the home answers: with the variables of the base commit gone, git must find the values in `<home>/.gitconfig`.
    env.retain(|k, _| !k.starts_with("GIT_"));
    let wanted = three(&d.worktree(), &d.agent_data().join("tmp"));
    assert_eq!(
        global_safe(&env, &[]),
        (Some(0), wanted),
        "git config --global --get-all safe.directory with the engine's environment (HOME {:?})",
        env.get("HOME")
    );
}

#[test]
fn i1214_the_standalone_launch_of_both_engines_gives_the_same_result() {
    for engine in ENGINES {
        let root = scratch(&format!("i1214-launch-{engine}"));
        let launch = launch_of(engine, &root);
        assert_eq!(git_keys(&launch.env), Vec::<&String>::new(), "{engine}");
        assert_eq!(
            global_safe(&launch.env, &[]),
            (Some(0), three(&root.join("repo"), &root.join("tmp"))),
            "{engine}"
        );
    }
}

#[test]
fn i1214_a_command_with_its_own_count_keeps_the_runs_values() {
    for engine in ENGINES {
        let root = scratch(&format!("i1214-own-{engine}"));
        let launch = launch_of(engine, &root);
        git(&launch.cwd, &["init", "-q", "-b", "main"]);
        // The command's own sequence of git settings, as a test helper or a tool brings it.
        let own = [
            (OTHER_OWNER, "1"),
            ("GIT_CONFIG_COUNT", "1"),
            ("GIT_CONFIG_KEY_0", "core.abbrev"),
            ("GIT_CONFIG_VALUE_0", "12"),
        ];
        let o = git_as_engine(&launch.env, &launch.cwd, &["status", "--porcelain"], &own);
        assert!(
            o.status.success(),
            "{engine}: a command with its own GIT_CONFIG_COUNT lost the run's values: {}",
            stderr(&o)
        );
        assert_eq!(
            global_safe(&launch.env, &own[1..]),
            (Some(0), three(&root.join("repo"), &root.join("tmp"))),
            "{engine}"
        );
    }
}

/// The per-command way back to git's owner check: `git -c safe.directory= <command>`. An empty value resets git's list
/// (Documentation/config/safe.adoc). This one passes on the base commit too: git applies the `GIT_CONFIG_COUNT` pairs before `-c`.
#[test]
fn i1214_an_empty_safe_directory_on_the_command_line_brings_back_the_owner_check() {
    for engine in ENGINES {
        let root = scratch(&format!("i1214-reset-{engine}"));
        let launch = launch_of(engine, &root);
        git(&launch.cwd, &["init", "-q", "-b", "main"]);
        let other = [(OTHER_OWNER, "1")];
        // The trigger: with the run's values git works in the repository although every path counts as another user's.
        let o = git_as_engine(&launch.env, &launch.cwd, &["status", "--porcelain"], &other);
        assert!(
            o.status.success(),
            "{engine}: TRIGGER NOT PRESENT: {}",
            stderr(&o)
        );
        let o = git_as_engine(
            &launch.env,
            &launch.cwd,
            &["-c", "safe.directory=", "status"],
            &other,
        );
        assert!(
            !o.status.success() && stderr(&o).contains(REFUSED),
            "{engine}: git -c safe.directory= status was not refused: {o:?}"
        );
    }
}

/// A command that names its own `HOME` or `GIT_CONFIG_GLOBAL` (or its own `HOME` and `XDG_CONFIG_HOME`) runs without the run's values:
/// git reads no `~/.gitconfig` of the engine's home for it. A command that names only its own `XDG_CONFIG_HOME` keeps them: git reads
/// `$XDG_CONFIG_HOME/git/config` beside `~/.gitconfig`, not in its place (the OpenCode profile sets `XDG_CONFIG_HOME`).
#[test]
fn i1214_a_command_that_names_its_own_home_or_global_file_runs_without_the_values() {
    for engine in ENGINES {
        let root = scratch(&format!("i1214-home-{engine}"));
        let launch = launch_of(engine, &root);
        git(&launch.cwd, &["init", "-q", "-b", "main"]);
        let other_home = root.join("other-home");
        std::fs::create_dir_all(&other_home).unwrap();
        let home = other_home.display().to_string();
        let mut by_home = launch.env.clone();
        by_home.retain(|k, _| !k.starts_with("GIT_"));
        // The trigger: without anything of the command's own git works in the repository with the run's values.
        let o = git_as_engine(
            &by_home,
            &launch.cwd,
            &["status", "--porcelain"],
            &[(OTHER_OWNER, "1")],
        );
        assert!(
            o.status.success(),
            "{engine}: TRIGGER NOT PRESENT: {}",
            stderr(&o)
        );
        for (name, extra) in [
            ("its own HOME", vec![("HOME", home.as_str())]),
            (
                "GIT_CONFIG_GLOBAL=/dev/null",
                vec![("GIT_CONFIG_GLOBAL", "/dev/null")],
            ),
            (
                "its own HOME and XDG_CONFIG_HOME",
                vec![("HOME", home.as_str()), ("XDG_CONFIG_HOME", home.as_str())],
            ),
        ] {
            let o = git_as_engine(
                &by_home,
                &launch.cwd,
                &["status", "--porcelain"],
                &[&[(OTHER_OWNER, "1")][..], &extra[..]].concat(),
            );
            assert!(
                !o.status.success() && stderr(&o).contains(REFUSED),
                "{engine}: a command with {name} still read the run's values: {o:?}"
            );
            assert_eq!(
                global_safe(&by_home, &extra),
                (Some(1), vec![]),
                "{engine}: {name}"
            );
        }
        // Only its own XDG_CONFIG_HOME: the home's file is still read.
        let xdg = [("XDG_CONFIG_HOME", home.as_str())];
        let o = git_as_engine(
            &by_home,
            &launch.cwd,
            &["status", "--porcelain"],
            &[(OTHER_OWNER, "1"), xdg[0]],
        );
        assert!(
            o.status.success(),
            "{engine}: a command with only its own XDG_CONFIG_HOME lost the run's values: {}",
            stderr(&o)
        );
        assert_eq!(
            global_safe(&by_home, &xdg),
            (Some(0), three(&root.join("repo"), &root.join("tmp"))),
            "{engine}"
        );
    }
}

/// The values are written in git's own quoting: a `"` and a `\` in a folder's name reach git as they are. A folder whose name holds a
/// line break cannot be written as a value: it is left out, and the identity is written all the same.
#[test]
fn i1214_the_values_are_quoted_and_a_value_with_a_line_break_is_left_out() {
    for engine in ENGINES {
        let quoted = scratch(&format!("i1214-quote-{engine}")).join("a \"b\" c\\d; #e");
        let launch = launch_of(engine, &quoted);
        let mut env = launch.env.clone();
        env.retain(|k, _| !k.starts_with("GIT_"));
        assert_eq!(
            global_safe(&env, &[]),
            (Some(0), three(&quoted.join("repo"), &quoted.join("tmp"))),
            "{engine}"
        );

        let broken = scratch(&format!("i1214-break-{engine}")).join("line\nbreak");
        let launch = launch_of(engine, &broken);
        let mut env = launch.env.clone();
        env.retain(|k, _| !k.starts_with("GIT_"));
        assert_eq!(global_safe(&env, &[]), (Some(1), vec![]), "{engine}");
        let name = git_as_engine(
            &env,
            Path::new("/"),
            &["config", "--global", "--get", "user.name"],
            &[],
        );
        assert_eq!(lines(&name), ["ham agent"], "{engine}: {}", stderr(&name));
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn i1214_a_gitconfig_already_in_the_engines_home_is_kept_and_gives_the_safe_folders() {
    let d = Direct::start(Opts::default()).await;
    // The run's home as an earlier invocation left it: the engine changed its own global file there.
    let home = d.agent_data().join("home");
    std::fs::create_dir_all(&home).unwrap();
    let earlier = "[user]\n\tname = earlier engine\n\temail = earlier@example.invalid\n";
    std::fs::write(home.join(".gitconfig"), earlier).unwrap();
    d.invoke().await;
    assert_eq!(
        std::fs::read_to_string(home.join(".gitconfig")).unwrap(),
        earlier,
        "the file is kept byte for byte"
    );
    let env = engine_env(&d);
    assert_eq!(git_keys(&env), Vec::<&String>::new());
    assert_eq!(
        global_safe(&env, &[]),
        (Some(1), vec![]),
        "the kept file names no safe folder, and nothing else adds one"
    );
    let log = d.log.lines();
    assert!(
        log.iter().any(|l| l
            .contains("direct engine git identity: the engine's home keeps its own .gitconfig")),
        "the identity line stays: {log:?}"
    );
    assert!(
        log.iter().any(|l| l.contains(
            "direct engine git safe folders: they come from the engine's own .gitconfig as it stands"
        )),
        "the log says where the safe folders come from: {log:?}"
    );
}

/// The host's file calls, but the write puts down the first half of the bytes and is then refused, or the close is refused.
#[derive(Debug)]
struct Refused {
    at_close: bool,
}

impl agentd::checked_write::FileCalls for Refused {
    fn write(&self, file: &mut std::fs::File, bytes: &[u8]) -> std::io::Result<()> {
        use std::io::Write as _;
        if self.at_close {
            return file.write_all(bytes);
        }
        file.write_all(&bytes[..bytes.len() / 2])?;
        Err(std::io::Error::from_raw_os_error(28))
    }

    fn close(&self, file: std::fs::File) -> std::io::Result<()> {
        drop(file);
        if self.at_close {
            return Err(std::io::Error::from_raw_os_error(28));
        }
        Ok(())
    }
}

#[test]
fn i1214_a_refused_write_of_the_engines_gitconfig_leaves_no_half_file_and_a_missing_home_is_an_error()
 {
    use agentd::checked_write::Host;
    use agentd::workspace::{GlobalIdentity, write_engine_gitconfig};
    use std::os::unix::fs::PermissionsExt as _;
    let d = scratch("i1214-refused");
    let safe = three(&d.join("repo"), &d.join("tmp"));
    for at_close in [false, true] {
        let home = d.join(format!("home-{at_close}"));
        std::fs::create_dir_all(&home).unwrap();
        let err = write_engine_gitconfig(&Refused { at_close }, &home, &safe).unwrap_err();
        assert_eq!(err.raw_os_error(), Some(28), "the refusal is the answer");
        assert!(
            std::fs::symlink_metadata(home.join(".gitconfig")).is_err(),
            "a refused write (at close: {at_close}) leaves nothing that a later invocation would keep"
        );
        // The next invocation of the run writes the whole file, mode 0644, and a later one keeps it.
        assert_eq!(
            write_engine_gitconfig(&Host, &home, &safe).unwrap(),
            GlobalIdentity::Written
        );
        let file = home.join(".gitconfig");
        assert_eq!(
            std::fs::metadata(&file).unwrap().permissions().mode() & 0o777,
            0o644
        );
        let before = std::fs::read(&file).unwrap();
        assert_eq!(
            write_engine_gitconfig(&Host, &home, &safe[..1]).unwrap(),
            GlobalIdentity::Kept
        );
        assert_eq!(std::fs::read(&file).unwrap(), before);
        let env: BTreeMap<String, String> =
            [("HOME".to_string(), home.display().to_string())].into();
        assert_eq!(global_safe(&env, &[]), (Some(0), safe.clone()));
    }
    // Only an entry already at the path is kept; any other error of the create is the answer.
    let missing = d.join("no-such-home");
    let err = write_engine_gitconfig(&Host, &missing, &safe).unwrap_err();
    assert_eq!(err.kind(), std::io::ErrorKind::NotFound);
    assert!(
        std::fs::symlink_metadata(&missing).is_err(),
        "nothing is made"
    );
}

/// A child of a tool of the engine's tool server gets the environment `CleanLaunch` keeps (`CLEAN_ENV_KEEP`), which holds `HOME`, so git in
/// it reads the run's values from the engine's home, as the engine's own commands do.
#[test]
fn i1214_a_child_of_a_tool_server_tool_reads_the_values() {
    use agentd::direct::hooks::CleanLaunch;
    for engine in ENGINES {
        let root = scratch(&format!("i1214-tool-{engine}"));
        let launch = launch_of(engine, &root);
        git(&launch.cwd, &["init", "-q", "-b", "main"]);
        let child = CleanLaunch::new(
            &launch.env,
            launch.cwd.clone(),
            vec![],
            root.join("data"),
            None,
        );
        assert_eq!(git_keys(child.env()), Vec::<&String>::new(), "{engine}");
        let o = git_as_engine(
            child.env(),
            &launch.cwd,
            &["status", "--porcelain"],
            &[(OTHER_OWNER, "1")],
        );
        assert!(
            o.status.success(),
            "{engine}: git in a tool's child lost the run's values: {}",
            stderr(&o)
        );
        assert_eq!(
            global_safe(child.env(), &[]),
            (Some(0), three(&root.join("repo"), &root.join("tmp"))),
            "{engine}"
        );
    }
}

/// The process git starts to serve a local `ls-remote`, fetch or clone keeps `HOME`, so it reads the engine's `<home>/.gitconfig`, where
/// the run's values are; it never got git's `GIT_CONFIG_COUNT` pairs. git 2.50.1 serves a local source without the owner check, so the
/// test shows the read with a setting that only the serving process applies (`uploadpack.hiderefs`), added to the launch's file.
#[test]
fn i1214_the_process_that_serves_a_local_source_reads_the_engines_home() {
    for engine in ENGINES {
        let root = scratch(&format!("i1214-serve-{engine}"));
        let launch = launch_of(engine, &root);
        let src = root.join("tmp/src");
        std::fs::create_dir_all(&src).unwrap();
        git(&src, &["init", "-q", "-b", "main"]);
        git(&src, &["commit", "-q", "--allow-empty", "-m", "one"]);
        git(&src, &["branch", "hidden"]);
        let refs = |env: &BTreeMap<String, String>, extra: &[(&str, &str)]| {
            let o = git_as_engine(env, &root, &["ls-remote", src.to_str().unwrap()], extra);
            assert!(o.status.success(), "{engine}: {}", stderr(&o));
            lines(&o)
                .iter()
                .filter_map(|l| l.split('\t').nth(1).map(str::to_string))
                .collect::<Vec<_>>()
        };
        // The trigger: the same setting in git's variables does not reach the serving process.
        let pairs = [
            ("GIT_CONFIG_COUNT", "1"),
            ("GIT_CONFIG_KEY_0", "uploadpack.hiderefs"),
            ("GIT_CONFIG_VALUE_0", "refs/heads/hidden"),
        ];
        assert!(
            refs(&launch.env, &pairs).contains(&"refs/heads/hidden".to_string()),
            "{engine}: TRIGGER NOT PRESENT: the serving process read git's variables"
        );
        let file = Path::new(&launch.env["HOME"]).join(".gitconfig");
        let o = Command::new("git")
            .args(["config", "--file"])
            .arg(&file)
            .args(["--add", "uploadpack.hiderefs", "refs/heads/hidden"])
            .output()
            .unwrap();
        assert!(o.status.success(), "{o:?}");
        assert_eq!(
            refs(&launch.env, &[]),
            ["HEAD", "refs/heads/main"],
            "{engine}: the serving process did not read the engine's home"
        );
        assert_eq!(
            global_safe(&launch.env, &[]),
            (Some(0), three(&root.join("repo"), &root.join("tmp"))),
            "{engine}: the values stay beside the added setting"
        );
    }
}
