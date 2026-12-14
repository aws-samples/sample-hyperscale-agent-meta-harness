//! Issue 524: the engine profile of Codex (`engine/profiles/codex.toml`). Codex reaches the ACP client through its adapter codex-acp, so the
//! profile launches the adapter's bundle with the image's pinned Node, pins that bundle in `[binary]` and names the second artifact of the pair,
//! the Codex binary the adapter starts, in `[env]` (`CODEX_PATH`). `EngineBinary` holds one path and one hash, so the Codex binary's hash stays in
//! `engine/lock.toml` [codex], `engine/sources/codex.toml` and the image's `sha256sum -c` line; `profile_problems` holds the profile to all of
//! them, and the tests that feed it a changed copy show that a member of the pair that moves alone is reported. The profile carries no
//! credential, removes the keys the adapter would log in with, and names no OpenAI host.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

use harness_core::engine_profile::load_profile;
use harness_protocol::engine_profile::{CancelMethod, EngineProfile, RowClass, StdinMode};
use std::path::PathBuf;

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn read(rel: &str) -> String {
    let path = root().join(rel);
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()))
}

fn toml_file(rel: &str) -> toml::Value {
    toml::from_str(&read(rel)).unwrap_or_else(|e| panic!("{rel}: {e}"))
}

fn codex() -> EngineProfile {
    load_profile(&root().join("engine/profiles/codex.toml"))
        .unwrap_or_else(|e| panic!("codex: {e}"))
}

/// The string at `path` below `v`, or "" when a table or the key is missing.
fn text(v: &toml::Value, path: &[&str]) -> String {
    let mut cur = v;
    for key in path {
        match cur.get(*key) {
            Some(next) => cur = next,
            None => return String::new(),
        }
    }
    cur.as_str().unwrap_or("").to_string()
}

/// The value of a build variable of the recipe (`  NAME: value`), "" when it is missing.
fn spec_var(recipe: &str, name: &str) -> String {
    recipe
        .lines()
        .find_map(|l| l.trim().strip_prefix(&format!("{name}: ")))
        .unwrap_or("")
        .trim()
        .to_string()
}

/// Where the worker image installs the two artifacts and the Node that runs the bundle (images/worker-python/Dockerfile).
const CODEX_BIN: &str = "/opt/harness/bin/codex";
const BUNDLE: &str = "/opt/harness/engine/codex-acp/index.js";
const NODE: &str = "/opt/harness/gate-tools/lang/bin/node";
/// The variables the adapter or Codex would take a key from (codex-acp README "Runtime options"; root invariant 2).
const KEYS_REMOVED: [&str; 3] = [
    "AWS_BEARER_TOKEN_BEDROCK",
    "OPENAI_API_KEY",
    "CODEX_API_KEY",
];

/// The places the pair is kept, with the profile.
#[derive(Clone)]
struct Places {
    profile: EngineProfile,
    lock: toml::Value,
    codex: toml::Value,
    acp: toml::Value,
    recipe: String,
    dockerfile: String,
}

fn real() -> Places {
    Places {
        profile: codex(),
        lock: toml_file("engine/lock.toml"),
        codex: toml_file("engine/sources/codex.toml"),
        acp: toml_file("engine/sources/codex-acp.toml"),
        recipe: read("images/codebuild/worker-python.yml"),
        dockerfile: read("images/worker-python/Dockerfile"),
    }
}

