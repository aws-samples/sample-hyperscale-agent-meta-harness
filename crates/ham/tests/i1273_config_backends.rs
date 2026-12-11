//! Issue 1273, point 2: `ham config` and `ham config show` list the backends of the file. A config with `[[backend]]` tables gets one line
//! per backend in config order (the top-level backend `default` first when the file names its `apiEndpoint`), each with its alias, endpoint,
//! Region, profile and customerContent, and the one `defaultBackend` names marked `(default)`; `--json` carries the same as `backends`. A
//! config of top-level keys only prints and keeps what it did before. The compiled `ham` in a temp HOME; nothing is read from the network.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use home::{Home, ham, home_with, text};
use serde_json::{Value, json};
use std::process::Output;

const WORK: &str = "https://work-id.execute-api.us-west-2.amazonaws.com/direct";
const SPARE: &str = "https://spare-id.execute-api.eu-west-1.amazonaws.com/direct";
const TOP: &str = "https://top-id.execute-api.us-east-1.amazonaws.com/direct";

/// Two `[[backend]]` tables and `defaultBackend` naming the first; no top-level endpoint.
fn two_tables() -> String {
    format!(
        "configVersion = 1\ndefaultBackend = \"work\"\n\n[[backend]]\nalias = \"work\"\napiEndpoint = \"{WORK}\"\nregion = \"us-west-2\"\nawsProfile = \"work\"\ncustomerContent = true\n\n[[backend]]\nalias = \"spare\"\napiEndpoint = \"{SPARE}\"\nregion = \"eu-west-1\"\n"
    )
}

/// The top-level keys name a backend and one table names another; `defaultBackend` names the table.
fn top_and_table() -> String {
    format!(
        "apiEndpoint = \"{TOP}\"\nregion = \"us-east-1\"\nawsProfile = \"top\"\nconfigVersion = 1\ndefaultBackend = \"spare\"\n\n[[backend]]\nalias = \"spare\"\napiEndpoint = \"{SPARE}\"\nregion = \"eu-west-1\"\nawsProfile = \"spare\"\n"
    )
}

fn with_config(label: &str, config: &str) -> Home {
    let h = home_with("http://127.0.0.1:9/direct", label, "ham-test");
    std::fs::write(h.config.join("ham/config.toml"), config).unwrap();
    h
}

fn file(h: &Home) -> String {
    std::fs::read_to_string(h.config.join("ham/config.toml")).unwrap()
}

fn ok(o: &Output) -> String {
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    text(&o.stdout)
}

fn json_of(o: &Output) -> Value {
    serde_json::from_str(ok(o).trim()).unwrap()
}

fn two_json() -> Value {
    json!([
        {"alias": "work", "apiEndpoint": WORK, "region": "us-west-2", "awsProfile": "work", "customerContent": true, "default": true},
        {"alias": "spare", "apiEndpoint": SPARE, "region": "eu-west-1", "awsProfile": null, "customerContent": false, "default": false},
    ])
}

#[tokio::test]
async fn i1273_config_lists_both_backend_tables_with_their_keys_and_marks_the_default() {
    let h = with_config("i1273-cfg-two", &two_tables());
    let before = file(&h);
    let out = ok(&ham(&h, &["config"]).await);
    let lines: Vec<&str> = out.lines().collect();
    let work = format!(
        "backend work (default): apiEndpoint = {WORK}, region = us-west-2, awsProfile = work, customerContent = true"
    );
    let spare = format!(
        "backend spare: apiEndpoint = {SPARE}, region = eu-west-1, awsProfile = (not set), customerContent = false"
    );
    assert!(lines.contains(&work.as_str()), "{out}");
    assert!(lines.contains(&spare.as_str()), "{out}");
    let at = |l: &str| lines.iter().position(|x| *x == l).unwrap();
    assert!(at(&work) < at(&spare), "config order: {out}");
    assert!(
        lines.contains(&"default_backend = work"),
        "the keys of before stay: {out}"
    );
    assert!(
        !out.contains("backend default"),
        "no top-level endpoint, no backend default: {out}"
    );

    let v = json_of(&ham(&h, &["config", "--json"]).await);
    assert_eq!(v["backends"], two_json());
    assert_eq!(v["default_backend"], json!("work"));
    assert_eq!(file(&h), before, "nothing written");
}

#[tokio::test]
async fn i1273_config_show_lists_both_backend_tables_with_their_keys_and_marks_the_default() {
    let h = with_config("i1273-show-two", &two_tables());
    let before = file(&h);
    let out = ok(&ham(&h, &["config", "show"]).await);
    let lines: Vec<&str> = out.lines().collect();
    let head = lines
        .iter()
        .position(|l| *l == "Backends:")
        .unwrap_or_else(|| panic!("no Backends: block: {out}"));
    assert_eq!(
        lines[head + 1],
        format!(
            "  work (default): apiEndpoint = {WORK}, region = us-west-2, awsProfile = work, customerContent = true"
        )
    );
    assert_eq!(
        lines[head + 2],
        format!(
            "  spare: apiEndpoint = {SPARE}, region = eu-west-1, awsProfile = (not set), customerContent = false"
        )
    );
    assert_eq!(lines[head + 3], "", "a blank line ends the block: {out}");
    let locked = lines
        .iter()
        .position(|l| l.starts_with("Locked by the harness"))
        .unwrap();
    assert!(
        head < locked,
        "the block comes after the settings rows: {out}"
    );
    assert!(
        lines[..head]
            .iter()
            .any(|l| l.starts_with("default_backend ")),
        "{out}"
    );

    let v = json_of(&ham(&h, &["config", "show", "--json"]).await);
    assert_eq!(v["backends"], two_json());
    assert!(v["settings"].is_array() && v["locked"].is_array(), "{v}");
    assert_eq!(file(&h), before, "nothing written");
}

