//! Issue 277: the switch of the saved-session restore, `AGENTD_DIRECT_SESSION_LOAD` (`agentd::config::DirectConfig::session_load`): on by
//! default; `0`, `off`, `false` or `no` give today's fresh session after every restart of the engine; any other value is the default. The
//! tests read the field through the config's debug form, so the file builds before the field exists and fails for the missing setting.
#![allow(clippy::unwrap_used)]

use agentd::config::DirectConfig;
use std::collections::BTreeMap;

fn from(pairs: &[(&str, &str)]) -> DirectConfig {
    let m: BTreeMap<String, String> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_string()))
        .collect();
    DirectConfig::from_vars(&|k| m.get(k).cloned())
}

fn shown(d: &DirectConfig) -> String {
    format!("{d:?}")
}

#[test]
fn i277r_the_session_load_switch_is_on_by_default() {
    assert!(
        shown(&from(&[])).contains("session_load: true"),
        "{}",
        shown(&from(&[]))
    );
    assert!(shown(&DirectConfig::default()).contains("session_load: true"));
}

#[test]
fn i277r_zero_switches_the_session_load_off() {
    for off in ["0", " 0 ", "off", "OFF", "false", "no"] {
        let d = from(&[("AGENTD_DIRECT_SESSION_LOAD", off)]);
        assert!(
            shown(&d).contains("session_load: false"),
            "{off:?}: {}",
            shown(&d)
        );
        assert_ne!(d, DirectConfig::default(), "{off:?}");
    }
}

#[test]
fn i277r_a_bad_value_of_the_session_load_switch_is_the_default() {
    for bad in ["", "maybe", "2", "-1", "on", "1"] {
        let d = from(&[("AGENTD_DIRECT_SESSION_LOAD", bad)]);
        assert!(
            shown(&d).contains("session_load: true"),
            "{bad:?}: {}",
            shown(&d)
        );
        assert_eq!(d, from(&[]), "{bad:?}");
    }
}