/// Every difference between the profile and the pair as the lock, the source files, the build recipe and the Dockerfile keep it. Empty when the
/// profile launches exactly the pinned adapter and points it at exactly the pinned Codex.
fn profile_problems(p: &Places) -> Vec<String> {
    let mut out = Vec::new();
    let mut expect = |what: &str, got: &str, want: &str| {
        if got != want {
            out.push(format!("{what} is {got:?}, expected {want:?}"));
        }
    };
    let a_version = text(&p.lock, &["codex-acp", "version"]);
    let a_codex = text(&p.lock, &["codex-acp", "codexVersion"]);
    let a_bundle = text(&p.lock, &["codex-acp", "bundleSha256"]);
    let c_version = text(&p.lock, &["codex", "version"]);
    let c_binary = text(&p.lock, &["codex", "binarySha256"]);
    // The adapter: the profile's version and [binary] are the lock's [codex-acp] and equal the source file and the recipe.
    expect(
        "engine/profiles/codex.toml version",
        &p.profile.version,
        &a_version,
    );
    expect(
        "engine/profiles/codex.toml binary.sha256",
        p.profile.binary.sha256.as_deref().unwrap_or(""),
        &a_bundle,
    );
    expect(
        "engine/profiles/codex.toml binary.path",
        &p.profile.binary.path,
        BUNDLE,
    );
    expect(
        "engine/sources/codex-acp.toml version",
        &text(&p.acp, &["version"]),
        &a_version,
    );
    expect(
        "engine/sources/codex-acp.toml any member_sha256",
        &text(&p.acp, &["assets", "any", "member_sha256"]),
        &a_bundle,
    );
    expect(
        "images/codebuild/worker-python.yml CODEX_ACP_SHA256",
        &spec_var(&p.recipe, "CODEX_ACP_SHA256"),
        &a_bundle,
    );
    // The Codex binary: CODEX_PATH is where the image installs the binary whose hash the lock's [codex] pins, and the pair rule holds.
    expect(
        "engine/profiles/codex.toml env.CODEX_PATH",
        p.profile.env.get("CODEX_PATH").map_or("", String::as_str),
        CODEX_BIN,
    );
    expect(
        "engine/lock.toml [codex-acp] codexVersion",
        &a_codex,
        &c_version,
    );
    expect(
        "engine/sources/codex.toml version",
        &text(&p.codex, &["version"]),
        &c_version,
    );
    expect(
        "engine/sources/codex.toml linux-arm64 member_sha256",
        &text(&p.codex, &["assets", "linux-arm64", "member_sha256"]),
        &c_binary,
    );
    expect(
        "images/codebuild/worker-python.yml CODEX_SHA256",
        &spec_var(&p.recipe, "CODEX_SHA256"),
        &c_binary,
    );
    // The image installs both where the profile names them and checks both there in one sha256sum line.
    let codex_path = p.profile.env.get("CODEX_PATH").cloned().unwrap_or_default();
    let check = p
        .dockerfile
        .lines()
        .find(|l| l.contains("sha256sum -c") && l.contains("$CODEX_SHA256"))
        .unwrap_or("");
    for (path, var) in [
        (codex_path.as_str(), "$CODEX_SHA256"),
        (p.profile.binary.path.as_str(), "$CODEX_ACP_SHA256"),
    ] {
        if path.is_empty() || !check.contains(&format!("%s  {path}\\n")) || !check.contains(var) {
            out.push(format!(
                "the Dockerfile's sha256sum -c line does not check {path:?} against {var}: {check:?}"
            ));
        }
    }
    if !p
        .dockerfile
        .contains(&format!("install -m 0755 /build/codex {codex_path} "))
    {
        out.push(format!(
            "the Dockerfile does not install the Codex binary at CODEX_PATH {codex_path:?}"
        ));
    }
    if !p.dockerfile.contains(&format!(
        "install -D -m 0444 /build/codex-acp/index.js {} ",
        p.profile.binary.path
    )) {
        out.push(format!(
            "the Dockerfile does not install the bundle at binary.path {:?}",
            p.profile.binary.path
        ));
    }
    // The handshake row names the version the adapter reports (agentInfo.version is its package version).
    let k0 = p
        .profile
        .rows
        .iter()
        .find(|r| r.id == "K0-X")
        .map_or("", |r| r.check.as_str());
    if !k0.contains(&format!("agentInfo.version {a_version}")) {
        out.push(format!(
            "K0-X {k0:?} does not name agentInfo.version {a_version}"
        ));
    }
    out
}

fn found(p: &Places, needle: &str) -> bool {
    profile_problems(p).iter().any(|f| f.contains(needle))
}

