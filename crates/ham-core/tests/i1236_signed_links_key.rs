//! Issue 1236: the client setting `ui.signed_links`. On (the default), `ham pull`, `ham pull --json` and `ham watch` outside the dashboard
//! print the zip's whole download link, as before. Off, they print the link without its signed query; `ham link <runId>` still prints the
//! whole link. `HAMH_NO_SIGNED_LINKS` (`1`, `true`, `yes` or `on`) turns it off whatever the file says and can never turn it on. One registry
//! row, the one before the row of the same ticket; it rides in no request and is no security key; a change takes effect at once.
#![allow(clippy::unwrap_used)]

use ham_core::config::{KEYS, get_key, parse_config, read_config, render_config, set_key};
use ham_core::settings::{
    Applies, DefaultValue, Group, Key, Kind, Order, ROWS, reference_markdown,
};

#[test]
fn i1236_the_switch_is_the_last_row_of_the_registry() {
    let key = Key::lookup("ui.signed_links").expect("the registry knows ui.signed_links");
    // The row of the runway ask (issue 1264) follows it, then the row of the same ticket, the row of the watch session (issue 1304),
    // the row of the approved model list (issue 1281) and the row of the workflow files (issue 1319), the newest.
    assert_eq!(
        Key::ALL[Key::ALL.len() - 9],
        key,
        "the fifth row before the newest"
    );
    assert_eq!(ROWS[ROWS.len() - 9].key, key);
    assert_eq!(KEYS[KEYS.len() - 9], ("ui.signed_links", "ui.signed_links"));
    let row = key.row();
    assert_eq!(row.name, "ui.signed_links");
    assert_eq!(row.file, ("ui", "signed_links"));
    assert_eq!(row.kind, Kind::Bool);
    assert_eq!(row.default, DefaultValue::Bool(true));
    assert_eq!(row.default_text, "on");
    assert_eq!(row.group, Group::Interface);
    assert_eq!(row.applies, Applies::Now);
    assert_eq!(row.env, "HAMH_NO_SIGNED_LINKS");
    assert_eq!(row.order, Order::EnvForcesOff);
    assert_eq!(row.wire, None, "the key rides in no request");
    assert!(!row.security, "the key is no security key");
    assert!(row.flag.is_empty(), "no flag sets it");
    // The help names the three outputs, what off prints, the command that still prints the whole link and the variable.
    for words in [
        "ham pull",
        "ham pull --json",
        "ham watch",
        "without its signed query",
        "ham link <runId>",
        "HAMH_NO_SIGNED_LINKS=1",
    ] {
        assert!(row.help.contains(words), "{words}: {}", row.help);
    }
    assert!(
        !row.help.contains("issue") && !row.help.contains("1236"),
        "shipped text names no issue: {}",
        row.help
    );
}

#[test]
fn i1236_the_key_is_written_read_and_listed_in_the_user_guide() {
    let cfg = set_key(&Default::default(), "ui.signed_links", "false").unwrap();
    assert_eq!(
        get_key(&cfg, "ui.signed_links").unwrap().as_deref(),
        Some("false")
    );
    let text = render_config(&cfg);
    assert!(
        text.contains("[ui]") && text.contains("signed_links = false"),
        "{text}"
    );
    assert_eq!(parse_config(&text).unwrap(), cfg);
    assert!(read_config(&text).findings.is_empty());
    assert!(parse_config("configVersion = 1\n[ui]\nsigned_links = false\n").is_ok());
    assert!(set_key(&Default::default(), "ui.signed_links", "maybe").is_err());

    let line = "| `ui.signed_links` | true or false | on | none | `HAMH_NO_SIGNED_LINKS` (forces off) | now |";
    // The rows of the runway ask (issue 1264), the same ticket, the watch session (issue 1304), the approved model list
    // (issue 1281), the workflow files (issue 1319), the silence limit (issue 1355), the preview engines and the keyboard flags follow
    // this client row, then comes the engine's context window.
    assert_eq!(reference_markdown().lines().rev().nth(9), Some(line));
    let guide = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../docs/user-guide.md"),
    )
    .unwrap();
    let start = guide.find("<!-- ham-settings:begin -->").unwrap();
    let end = guide.find("<!-- ham-settings:end -->").unwrap();
    assert!(
        guide[start..end].lines().any(|l| l == line),
        "the user guide's generated table holds the row"
    );
    // The row of the card table that says what the Link line prints names the key that changes it.
    let link_row = guide
        .lines()
        .find(|l| l.starts_with("| Link | In line output"))
        .expect("the user guide's card table has a Link row");
    assert!(
        link_row.contains("`ui.signed_links`"),
        "the Link row names the key: {link_row}"
    );
}
