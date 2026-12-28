//! Issue 1479: `--fetch-branch` has no count of its own. `ham run --repo cc:<name> --direct` takes every `--fetch-branch` a run needs, in the
//! order given, into the request's `fetchBranches`; the one bound on the list is the start request's size, which the request-size check of
//! every start holds ([`harness_protocol::direct::check_request`], in the words of [`harness_protocol::direct::bound_words`]).

#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, DirectArgs, parse};
use ham_core::models::ModelPrefs;
use ham_core::request::{DirectInputs, direct_run_request_in};
use harness_protocol::direct::{MAX_REQUEST_BYTES, bound_words, check_request};

fn inputs() -> DirectInputs {
    DirectInputs {
        rules: vec![],
        nudge: None,
        skills: vec![],
        attachments: vec![],
        uploads: Vec::new(),
        review: None,
        engine_config: None,
        test_command: None,
    }
}

fn argv(branches: &[String]) -> Vec<String> {
    let mut v: Vec<String> = [
        "Merge the package bases",
        "--repo",
        "cc:hamh-e2e-kit",
        "--direct",
    ]
    .iter()
    .map(|s| s.to_string())
    .collect();
    for b in branches {
        v.push("--fetch-branch".into());
        v.push(b.clone());
    }
    v
}

fn direct(args: &[String]) -> DirectArgs {
    match parse(args).unwrap().command {
        Command::StartDirect(d) => d,
        other => panic!("{other:?}"),
    }
}

fn packages(n: usize) -> Vec<String> {
    (1..=n).map(|i| format!("base/pkg-{i:02}")).collect()
}

#[test]
fn i1479_nine_and_eighteen_fetch_branches_go_into_the_request_in_order() {
    for n in [9, 18] {
        let list = packages(n);
        let d = direct(&argv(&list));
        assert_eq!(d.fetch_branches, list, "{n}");
        let r = direct_run_request_in(
            ham_core::models::builtin(),
            &d,
            inputs(),
            &ModelPrefs::default(),
        )
        .unwrap();
        assert_eq!(r.fetch_branches, list, "{n}");
        assert!(check_request(&r).is_ok(), "{n}");
        // The command line the run is shown with holds every branch again.
        let inv = parse(&argv(&list)).unwrap();
        assert_eq!(parse(&inv.to_argv()).unwrap(), inv, "{n}");
    }
}

#[test]
fn i1479_a_list_too_long_for_the_request_is_refused_by_the_request_size_in_its_words() {
    // 25,000 distinct names of about 250 bytes: more than the start request carries, far fewer than the count the size allows.
    let pad = "x".repeat(240);
    let list: Vec<String> = (0..25_000).map(|i| format!("b{i:05}-{pad}")).collect();
    let d = direct(&argv(&list));
    assert_eq!(d.fetch_branches.len(), 25_000);
    let r = direct_run_request_in(
        ham_core::models::builtin(),
        &d,
        inputs(),
        &ModelPrefs::default(),
    )
    .unwrap();
    assert_eq!(r.fetch_branches, list);
    let e = check_request(&r).unwrap_err();
    assert!(e.bytes > MAX_REQUEST_BYTES, "{e}");
    let words = e.to_string();
    assert!(words.contains(&bound_words()), "{words}");
    assert!(words.contains("fetchBranches"), "{words}");
    assert!(!words.contains("--fetch-branch is given"), "{words}");
}