#[tokio::test]
async fn i1273_a_top_level_backend_and_one_table_are_both_listed() {
    let h = with_config("i1273-top-table", &top_and_table());
    let out = ok(&ham(&h, &["config"]).await);
    let lines: Vec<&str> = out.lines().collect();
    let top = format!(
        "backend default: apiEndpoint = {TOP}, region = us-east-1, awsProfile = top, customerContent = false"
    );
    let spare = format!(
        "backend spare (default): apiEndpoint = {SPARE}, region = eu-west-1, awsProfile = spare, customerContent = false"
    );
    assert!(lines.contains(&top.as_str()), "{out}");
    assert!(lines.contains(&spare.as_str()), "{out}");
    let at = |l: &str| lines.iter().position(|x| *x == l).unwrap();
    assert!(at(&top) < at(&spare), "default first: {out}");

    let show = ok(&ham(&h, &["config", "show"]).await);
    assert!(
        show.contains(&format!(
            "\n  default: apiEndpoint = {TOP}, region = us-east-1, awsProfile = top, customerContent = false\n  spare (default): apiEndpoint = {SPARE}"
        )),
        "{show}"
    );

    for args in [&["config", "--json"][..], &["config", "show", "--json"][..]] {
        let v = json_of(&ham(&h, args).await);
        let b = v["backends"].as_array().unwrap();
        assert_eq!(b.len(), 2, "{args:?}: {v}");
        assert_eq!(
            b[0],
            json!({"alias": "default", "apiEndpoint": TOP, "region": "us-east-1", "awsProfile": "top", "customerContent": false, "default": false})
        );
        assert_eq!(b[1]["alias"], "spare");
        assert_eq!(b[1]["default"], true);
    }
}

/// Guard, green on the base too: a config of top-level keys only prints what it printed (one `<key> = <value>` line per key, and the JSON of
/// those keys and `path`; the settings rows and the locked classes of `show`) and the file is left as it was.
#[tokio::test]
async fn i1273_a_config_of_top_level_keys_only_prints_what_it_printed() {
    let config = format!("apiEndpoint = \"{TOP}\"\nregion = \"us-east-1\"\nawsProfile = \"top\"\n");
    let h = with_config("i1273-top-only", &config);
    let cfg = ham_core::config::parse_config(&config).unwrap();
    let expected: String = ham_core::config::KEYS
        .iter()
        .map(|(file_key, snake)| {
            let v = ham_core::config::get_key(&cfg, file_key).unwrap();
            format!("{snake} = {}\n", v.as_deref().unwrap_or("(not set)"))
        })
        .collect();
    assert_eq!(ok(&ham(&h, &["config"]).await), expected);

    let v = json_of(&ham(&h, &["config", "--json"]).await);
    let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    let mut want: Vec<&str> = ham_core::config::KEYS.iter().map(|(_, s)| *s).collect();
    want.push("path");
    want.sort_unstable();
    assert_eq!(keys, want, "no `backends` member");

    let show = ok(&ham(&h, &["config", "show"]).await);
    assert!(!show.contains("Backends:"), "{show}");
    let rows = show.lines().take_while(|l| !l.is_empty()).count();
    assert_eq!(rows, ham_core::settings::Key::ALL.len(), "{show}");
    assert!(
        show.contains("\n\nLocked by the harness (no file changes these):\n"),
        "{show}"
    );
    let v = json_of(&ham(&h, &["config", "show", "--json"]).await);
    let mut keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    keys.sort_unstable();
    assert_eq!(keys, ["locked", "path", "settings"]);
    assert_eq!(file(&h), config, "nothing written");
}

/// A `[[backend]]` table without `alias` (a file `ham config check` flags) is still listed, as `(no alias)` and `alias: null`, never as an
/// empty name that reads like a broken line.
#[tokio::test]
async fn i1273_a_table_without_an_alias_is_listed_as_no_alias() {
    let h = with_config(
        "i1273-no-alias",
        &format!(
            "configVersion = 1\n\n[[backend]]\napiEndpoint = \"{WORK}\"\n\n[[backend]]\nalias = \"spare\"\napiEndpoint = \"{SPARE}\"\n"
        ),
    );
    let out = ok(&ham(&h, &["config"]).await);
    assert!(
        out.lines().any(|l| l
            == format!("backend (no alias): apiEndpoint = {WORK}, region = (not set), awsProfile = (not set), customerContent = false")),
        "{out}"
    );
    let show = ok(&ham(&h, &["config", "show"]).await);
    assert!(
        show.contains(&format!("\nBackends:\n  (no alias): apiEndpoint = {WORK}")),
        "{show}"
    );
    for args in [&["config", "--json"][..], &["config", "show", "--json"][..]] {
        let v = json_of(&ham(&h, args).await);
        assert_eq!(v["backends"][0]["alias"], Value::Null, "{args:?}: {v}");
        assert_eq!(v["backends"][1]["alias"], "spare", "{args:?}: {v}");
    }
}