#[test]
fn i524c_the_codex_profile_launches_the_bridge_over_acp_with_the_keys_removed() {
    let p = codex();
    assert_eq!(p.name, "codex");
    assert_eq!(p.gate.name, "QG-X");
    let acp = &p.transports.acp;
    // The image's pinned Node runs the adapter's bundle, which the image installs with mode 0444 (no execute bit).
    assert_eq!(acp.argv, [NODE, BUNDLE]);
    assert_eq!(
        acp.argv[1], p.binary.path,
        "the pinned [binary] is the program the launch runs"
    );
    assert_eq!(acp.stdin, StdinMode::Pipe);
    assert_eq!(acp.cancel.method, CancelMethod::AcpCancel);
    assert_eq!(acp.cancel.kill_after_s, 5);
    assert_eq!(acp.model_env, None);
    assert!(p.transports.cli.is_none());
    for k in KEYS_REMOVED {
        assert!(
            p.env_remove.iter().any(|e| e == k),
            "{k} is not removed: {:?}",
            p.env_remove
        );
    }
    // AWS_PROFILE stays: agentd sets it to the profile of credential_process before envRemove is applied (crates/agentd/src/engine/launch.rs).
    assert!(!p.env_remove.iter().any(|e| e == "AWS_PROFILE"));
    assert_eq!(p.hidden_paths, [".codex/**"]);
    for (k, v) in [
        ("CODEX_HOME", "{dataDir}/codex"),
        ("NO_BROWSER", "1"),
        ("INITIAL_AGENT_MODE", "agent-full-access"),
        ("CODEX_INTERNAL_APP_SERVER_REMOTE_CONTROL_DISABLED", "1"),
    ] {
        assert_eq!(p.env.get(k).map(String::as_str), Some(v), "{k}");
    }
}

#[test]
fn i524c_the_profile_sets_no_credential_and_names_no_openai_host() {
    let p = codex();
    for (k, v) in p.env.iter().chain(p.transports.acp.env.iter()) {
        for word in ["KEY", "TOKEN", "SECRET", "PASSWORD", "CREDENTIAL", "AWS_"] {
            assert!(
                !k.contains(word),
                "[env] {k} = {v:?} looks like a credential"
            );
        }
        assert!(!KEYS_REMOVED.contains(&k.as_str()), "{k}");
    }
    let file = read("engine/profiles/codex.toml").to_ascii_lowercase();
    for host in [
        "openai.com",
        "chatgpt.com",
        "oaistatic.com",
        "oaiusercontent.com",
    ] {
        assert!(!file.contains(host), "the profile names {host}");
    }
}

#[test]
fn i524c_version_binary_hash_and_codex_path_equal_the_lock_and_the_image() {
    let places = real();
    assert_eq!(profile_problems(&places), Vec::<String>::new());
    let lock = &places.lock;
    assert_eq!(
        places.profile.version,
        text(lock, &["codex-acp", "version"])
    );
    assert_eq!(
        places.profile.binary.sha256.as_deref(),
        Some(text(lock, &["codex-acp", "bundleSha256"]).as_str())
    );
    assert_eq!(
        places.profile.env.get("CODEX_PATH").map(String::as_str),
        Some(CODEX_BIN)
    );
    assert!(
        places.dockerfile.contains(&format!("{NODE} --version")),
        "the image runs the Node the launch names"
    );
}

#[test]
fn i524c_a_profile_that_moves_alone_is_reported() {
    let base = real();
    let mut p = base.clone();
    p.profile.version = "2.14.0".into();
    assert!(
        found(&p, "codex.toml version"),
        "{:?}",
        profile_problems(&p)
    );
    let mut p = base.clone();
    p.profile.binary.sha256 = Some("1".repeat(64));
    assert!(found(&p, "binary.sha256"), "{:?}", profile_problems(&p));
    let mut p = base.clone();
    p.profile
        .env
        .insert("CODEX_PATH".into(), "/usr/local/bin/codex".into());
    assert!(found(&p, "env.CODEX_PATH"), "{:?}", profile_problems(&p));
    assert!(found(&p, "install the Codex binary at CODEX_PATH"));
    let mut p = base.clone();
    p.profile.env.remove("CODEX_PATH");
    assert!(found(&p, "env.CODEX_PATH"), "{:?}", profile_problems(&p));
    let mut p = base.clone();
    for r in p.profile.rows.iter_mut().filter(|r| r.id == "K0-X") {
        r.check =
            "Local binary: ACP initialize and session/new succeed; agentInfo.version 0.0.1".into();
    }
    assert!(found(&p, "K0-X"), "{:?}", profile_problems(&p));
}

