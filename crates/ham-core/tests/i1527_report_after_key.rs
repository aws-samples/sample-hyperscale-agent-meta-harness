//! Issue 1527: the switch `run.report_after_delivery` (off by default) has a run delivered before its clean-checkout test report runs. It adds no
//! member to a request: the start says it with a query word, so the request is the same whatever the switch says.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, parse};
use ham_core::config::{parse_config, report_after_delivery};
use ham_core::request::{DirectInputs, resolve_run_settings};
use ham_core::settings::{Applies, DefaultValue, Group, Key, Kind};

const NAME: &str = "run.report_after_delivery";

fn file(value: &str) -> String {
    format!("configVersion = 1\n[run]\nreport_after_delivery = {value}\n")
}

#[test]
fn i1527_the_switch_is_off_and_read_from_the_file_alone() {
    let row = Key::lookup(NAME).unwrap().row();
    assert_eq!(
        (row.default, row.default_text),
        (DefaultValue::Bool(false), "off")
    );
    assert_eq!(
        (row.file, row.kind, row.group),
        (("run", "report_after_delivery"), Kind::Bool, Group::Run)
    );
    assert_eq!((row.wire, row.env, row.flag), (None, "", ""));
    // The client reads it once, when it connects.
    assert_eq!(row.applies, Applies::Restart);
    let unset = "configVersion = 1\n".to_string();
    for (config, want) in [(unset, false), (file("false"), false), (file("true"), true)] {
        let cfg = parse_config(&config).unwrap();
        assert_eq!(report_after_delivery(&cfg), want, "{config}");
    }
}

#[test]
fn i1527_the_request_of_a_start_does_not_change() {
    let request = |config: &str| {
        let parsed = parse(&["Repair the parser", "--s3-only", "--direct"]).unwrap();
        let Command::StartDirect(args) = parsed.command else {
            panic!("not a start");
        };
        let settings =
            resolve_run_settings(&parse_config(config).unwrap(), &|_| None, &args, false);
        let request = settings.unwrap().request(DirectInputs::default()).unwrap();
        serde_json::to_vec(&request).unwrap()
    };
    assert_eq!(request(&file("true")), request("configVersion = 1\n"));
}
