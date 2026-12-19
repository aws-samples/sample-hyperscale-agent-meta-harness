//! Issue 603: `ham engine cline set|unset|show harness_tools.enabled` and the Settings screen's row for it. The key takes `false` only: `set ...
//! false` writes `enabled = false` under `[harness_tools]`, `set ... true` writes nothing and names the rule, `unset` takes the key out so the
//! file's settings are what they were before the set. On the Settings screen Enter toggles the row between unset and `false`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use home::{Home, ham_env, text};
use serde_json::Value;
use std::path::PathBuf;
use std::process::Output;

const KEY: &str = "harness_tools.enabled";
const START: &str = "# my note\nschema = 1\n\n[reasoning]\neffort = \"high\"\n";

fn bare(label: &str) -> Home {
    let root = support::scratch(label);
    let h = Home {
        config: root.join("config"),
        state: root.join("state"),
        cache: root.join("cache"),
        downloads: root.join("downloads"),
        root,
    };
    for d in [&h.config, &h.state, &h.cache, &h.downloads] {
        std::fs::create_dir_all(d).unwrap();
    }
    std::fs::create_dir_all(h.config.join("ham/engines")).unwrap();
    h
}

fn path(h: &Home) -> PathBuf {
    h.config.join("ham/engines/cline.toml")
}

fn read(h: &Home) -> String {
    std::fs::read_to_string(path(h)).unwrap_or_default()
}

async fn ham(h: &Home, args: &[&str]) -> Output {
    ham_env(h, args, &[]).await
}

fn both(o: &Output) -> String {
    format!("{}\n{}", text(&o.stdout), text(&o.stderr))
}

/// The settings hash `show --json` reports.
async fn settings_hash(h: &Home) -> Value {
    let o = ham(h, &["engine", "cline", "show", "--json"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", both(&o));
    let v: Value = serde_json::from_str(text(&o.stdout).trim()).unwrap();
    v["settingsSha256"].clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i603_set_false_writes_the_key_and_unset_leaves_the_settings_as_before() {
    let h = bare("i603-set");
    std::fs::write(path(&h), START).unwrap();
    let before = settings_hash(&h).await;

    let o = ham(&h, &["engine", "cline", "set", KEY, "false"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", both(&o));
    assert_eq!(
        read(&h),
        format!("{START}\n[harness_tools]\nenabled = false\n")
    );
    let o = ham(&h, &["engine", "cline", "check"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", both(&o));
    // `show` prints the key in its existing form, with the shown value.
    let o = ham(&h, &["engine", "cline", "show"]).await;
    assert!(
        text(&o.stdout).contains("harness_tools.enabled = off"),
        "{}",
        both(&o)
    );
    assert_ne!(settings_hash(&h).await, before);

    let o = ham(&h, &["engine", "cline", "unset", KEY]).await;
    assert_eq!(o.status.code(), Some(0), "{}", both(&o));
    assert_eq!(settings_hash(&h).await, before, "{}", read(&h));
    assert!(!read(&h).contains("enabled"), "{}", read(&h));
    let reading = ham_core::engine_file::read_text(&read(&h), "cline");
    assert!(
        reading
            .config
            .unwrap()
            .settings
            .get("harness_tools")
            .is_none_or(|t| t.as_object().is_some_and(serde_json::Map::is_empty))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i603_set_true_writes_nothing_and_names_the_rule() {
    let h = bare("i603-true");
    std::fs::write(path(&h), START).unwrap();
    for bad in ["true", "off", "0", "no", ""] {
        let o = ham(&h, &["engine", "cline", "set", KEY, bad]).await;
        assert_ne!(o.status.code(), Some(0), "{bad}: {}", both(&o));
        let all = both(&o);
        assert!(
            all.contains("harness_tools.enabled takes false only"),
            "{bad}: {all}"
        );
        assert_eq!(read(&h), START, "{bad}");
    }
    // A file written by hand with `true` is refused by the check, naming the key.
    std::fs::write(path(&h), "schema = 1\n[harness_tools]\nenabled = true\n").unwrap();
    let o = ham(&h, &["engine", "cline", "check"]).await;
    assert_eq!(o.status.code(), Some(2), "{}", both(&o));
    assert!(both(&o).contains(KEY), "{}", both(&o));
}