#[test]
fn i524c_a_lock_or_image_pin_that_moves_alone_is_reported() {
    let base = real();
    // The adapter moves in the lock and the profile stays: the profile's version and hash no longer match.
    let mut p = base.clone();
    p.lock["codex-acp"]["version"] = toml::Value::String("2.14.0".into());
    assert!(
        found(&p, "codex.toml version"),
        "{:?}",
        profile_problems(&p)
    );
    let mut p = base.clone();
    p.lock["codex-acp"]["bundleSha256"] = toml::Value::String("2".repeat(64));
    assert!(found(&p, "binary.sha256"), "{:?}", profile_problems(&p));
    // Codex moves in the lock without its adapter: the pair rule breaks.
    let mut p = base.clone();
    p.lock["codex"]["version"] = toml::Value::String("0.173.0".into());
    assert!(found(&p, "codexVersion"), "{:?}", profile_problems(&p));
    let mut p = base.clone();
    p.lock["codex"]["binarySha256"] = toml::Value::String("3".repeat(64));
    assert!(found(&p, "CODEX_SHA256"), "{:?}", profile_problems(&p));
    // The image's pins move alone.
    for (var, key, fill) in [
        ("CODEX_ACP_SHA256", ["codex-acp", "bundleSha256"], "4"),
        ("CODEX_SHA256", ["codex", "binarySha256"], "5"),
    ] {
        let sha = text(&base.lock, &key);
        let mut p = base.clone();
        p.recipe = base.recipe.replace(
            &format!("{var}: {sha}"),
            &format!("{var}: {}", fill.repeat(64)),
        );
        assert_ne!(p.recipe, base.recipe, "{var}");
        assert!(found(&p, var), "{var}: {:?}", profile_problems(&p));
    }
    // The image checks the binary or the bundle somewhere else than the profile names.
    for (old, new) in [
        (CODEX_BIN, "/opt/harness/bin/codex-other"),
        (BUNDLE, "/opt/harness/engine/codex-acp/other.js"),
    ] {
        let mut p = base.clone();
        p.dockerfile = base
            .dockerfile
            .replace(&format!("%s  {old}"), &format!("%s  {new}"));
        assert_ne!(p.dockerfile, base.dockerfile, "{old}");
        assert!(
            found(&p, "sha256sum -c line does not check"),
            "{old}: {:?}",
            profile_problems(&p)
        );
    }
}

#[test]
fn i524c_the_qgx_rows_are_the_opencode_set_for_codex() {
    let p = codex();
    let ids: Vec<&str> = p.rows.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "K0-X", "K1-X", "K3-X", "K5-X", "K6-X", "K7-X", "K10-X", "K13-X", "K16-X"
        ]
    );
    for r in &p.rows {
        assert_eq!(r.class, RowClass::Gating, "{}", r.id);
    }
    let local: Vec<&str> = p
        .rows
        .iter()
        .filter(|r| r.local)
        .map(|r| r.id.as_str())
        .collect();
    // Issue 1310: K16-X is a live row, because Codex 0.172.0 has no command time limit a local run could judge; K5-X keeps its local runner.
    assert_eq!(local, ["K0-X", "K5-X"]);
    let row = |id: &str| p.rows.iter().find(|r| r.id == id).unwrap();
    assert_eq!(
        row("K5-X").pass.thresholds.get("cancelWithinS").copied(),
        Some(10.0)
    );
    let k7 = row("K7-X");
    assert_eq!((k7.pass.min_pass, k7.pass.runs), (8, 9));
    assert_eq!(k7.pass.thresholds.get("maxRuns").copied(), Some(30.0));
    // K6-X names the folder its profile hides; each row of a live check says it is a check of Codex. The rest of a sentence is the row's own wording.
    assert!(
        row("K6-X").check.contains(".codex/"),
        "{}",
        row("K6-X").check
    );
    for id in ["K1-X", "K3-X", "K6-X", "K7-X", "K10-X", "K13-X", "K16-X"] {
        assert!(row(id).check.contains("Codex"), "{id}: {}", row(id).check);
    }
}

