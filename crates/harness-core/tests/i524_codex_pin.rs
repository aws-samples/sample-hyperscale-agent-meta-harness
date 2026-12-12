//! Issue 524: Codex reaches the ACP client through its adapter codex-acp, so one engine has two pinned artifacts: the Codex release
//! binary and the adapter's bundle. Each pin is one fact kept in four places: `engine/lock.toml` ([codex], [codex-acp]),
//! `engine/sources/codex.toml` and `engine/sources/codex-acp.toml`, `images/codebuild/worker-python.yml` (the download, the hash check and
//! the build arguments) and `images/worker-python/Dockerfile` (the install, the check inside the image, the pins and the labels). The two
//! move as a pair: [codex-acp] codexVersion, the Codex the adapter declares, equals the Codex version. `pin_problems` is the check; the
//! tests that feed it a changed copy show that it reports a changed version, URL or hash in each place. `engine/profiles/codex.toml` names both (`i524c_codex_profile.rs`).
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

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

/// The five files that carry the pair.
#[derive(Clone)]
struct Places {
    lock: toml::Value,
    codex: toml::Value,
    acp: toml::Value,
    recipe: String,
    dockerfile: String,
}

fn real() -> Places {
    Places {
        lock: toml_file("engine/lock.toml"),
        codex: toml_file("engine/sources/codex.toml"),
        acp: toml_file("engine/sources/codex-acp.toml"),
        recipe: read("images/codebuild/worker-python.yml"),
        dockerfile: read("images/worker-python/Dockerfile"),
    }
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

const CODEX_MEMBER: &str = "codex-aarch64-unknown-linux-musl";
const CODEX_X64_MEMBER: &str = "codex-x86_64-unknown-linux-musl";
const BUNDLE_MEMBER: &str = "package/dist/index.js";
const CODEX_BIN: &str = "/opt/harness/bin/codex";
const BUNDLE_PATH: &str = "/opt/harness/engine/codex-acp/index.js";

/// Every difference between the pair as engine/lock.toml records it and the other places. Empty when they name one Codex and one codex-acp.
fn pin_problems(p: &Places) -> Vec<String> {
    let mut out = Vec::new();
    let c_version = text(&p.lock, &["codex", "version"]);
    let c_asset = text(&p.lock, &["codex", "asset"]);
    let c_asset_sha = text(&p.lock, &["codex", "assetSha256"]);
    let c_bin_sha = text(&p.lock, &["codex", "binarySha256"]);
    let a_version = text(&p.lock, &["codex-acp", "version"]);
    let a_codex = text(&p.lock, &["codex-acp", "codexVersion"]);
    let a_asset = text(&p.lock, &["codex-acp", "asset"]);
    let a_asset_sha = text(&p.lock, &["codex-acp", "assetSha256"]);
    let a_bundle_sha = text(&p.lock, &["codex-acp", "bundleSha256"]);
    for (what, v) in [
        ("[codex] version", &c_version),
        ("[codex-acp] version", &a_version),
    ] {
        if v.is_empty() {
            out.push(format!("engine/lock.toml {what} is missing"));
        }
    }
    for (what, sha) in [
        ("[codex] assetSha256", &c_asset_sha),
        ("[codex] binarySha256", &c_bin_sha),
        ("[codex-acp] assetSha256", &a_asset_sha),
        ("[codex-acp] bundleSha256", &a_bundle_sha),
    ] {
        if sha.len() != 64
            || !sha
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
        {
            out.push(format!("engine/lock.toml {what} {sha:?} is not a SHA-256"));
        }
    }
    if text(&p.lock, &["codex", "target"]) != "linux-arm64" {
        out.push(
            "engine/lock.toml [codex] target is not linux-arm64, the platform of the worker image"
                .into(),
        );
    }
    // The pair rule: the adapter moves with the Codex it declares, never one alone.
    if a_codex != c_version {
        out.push(format!(
            "the pair: engine/lock.toml [codex-acp] codexVersion is {a_codex:?}, [codex] version is {c_version:?}"
        ));
    }
    let mut expect = |what: &str, got: String, want: &str| {
        if got != want {
            out.push(format!("{what} is {got:?}, engine/lock.toml has {want:?}"));
        }
    };
    // The URLs name the version they belong to.
    expect(
        "engine/lock.toml [codex] asset",
        c_asset.clone(),
        &format!(
            "https://github.com/openai/codex/releases/download/rust-v{c_version}/{CODEX_MEMBER}.tar.gz"
        ),
    );
    expect(
        "engine/lock.toml [codex-acp] asset",
        a_asset.clone(),
        &format!(
            "https://registry.npmjs.org/@agentclientprotocol/codex-acp/-/codex-acp-{a_version}.tgz"
        ),
    );
    // engine/sources/codex.toml
    let arm = |k: &str| text(&p.codex, &["assets", "linux-arm64", k]);
    let x64 = |k: &str| text(&p.codex, &["assets", "linux-x64", k]);
    expect(
        "engine/sources/codex.toml version",
        text(&p.codex, &["version"]),
        &c_version,
    );
    expect(
        "engine/sources/codex.toml linux-arm64 url",
        arm("url"),
        &c_asset,
    );
    expect(
        "engine/sources/codex.toml linux-arm64 sha256",
        arm("sha256"),
        &c_asset_sha,
    );
    expect(
        "engine/sources/codex.toml linux-arm64 member",
        arm("member"),
        CODEX_MEMBER,
    );
    expect(
        "engine/sources/codex.toml linux-arm64 member_sha256",
        arm("member_sha256"),
        &c_bin_sha,
    );
    expect(
        "engine/sources/codex.toml linux-x64 url",
        x64("url"),
        &format!(
            "https://github.com/openai/codex/releases/download/rust-v{c_version}/{CODEX_X64_MEMBER}.tar.gz"
        ),
    );
    expect(
        "engine/sources/codex.toml linux-x64 member",
        x64("member"),
        CODEX_X64_MEMBER,
    );
    // engine/sources/codex-acp.toml: one table for every platform.
    let any = |k: &str| text(&p.acp, &["assets", "any", k]);
    expect(
        "engine/sources/codex-acp.toml version",
        text(&p.acp, &["version"]),
        &a_version,
    );
    expect(
        "engine/sources/codex-acp.toml any url",
        any("url"),
        &a_asset,
    );
    expect(
        "engine/sources/codex-acp.toml any sha256",
        any("sha256"),
        &a_asset_sha,
    );
    expect(
        "engine/sources/codex-acp.toml any member",
        any("member"),
        BUNDLE_MEMBER,
    );
    expect(
        "engine/sources/codex-acp.toml any member_sha256",
        any("member_sha256"),
        &a_bundle_sha,
    );
    // images/codebuild/worker-python.yml: the build variables.
    for (var, want) in [
        ("CODEX_URL", &c_asset),
        ("CODEX_ARCHIVE_SHA256", &c_asset_sha),
        ("CODEX_SHA256", &c_bin_sha),
        ("CODEX_ACP_URL", &a_asset),
        ("CODEX_ACP_ARCHIVE_SHA256", &a_asset_sha),
        ("CODEX_ACP_SHA256", &a_bundle_sha),
    ] {
        expect(
            &format!("images/codebuild/worker-python.yml {var}"),
            spec_var(&p.recipe, var),
            want,
        );
    }
    out.extend(recipe_problems(&p.recipe));
    out.extend(dockerfile_problems(&p.dockerfile));
    out
}

/// The logical lines of a Dockerfile: continuation lines joined, comment lines dropped.
fn statements(text: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut cur = String::new();
    for line in text.lines() {
        if cur.is_empty() && line.trim_start().starts_with('#') {
            continue;
        }
        if let Some(head) = line.strip_suffix('\\') {
            cur.push_str(head);
            cur.push(' ');
            continue;
        }
        cur.push_str(line);
        let s = cur.trim().to_string();
        if !s.is_empty() {
            out.push(s);
        }
        cur.clear();
    }
    out
}

/// The recipe downloads both artifacts through the pinned fetch helper, takes out the pinned members, checks every file with the others,
/// passes both hashes to the image build, runs the Codex version check and records both pins in image.json.
fn recipe_problems(recipe: &str) -> Vec<String> {
    let lines: Vec<&str> = recipe.lines().map(str::trim).collect();
    let has = |want: &str| lines.contains(&want);
    let mut out = Vec::new();
    for want in [
        r#"- bash images/tools/fetch.sh "$CODEX_URL" "$CODEX_ARCHIVE_SHA256" build/codex.tgz"#,
        r#"- bash images/tools/fetch.sh "$CODEX_ACP_URL" "$CODEX_ACP_ARCHIVE_SHA256" build/codexacp.tgz"#,
        &format!(
            "- tar -xzf build/codex.tgz -C build {CODEX_MEMBER} && mv build/{CODEX_MEMBER} build/codex"
        ),
        &format!(
            "- mkdir -p build/codex-acp && tar -xzf build/codexacp.tgz -C build/codex-acp --strip-components=2 {BUNDLE_MEMBER}"
        ),
        r#"- docker run --rm --entrypoint /opt/harness/bin/codex "$REPO_URI:${IMAGE_TAG:-$SOURCE_SHA}" --version"#,
    ] {
        if !has(want) {
            out.push(format!(
                "images/codebuild/worker-python.yml has no line {want:?}"
            ));
        }
    }
    let check = lines
        .iter()
        .find(|l| l.contains("sha256sum -c -") && l.contains("build/agentd"))
        .copied()
        .unwrap_or("");
    for want in [
        r"%s  build/codex\n%s  build/codex-acp/index.js\n",
        r#""$CODEX_SHA256" "$CODEX_ACP_SHA256""#,
    ] {
        if !check.contains(want) {
            out.push(format!("the sha256sum -c line of images/codebuild/worker-python.yml does not check {want:?}"));
        }
    }
    let words: Vec<&str> = recipe.split_whitespace().collect();
    for arg in ["CODEX_SHA256", "CODEX_ACP_SHA256"] {
        if !words
            .windows(2)
            .any(|w| w[0] == "--build-arg" && w[1] == arg)
        {
            out.push(format!(
                "images/codebuild/worker-python.yml passes no --build-arg {arg}"
            ));
        }
    }
    let record = recipe
        .find("> image.json")
        .map(|end| &recipe[..end])
        .unwrap_or("");
    let record = record
        .rfind("printf")
        .map(|start| &record[start..])
        .unwrap_or("");
    for want in [
        r#""codex": "%s", "codexAcp": "%s""#,
        r#""$CODEX_SHA256" "$CODEX_ACP_SHA256""#,
    ] {
        if !record.contains(want) {
            out.push(format!(
                "image.json of images/codebuild/worker-python.yml does not record {want:?}"
            ));
        }
    }
    out
}

/// The Dockerfile installs both files from the bind mount (no layer keeps a second copy), checks both hashes in the image with agentd, cline and
/// opencode, records both pins in pins.json and the labels, and ships the adapter's licence.
fn dockerfile_problems(dockerfile: &str) -> Vec<String> {
    let st = statements(dockerfile);
    let mut out = Vec::new();
    for arg in ["ARG CODEX_SHA256", "ARG CODEX_ACP_SHA256"] {
        if !st.iter().any(|s| s == arg) {
            out.push(format!("images/worker-python/Dockerfile has no {arg}"));
        }
    }
    let install = st
        .iter()
        .find(|s| s.contains("/build/codex"))
        .map(String::as_str)
        .unwrap_or("");
    for want in [
        "RUN --mount=type=bind,source=build,target=/build ",
        &format!("install -m 0755 /build/codex {CODEX_BIN}"),
        &format!("install -D -m 0444 /build/codex-acp/index.js {BUNDLE_PATH}"),
        "install -D -m 0444 /build/codex-acp/LICENSE /opt/harness/licenses/Apache-2.0-codex-acp.txt",
    ] {
        if !install.contains(want) {
            out.push(format!(
                "the Codex install of images/worker-python/Dockerfile has no {want:?}"
            ));
        }
    }
    if st
        .iter()
        .any(|s| s.starts_with("COPY") && s.contains("build/codex"))
    {
        out.push(
            "images/worker-python/Dockerfile COPYs a Codex file: a layer keeps a second copy"
                .into(),
        );
    }
    let check = st
        .iter()
        .find(|s| s.contains("sha256sum -c -") && s.contains("%s  agentd"))
        .map(String::as_str)
        .unwrap_or("");
    for want in [
        r#"test -n "$CODEX_SHA256" && test -n "$CODEX_ACP_SHA256""#,
        &format!(
            r#"printf '%s  {CODEX_BIN}\n%s  {BUNDLE_PATH}\n' "$CODEX_SHA256" "$CODEX_ACP_SHA256" | sha256sum -c -"#
        ),
    ] {
        if !check.contains(want) {
            out.push(format!(
                "the sha256sum -c RUN of images/worker-python/Dockerfile does not hold {want:?}"
            ));
        }
    }
    let pins = st
        .iter()
        .find(|s| s.contains("/opt/harness/pins.json"))
        .map(String::as_str)
        .unwrap_or("");
    for want in [
        r#""codex":"%s","codexAcp":"%s""#,
        r#""$OPENCODE_SHA256" "$CODEX_SHA256" "$CODEX_ACP_SHA256""#,
    ] {
        if !pins.contains(want) {
            out.push(format!(
                "pins.json of images/worker-python/Dockerfile does not record {want:?}"
            ));
        }
    }
    for want in [
        "harness.pins.codex=$CODEX_SHA256",
        "harness.pins.codex-acp=$CODEX_ACP_SHA256",
    ] {
        if !st
            .iter()
            .any(|s| s.starts_with("LABEL") && s.contains(want))
        {
            out.push(format!(
                "images/worker-python/Dockerfile has no label {want}"
            ));
        }
    }
    out
}

#[test]
fn i524_the_lock_the_sources_the_recipe_and_the_dockerfile_name_one_pair() {
    assert_eq!(pin_problems(&real()), Vec::<String>::new());
}

#[test]
fn i524_the_pair_rule_holds_in_the_lock() {
    // The pair moves together (engine/sources/AGENTS.md), so the test names no version: the adapter's Codex is the pinned Codex.
    let p = real();
    let codex = text(&p.lock, &["codex", "version"]);
    assert!(!codex.is_empty(), "engine/lock.toml has [codex] version");
    assert!(!text(&p.lock, &["codex-acp", "version"]).is_empty());
    assert_eq!(text(&p.lock, &["codex-acp", "codexVersion"]), codex);
}

fn found(p: &Places, needle: &str) -> bool {
    let all = pin_problems(p);
    assert!(!all.is_empty(), "a changed copy is reported");
    all.iter().any(|f| f.contains(needle))
}

fn set(v: &mut toml::Value, path: &[&str], new: &str) {
    let mut cur = v;
    for key in path {
        cur = cur.get_mut(*key).unwrap_or_else(|| panic!("{path:?}"));
    }
    *cur = toml::Value::String(new.into());
}

#[test]
fn i524_a_lock_table_with_another_version_url_or_hash_is_reported() {
    for (table, key, new, needle) in [
        ("codex", "version", "0.0.1", "the pair"),
        (
            "codex",
            "asset",
            "https://github.com/openai/codex/releases/download/rust-v0.0.1/codex-aarch64-unknown-linux-musl.tar.gz",
            "[codex] asset",
        ),
        ("codex", "binarySha256", &"0".repeat(64), "CODEX_SHA256"),
        ("codex-acp", "version", "0.0.2", "[codex-acp] asset"),
        ("codex-acp", "codexVersion", "0.0.1", "the pair"),
        (
            "codex-acp",
            "bundleSha256",
            &"1".repeat(64),
            "CODEX_ACP_SHA256",
        ),
        ("codex-acp", "assetSha256", "e5a78d89c049", "not a SHA-256"),
    ] {
        let mut p = real();
        set(&mut p.lock, &[table, key], new);
        assert!(found(&p, needle), "[{table}] {key}: {:?}", pin_problems(&p));
    }
}

#[test]
fn i524_a_codex_source_file_with_another_version_url_or_hash_is_reported() {
    for (path, new, needle) in [
        (&["version"][..], "0.0.1", "codex.toml version"),
        (
            &["assets", "linux-arm64", "url"][..],
            "https://github.com/openai/codex/releases/download/rust-v0.0.1/codex-aarch64-unknown-linux-musl.tar.gz",
            "linux-arm64 url",
        ),
        (
            &["assets", "linux-arm64", "sha256"][..],
            &"2".repeat(64),
            "linux-arm64 sha256",
        ),
        (
            &["assets", "linux-arm64", "member_sha256"][..],
            &"3".repeat(64),
            "linux-arm64 member_sha256",
        ),
        (
            &["assets", "linux-x64", "url"][..],
            "https://github.com/openai/codex/releases/download/rust-v0.0.1/codex-x86_64-unknown-linux-musl.tar.gz",
            "linux-x64 url",
        ),
    ] {
        let mut p = real();
        set(&mut p.codex, path, new);
        assert!(found(&p, needle), "{path:?}: {:?}", pin_problems(&p));
    }
}

#[test]
fn i524_a_codex_acp_source_file_with_another_version_url_or_hash_is_reported() {
    for (path, new, needle) in [
        (&["version"][..], "0.0.2", "codex-acp.toml version"),
        (
            &["assets", "any", "url"][..],
            "https://registry.npmjs.org/@agentclientprotocol/codex-acp/-/codex-acp-0.0.2.tgz",
            "any url",
        ),
        (
            &["assets", "any", "sha256"][..],
            &"4".repeat(64),
            "any sha256",
        ),
        (
            &["assets", "any", "member_sha256"][..],
            &"5".repeat(64),
            "any member_sha256",
        ),
        (
            &["assets", "any", "member"][..],
            "package/dist/other.js",
            "any member",
        ),
    ] {
        let mut p = real();
        set(&mut p.acp, path, new);
        assert!(found(&p, needle), "{path:?}: {:?}", pin_problems(&p));
    }
}

#[test]
fn i524_a_recipe_with_another_version_url_or_hash_is_reported() {
    let base = real();
    let lock = &base.lock;
    let codex_version = text(lock, &["codex", "version"]);
    let acp_version = text(lock, &["codex-acp", "version"]);
    for (old, new, needle) in [
        (
            format!("rust-v{codex_version}/"),
            "rust-v0.0.1/".to_string(),
            "CODEX_URL",
        ),
        (
            format!("codex-acp-{acp_version}.tgz"),
            "codex-acp-0.0.2.tgz".to_string(),
            "CODEX_ACP_URL",
        ),
        (
            text(lock, &["codex", "assetSha256"]),
            "6".repeat(64),
            "CODEX_ARCHIVE_SHA256",
        ),
        (
            text(lock, &["codex", "binarySha256"]),
            "7".repeat(64),
            "CODEX_SHA256",
        ),
        (
            text(lock, &["codex-acp", "assetSha256"]),
            "8".repeat(64),
            "CODEX_ACP_ARCHIVE_SHA256",
        ),
        (
            text(lock, &["codex-acp", "bundleSha256"]),
            "9".repeat(64),
            "CODEX_ACP_SHA256",
        ),
        (
            r#""$CODEX_SHA256" "$CODEX_ACP_SHA256" "$GITLEAKS_SHA256""#.to_string(),
            r#""$CODEX_ACP_SHA256" "$GITLEAKS_SHA256""#.to_string(),
            "sha256sum -c line",
        ),
    ] {
        let mut p = base.clone();
        p.recipe = base.recipe.replace(&old, &new);
        assert_ne!(p.recipe, base.recipe, "the recipe holds {old:?}");
        assert!(found(&p, needle), "{old}: {:?}", pin_problems(&p));
    }
}

#[test]
fn i524_a_dockerfile_that_drops_a_check_a_pin_or_the_bind_mount_is_reported() {
    let base = real();
    for (old, new, needle) in [
        (
            r#""$CODEX_SHA256" "$CODEX_ACP_SHA256" | sha256sum -c -"#,
            r#""$CODEX_ACP_SHA256" | sha256sum -c -"#,
            "sha256sum -c RUN",
        ),
        (
            "harness.pins.codex-acp=$CODEX_ACP_SHA256",
            "",
            "label harness.pins.codex-acp",
        ),
        (r#""codex":"%s","codexAcp":"%s","#, "", "pins.json"),
        (
            &format!("install -m 0755 /build/codex {CODEX_BIN}"),
            &format!("cp /build/codex {CODEX_BIN}"),
            "install -m 0755",
        ),
        ("ARG CODEX_ACP_SHA256\n", "", "ARG CODEX_ACP_SHA256"),
    ] {
        let mut p = base.clone();
        p.dockerfile = base.dockerfile.replace(old, new);
        assert_ne!(
            p.dockerfile, base.dockerfile,
            "the Dockerfile holds {old:?}"
        );
        assert!(found(&p, needle), "{old}: {:?}", pin_problems(&p));
    }
    let mut p = base.clone();
    p.dockerfile = format!(
        "{}\nCOPY build/codex /opt/harness/bin/codex\n",
        base.dockerfile
    );
    assert!(found(&p, "a layer keeps a second copy"));
}
