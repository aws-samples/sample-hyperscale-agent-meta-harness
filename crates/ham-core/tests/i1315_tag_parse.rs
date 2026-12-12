//! Issue 1315: the parser's `ham tag <runId> <tag>...` and the chat box's `/tag`. The parser reads the words as `/tag` reads its line: a bare
//! word or `kind:value` adds, a word with one leading `-` removes (never an option), every tag in its normal form and once; a line that `/tag`
//! would refuse is a usage error with the reason `/tag` shows, and a credential-shaped tag is never repeated. In the chat box `/tag <words>`
//! stays the screen's word on the run on screen; `ham tag <runId> <words>` typed there is the subcommand, with its preview.
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, TAG_USAGE, parse};
use ham_core::router::{RouteContext, RouteOutcome, route};

const RUN: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";

fn usage(args: &[&str]) -> String {
    parse(args).unwrap_err().to_string()
}

#[test]
fn i1315_ham_tag_parses_adds_and_removals_in_their_normal_form_and_back_to_the_same_argv() {
    let inv = parse(&[
        "tag",
        RUN,
        "Topic:CSV_Export",
        "+tech:rust",
        "-topic:draft",
        "billing",
    ])
    .unwrap();
    assert_eq!(
        inv.command,
        Command::Tag {
            run_id: RUN.into(),
            add: vec![
                "topic:csv-export".into(),
                "tech:rust".into(),
                "topic:billing".into()
            ],
            remove: vec!["topic:draft".into()],
        }
    );
    assert_eq!(
        parse(&inv.to_argv()).unwrap(),
        inv,
        "to_argv reads back unchanged"
    );
    // `--json` stands anywhere, and a removal is no option.
    let inv = parse(&["tag", "--json", RUN, "-topic:draft"]).unwrap();
    assert!(inv.json);
    assert!(matches!(inv.command, Command::Tag { ref remove, .. } if remove == &["topic:draft"]));
}

#[test]
fn i1315_ham_tag_refuses_what_tag_refuses_with_its_reason() {
    assert_eq!(usage(&["tag", RUN]), format!("usage: {TAG_USAGE}"));
    assert_eq!(usage(&["tag"]), "usage: ham tag needs <runId>");
    for (args, reason) in [
        (
            vec!["tag", RUN, "label:billing"],
            "the kind of a tag is project, topic or tech",
        ),
        (
            vec!["tag", RUN, "topic:a", "-topic:a"],
            "one edit cannot add and remove the same tag (topic:a)",
        ),
        (vec!["tag", RUN, "-"], "a + or - needs a tag after it"),
        (
            vec!["tag", RUN, "topic:done"],
            "a status word such as done or blocked is not a tag",
        ),
    ] {
        let said = usage(&args);
        assert!(said.starts_with("usage: ham tag: "), "{args:?}: {said}");
        assert!(said.contains(reason), "{args:?}: {said}");
    }
    let thirteen: Vec<String> = (0..13).map(|i| format!("topic:t-{i}")).collect();
    let mut args = vec!["tag", RUN];
    args.extend(thirteen.iter().map(String::as_str));
    assert!(usage(&args).contains("too many tags"), "{}", usage(&args));
    assert!(usage(&["tag", RUN, "--bogus"]).contains("unknown option \"--bogus\""));
    assert!(usage(&["tag", "not a run!", "topic:x"]).contains("run id first"));
    let key = ["AK", "IA", "IOSFODNN7", "EXAMPLE"].concat();
    let said = usage(&["tag", RUN, &format!("tech:{key}")]);
    assert!(
        said.contains("looks like a key, token or password"),
        "{said}"
    );
    assert!(!said.contains(&key), "never printed back: {said}");
}

#[test]
fn i1315_slash_tag_stays_the_screen_word_and_ham_tag_in_the_box_is_the_subcommand() {
    let focus = RouteContext {
        focused_run: Some(RUN.to_string()),
        tainted: false,
    };
    assert_eq!(
        route("/tag +project:x -tech:s3 csv", &focus),
        RouteOutcome::Ui {
            word: "tag",
            args: vec!["+project:x".into(), "-tech:s3".into(), "csv".into()],
        }
    );
    // Without a run on screen it is the same word: the screen says to open a run first.
    assert!(matches!(
        route("/tag topic:x", &RouteContext::default()),
        RouteOutcome::Ui { word: "tag", .. }
    ));
    match route(&format!("ham tag {RUN} topic:x"), &RouteContext::default()) {
        RouteOutcome::Command {
            invocation,
            preview,
            ..
        } => {
            assert!(matches!(invocation.command, Command::Tag { .. }));
            assert!(
                preview.is_some(),
                "it changes a run: a preview and a second Enter"
            );
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn i1315_slash_tag_with_run_is_the_subcommand_on_that_run() {
    let other = "01BX5ZZKBKACTAV9WEVGEMMVRZ";
    let focus = RouteContext {
        focused_run: Some(RUN.to_string()),
        tainted: false,
    };
    match route(&format!("/tag --run {other} topic:x -tech:y"), &focus) {
        RouteOutcome::Command { argv, preview, .. } => {
            assert_eq!(argv, ["tag", other, "topic:x", "-tech:y"]);
            assert!(preview.is_some());
        }
        o => panic!("{o:?}"),
    }
    assert!(matches!(
        route("/tag --run notaulid topic:x", &focus),
        RouteOutcome::Refused { .. }
    ));
}