#[test]
fn i524c_the_tool_template_holds_only_the_two_placeholders_and_keys_codex_reads() {
    let p = codex();
    let reg = p
        .mcp
        .as_ref()
        .and_then(|m| m.registration())
        .expect("codex has a file registration");
    let raw = read(reg.template);
    let mut tokens: Vec<&str> = raw
        .split('{')
        .skip(1)
        .filter_map(|s| s.split_once('}').map(|(t, _)| t))
        .filter(|t| !t.is_empty() && t.chars().all(|c| c.is_ascii_alphanumeric()))
        .collect();
    tokens.sort_unstable();
    tokens.dedup();
    assert_eq!(tokens, ["toolsName", "toolsUrl"]);
    // Every member name of the JSON, in any order: one table `mcp_servers`, one server named by agentd, and only keys Codex 0.172.0 reads for a
    // streamable HTTP server (RawMcpServerConfig, codex-rs/config/src/mcp_types.rs): no token, no header, no command.
    let member = regex::Regex::new(r#""([^"]+)"\s*:"#).unwrap();
    let mut names: Vec<&str> = member
        .captures_iter(&raw)
        .map(|c| c.get(1).unwrap().as_str())
        .collect();
    names.sort_unstable();
    assert_eq!(
        names,
        [
            "enabled",
            "mcp_servers",
            "tool_timeout_sec",
            "url",
            "{toolsName}"
        ]
    );
    let value = |key: &str| {
        regex::Regex::new(&format!(r#""{key}"\s*:\s*("[^"]*"|[^,\s}}]+)"#))
            .unwrap()
            .captures(&raw)
            .map(|c| c.get(1).unwrap().as_str().trim().to_string())
    };
    assert_eq!(value("url").as_deref(), Some("\"{toolsUrl}\""));
    assert_eq!(value("enabled").as_deref(), Some("true"));
    assert_eq!(value("tool_timeout_sec").as_deref(), Some("120"));
}

/// X3: the user guide names every folder the profiles set aside in a run, the Codex folder among them, and says that what is written there
/// is dropped: every run moves the paths of every profile's `hiddenPaths` aside and puts the repository's own back before the commit.
#[test]
fn i524c_the_user_guide_names_the_folders_every_run_sets_aside_and_that_edits_there_are_dropped() {
    let guide = read("docs/user-guide.md");
    let start = guide
        .find("### Folders every run sets aside")
        .expect("the user guide has a section on the folders every run sets aside");
    let section = &guide[start..];
    let section = &section[..section[4..].find("\n### ").map_or(section.len(), |e| e + 4)];
    let mut names: Vec<String> = Vec::new();
    for entry in std::fs::read_dir(root().join("engine/profiles")).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|x| x == "toml")
            && path.file_stem().is_some_and(|s| s != "fake-acp")
        {
            let p = load_profile(&path).unwrap();
            names.extend(
                p.hidden_paths
                    .iter()
                    .map(|h| h.trim_end_matches("**").to_string()),
            );
        }
    }
    assert!(names.iter().any(|n| n == ".codex/"), "{names:?}");
    for name in &names {
        assert!(
            section.contains(&format!("`{name}`")),
            "the section does not name `{name}`:\n{section}"
        );
    }
    assert!(
        section.contains("dropped"),
        "the section does not say that edits there are dropped:\n{section}"
    );
}
