//! Issue 1349: the pure side of `ham review` (`ham_core::review_group`): the spec of the lanes and its digest, the group digest and the
//! Idempotency-Key of each slot (the framing of `followup::start_key`), the group line and where a prompt holds it, the prompts of a lane and of a
//! skeptic, membership read from the stored prompt alone, the FINDING and VERDICT records, the quotation check, the slot states and the reasons
//! of an incomplete review. The fixed vectors were computed apart from this crate (Python's hashlib over the same framing).
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, Invocation, SUBCOMMANDS, parse};
use ham_core::registry::{self, Effects, class_of, effects_of};
use ham_core::review;
use ham_core::review_group::{self as rg, Gap, GroupLine, Quote, Role, SlotName, SlotState};
use harness_protocol::goal::GoalStatus;
use sha2::{Digest, Sha256};

const R: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
const L: &str = "01BX5ZZKBKACTAV9WEVGEMMVRZ";
const B: &str = "1111111111111111111111111111111111111111";
const P: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";
const HL: &str = "3f2a9c1d5b7e4a60918273645f0e1d2c3b4a5968";
const SPEC: &[u8] = b"## alpha\nIs it right?\n";

/// The words no text of the command may say about a run or a change.
const NEVER: [&str; 4] = ["PASSED", "verified", "tested", "approved"];

fn hex(b: &[u8]) -> String {
    Sha256::digest(b)
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

fn says_none_of_never(text: &str) {
    for w in NEVER {
        assert!(!text.contains(w), "{w:?} in {text:?}");
    }
}

fn group() -> (rg::Spec, rg::Group) {
    let spec = rg::parse_spec(SPEC).unwrap();
    let g = rg::Group::new(R, B, P, &spec);
    (spec, g)
}

// ---- the spec ---------------------------------------------------------------------------------------------------------------------------

#[test]
fn i1349_the_built_in_spec_has_four_lanes_and_a_skeptic_question() {
    let s = rg::builtin_spec();
    let names: Vec<&str> = s.lanes.iter().map(|l| l.name.as_str()).collect();
    assert_eq!(
        names,
        [
            "fixture-reachability",
            "effects-on-existing",
            "behaviour-and-mutation",
            "goals-and-scope"
        ]
    );
    assert!(s.lanes.iter().all(|l| !l.question.trim().is_empty()));
    assert!(s.skeptic.as_deref().is_some_and(|q| !q.trim().is_empty()));
    // The question a spec without a skeptic section gets is the built-in spec's own.
    assert_eq!(s.skeptic.as_deref(), Some(rg::BUILTIN_SKEPTIC));
    assert_eq!(s.digest, hex(rg::BUILTIN_SPEC.as_bytes()));
    says_none_of_never(rg::BUILTIN_SPEC);
}

#[test]
fn i1349_a_spec_splits_into_lanes_at_its_level_two_headings() {
    let text = "Lines before the first lane are no lane.\n\n## a\nFirst question.\n### a detail\nstill a's.\n\n## b_2\nSecond.\n## skeptic\nRefute it.\n";
    let s = rg::parse_spec(text.as_bytes()).unwrap();
    assert_eq!(s.lanes.len(), 2);
    assert_eq!(s.lanes[0].name, "a");
    assert!(s.lanes[0].question.contains("First question."));
    assert!(
        s.lanes[0].question.contains("### a detail"),
        "{:?}",
        s.lanes[0]
    );
    assert!(!s.lanes[0].question.contains("Second."));
    assert_eq!(s.lanes[1].name, "b_2");
    assert_eq!(s.lanes[1].question, "Second.");
    assert_eq!(s.skeptic.as_deref(), Some("Refute it."));
    assert_eq!(s.digest, hex(text.as_bytes()));
    // The lines before the first lane count in the digest.
    let other = text.replacen("are no lane", "are no lanes", 1);
    assert_ne!(rg::parse_spec(other.as_bytes()).unwrap().digest, s.digest);
    // Without a skeptic section the built-in question is the skeptic's.
    assert_eq!(rg::parse_spec(SPEC).unwrap().skeptic, None);
}

#[test]
fn i1349_a_bad_spec_is_refused_with_a_reason() {
    for (bad, why) in [
        ("", "no lane"),
        ("Only an introduction.\n", "no lane"),
        ("## skeptic\nRefute it.\n", "no lane"),
        ("## a\n\n## b\nSecond.\n", "empty question"),
        ("## a\nOne.\n## a\nTwo.\n", "repeated name"),
        (
            "## a\nOne.\n## skeptic\nx\n## skeptic\ny\n",
            "two skeptic sections",
        ),
        ("## a b\nOne.\n", "a name with a space"),
        ("## \nOne.\n", "an empty name"),
        ("## a/b\nOne.\n", "a name with a slash"),
    ] {
        let e = rg::parse_spec(bad.as_bytes()).unwrap_err();
        assert!(!e.is_empty(), "{why}");
    }
    assert!(rg::parse_spec(&[0xff, 0xfe, b'#']).is_err(), "not UTF-8");
}

// ---- digests and keys --------------------------------------------------------------------------------------------------------------------

#[test]
fn i1349_the_framing_gives_fixed_digests_and_keys() {
    assert_eq!(
        rg::frame(&[R, B, P, "x"]),
        format!("26:{R}\n40:{B}\n40:{P}\n1:x")
    );
    let (spec, g) = group();
    assert_eq!(
        spec.digest,
        "c5864acfb76f26ef41b87a29bd58e09e266b105ba0af097f17e69e735563c4fe"
    );
    assert_eq!(
        g.digest,
        "38b581c097e9e8ffd9d3cffdcb4394ce32df35952135bc701ea90a6c750e02f1"
    );
    assert_eq!(
        g.key("alpha", Role::Lane),
        "rv-e3bf2165ff1430e48ee09a191e19edcaec4f3dc40ff0d64f525b97c0a23b112c"
    );
    assert_eq!(
        g.key("alpha", Role::Skeptic),
        "rv-ca63254fac911eff1c18668d20cc0748bba04f88f0167ec9c23e9e7966196da2"
    );
    // One more byte of the spec, or another proposed head, is another group with other keys.
    let spec2 = rg::parse_spec(b"## alpha\nIs it right? \n").unwrap();
    let g2 = rg::Group::new(R, B, P, &spec2);
    assert_ne!(g2.digest, g.digest);
    assert_ne!(g2.key("alpha", Role::Lane), g.key("alpha", Role::Lane));
    let g3 = rg::Group::new(R, B, HL, &spec);
    assert_ne!(g3.key("alpha", Role::Lane), g.key("alpha", Role::Lane));
    // The same inputs give the same key; a key is 'rv-' and 64 lowercase hex digits.
    assert_eq!(
        rg::Group::new(R, B, P, &spec).key("alpha", Role::Lane),
        g.key("alpha", Role::Lane)
    );
    let k = g.key("alpha", Role::Lane);
    assert_eq!(k.len(), 67);
    assert!(
        k[3..]
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    );
}

// ---- the prompts and the group line ------------------------------------------------------------------------------------------------------

#[test]
fn i1349_the_contract_holds_no_blank_line_so_the_group_line_follows_the_first() {
    // The layout the group line relies on: the header and the contract of a review run hold no blank line.
    assert!(!review::prompt(R, B, P, "").contains("\n\n"));
    let (spec, g) = group();
    let p = g.lane_prompt(&spec.lanes[0]);
    assert!(p.starts_with(&review::header_line(R, B, P)), "{p}");
    assert_eq!(review::parse_header(&p).unwrap().run_id, R);
    let after = p.split_once("\n\n").unwrap().1;
    assert_eq!(
        after.lines().next().unwrap(),
        format!(
            "Lane alpha of review group {} (spec {})",
            g.digest, spec.digest
        )
    );
    assert!(p.contains("Is it right?"));
    assert!(p.contains("FINDING "), "the record instructions: {p}");
    assert!(p.contains(&format!("\"revision\":\"{P}\"")), "{p}");
    assert_eq!(
        rg::group_line_of(&p),
        Some(GroupLine {
            lane: "alpha".into(),
            role: Role::Lane,
            group: g.digest.clone(),
            spec: Some(spec.digest.clone()),
        })
    );
    // The prompt is review::prompt with the lane's text, unchanged.
    assert_eq!(review::prompt(R, B, P, after), p);
}

#[test]
fn i1349_a_skeptic_prompt_binds_the_lane_run_its_head_and_the_reviewed_head() {
    let (spec, g) = group();
    let p = g.skeptic_prompt("alpha", L, P, HL, spec.skeptic.as_deref());
    let h = review::parse_header(&p).unwrap();
    assert_eq!(
        (h.run_id.as_str(), h.base.as_str(), h.head.as_str()),
        (L, P, HL)
    );
    assert_eq!(
        rg::group_line_of(&p),
        Some(GroupLine {
            lane: "alpha".into(),
            role: Role::Skeptic,
            group: g.digest.clone(),
            spec: None,
        })
    );
    assert_eq!(
        p.split_once("\n\n").unwrap().1.lines().next().unwrap(),
        format!("Skeptic of lane alpha of review group {}", g.digest)
    );
    for words in [
        format!("git show {HL}:review/FINDINGS.md"),
        format!("git show {P}:<path>"),
        "VERDICT ".to_string(),
        rg::BUILTIN_SKEPTIC.to_string(),
    ] {
        assert!(p.contains(&words), "{words:?} is not in: {p}");
    }
    // A spec's own skeptic section replaces the built-in question.
    let own = g.skeptic_prompt("alpha", L, P, HL, Some("Doubt every word."));
    assert!(own.contains("Doubt every word.") && !own.contains(rg::BUILTIN_SKEPTIC));
    // The text this module writes after the contract says none of the words; the contract itself names them only to forbid them.
    says_none_of_never(p.split_once("\n\n").unwrap().1);
}

#[test]
fn i1349_membership_comes_from_the_stored_prompt_alone() {
    let (spec, g) = group();
    let lane = g.lane_prompt(&spec.lanes[0]);
    let want = rg::Want {
        from: R,
        group: &g.digest,
        lane: "alpha",
        role: Role::Lane,
    };
    assert!(rg::is_member(&lane, Some(R), &want));
    assert!(!rg::is_member(&lane, Some(L), &want), "wrong continueFrom");
    assert!(!rg::is_member(&lane, None, &want), "no continueFrom");
    let other_spec = rg::parse_spec(b"## alpha\nOther.\n").unwrap();
    let other = rg::Group::new(R, B, P, &other_spec);
    assert!(
        !rg::is_member(&other.lane_prompt(&other_spec.lanes[0]), Some(R), &want),
        "wrong digest"
    );
    let beta = rg::Lane {
        name: "beta".into(),
        question: "Is it right?".into(),
    };
    assert!(
        !rg::is_member(&g.lane_prompt(&beta), Some(R), &want),
        "wrong lane"
    );
    let as_skeptic = rg::Want {
        role: Role::Skeptic,
        ..want
    };
    assert!(!rg::is_member(&lane, Some(R), &as_skeptic), "wrong role");
    // The line placed later in the text, and a prompt that is no review run, are no members.
    let line = format!(
        "Lane alpha of review group {} (spec {})",
        g.digest, spec.digest
    );
    // Both digests of the line are 64 lower-case hex digits.
    let at = |l: &str| rg::group_line_of(&review::prompt(R, B, P, l));
    assert!(at(&line).is_some());
    for digest in [&g.digest, &spec.digest] {
        assert!(
            at(&line.replace(digest.as_str(), &digest[1..])).is_none(),
            "{line}"
        );
        assert!(
            at(&line.replace(digest.as_str(), &"A".repeat(64))).is_none(),
            "{line}"
        );
    }
    let later = review::prompt(R, B, P, &format!("Some words first.\n{line}"));
    assert!(!rg::is_member(&later, Some(R), &want));
    let no_header = format!("Review this.\n\n{line}\nIs it right?");
    assert!(!rg::is_member(&no_header, Some(R), &want));
    // A header that names another run than the one the run continues is no member either.
    let other_run = g.lane_prompt(&spec.lanes[0]).replacen(R, L, 1);
    assert!(!rg::is_member(&other_run, Some(R), &want));
    // A skeptic is a member of its lane's slot when it continues the lane run its header names.
    let sk = g.skeptic_prompt("alpha", L, P, HL, None);
    let short = sk.replace(&g.digest, &g.digest[1..]);
    assert!(rg::group_line_of(&sk).is_some() && rg::group_line_of(&short).is_none());
    let want_sk = rg::Want {
        from: L,
        group: &g.digest,
        lane: "alpha",
        role: Role::Skeptic,
    };
    assert!(rg::is_member(&sk, Some(L), &want_sk));
    assert!(!rg::is_member(&sk, Some(R), &want_sk));
}

// ---- records --------------------------------------------------------------------------------------------------------------------------------

fn finding(id: &str, sev: &str, file: &str, line: i64, quote: &str) -> String {
    format!(
        "FINDING {{\"id\":\"{id}\",\"severity\":\"{sev}\",\"file\":\"{file}\",\"line\":{line},\"revision\":\"{P}\",\"quote\":\"{quote}\"}}\n"
    )
}

#[test]
fn i1349_records_are_read_inside_the_findings_section_only() {
    let report = [
        "# Review\n## Files and lines examined\n".to_string(),
        finding("F9", "low", "a", 1, "x"),
        "## Findings\nProse about it.\n".to_string(),
        finding("F1", "high", "src/a.rs", 12, "let x = 1;"),
        finding("F2", "medium", "src/b.rs", 3, "a\\nb"),
        finding("F3", "severe", "src/b.rs", 3, "a"),
        finding("F4", "low", "src/b.rs", 0, "a"),
        "FINDING not json\n".to_string(),
        "## Evidence\n".to_string(),
        finding("F8", "low", "a", 1, "x"),
        "## Coverage gaps\nNone\n".to_string(),
    ]
    .concat();
    let r = rg::findings_of(&report);
    let ids: Vec<&str> = r.items.iter().map(|f| f.id.as_str()).collect();
    assert_eq!(ids, ["F1", "F2"]);
    assert_eq!(r.items[0].line, 12);
    assert_eq!(r.items[0].severity, "high");
    assert_eq!(r.items[0].file, "src/a.rs");
    assert_eq!(r.items[0].revision, P);
    assert_eq!(r.items[1].quote, "a\nb");
    assert_eq!(r.bad.len(), 3, "{:?}", r.bad);
    let dup = [
        "## Findings\n".to_string(),
        finding("F1", "low", "a", 1, "x"),
        finding("F1", "low", "b", 2, "y"),
        finding("F2", "low", "b", 2, "y"),
    ]
    .concat();
    assert_eq!(rg::duplicate_ids(&rg::findings_of(&dup).items), ["F1"]);
    let verdicts = "## Findings\nVERDICT {\"id\":\"F1\",\"verdict\":\"stands\",\"reason\":\"line 12 says so\"}\n\
VERDICT {\"id\":\"F2\",\"verdict\":\"approved\",\"reason\":\"no\"}\n\
VERDICT {\"id\":\"F3\",\"verdict\":\"unsure\",\"reason\":\"\"}\n\
VERDICT {\"id\":\"F4\",\"verdict\":\"refuted\",\"reason\":\"line 4 differs\"}\n";
    let v = rg::verdicts_of(verdicts);
    let words: Vec<rg::VerdictWord> = v.items.iter().map(|x| x.verdict).collect();
    assert_eq!(
        words,
        [
            rg::VerdictWord::Stands,
            rg::VerdictWord::Unsure,
            rg::VerdictWord::Refuted
        ]
    );
    assert_eq!(v.items[0].reason, "line 12 says so");
    assert_eq!(
        v.bad.len(),
        1,
        "a verdict word outside the three is no record"
    );
    assert_eq!(rg::VerdictWord::Refuted.word(), "refuted");
    // A report with no Findings heading holds no record.
    let none = rg::findings_of(&finding("F1", "low", "a", 1, "x"));
    assert!(none.items.is_empty() && none.bad.is_empty());
}

#[test]
fn i1349_a_quotation_is_found_at_its_line_at_another_line_or_not_at_all() {
    let file = "fn a() {}\nlet x = 1;\nb\nlet y = 2;\n";
    assert_eq!(rg::check_quote(file, 2, "let x = 1;"), Quote::AtLine);
    assert_eq!(rg::check_quote(file, 1, "let x = 1;"), Quote::OtherLine(2));
    assert_eq!(rg::check_quote(file, 2, "let z = 3;"), Quote::NotFound);
    assert_eq!(
        rg::check_quote(file, 1, "fn a() {}\nlet x = 1;"),
        Quote::AtLine
    );
    assert_eq!(rg::check_quote(file, 9, "b"), Quote::OtherLine(3));
    assert_eq!(rg::check_quote(file, 1, ""), Quote::NotFound);
    for ok in ["src/a.rs", "a", "docs/x y.md"] {
        assert!(rg::safe_path(ok), "{ok}");
    }
    for bad in [
        "",
        "/etc/hosts",
        "../a",
        "a/../b",
        "a/./b",
        "a\\b",
        "a//b",
        "a/",
        "a\u{1b}b",
    ] {
        assert!(!rg::safe_path(bad), "{bad:?}");
    }
}

#[test]
fn i1349_a_hash_line_inside_a_code_fence_is_no_heading_of_the_report() {
    // A finding's prose may quote a script whose comment line starts with `#`: inside a fence it is code, so the records after it stay in the
    // Findings section and none is lost.
    let report = [
        "## Findings\nThe script reads:\n```sh\n# set up the tree\nmake all\n```\n".to_string(),
        finding("F1", "low", "scripts/a.sh", 1, "# set up the tree"),
        "~~~python\n## not a heading either\n~~~\n".to_string(),
        finding("F2", "low", "a.py", 2, "x"),
        "## Evidence\n".to_string(),
        finding("F3", "low", "a", 1, "x"),
    ]
    .concat();
    let ids: Vec<String> = rg::findings_of(&report)
        .items
        .into_iter()
        .map(|f| f.id)
        .collect();
    assert_eq!(ids, ["F1", "F2"]);
}

// ---- states and reasons ----------------------------------------------------------------------------------------------------------------

#[test]
fn i1349_slot_states_and_their_words() {
    assert_eq!(rg::state_of(GoalStatus::Active, false), SlotState::Working);
    assert_eq!(rg::state_of(GoalStatus::Active, true), SlotState::Waiting);
    for s in [
        GoalStatus::Complete,
        GoalStatus::Paused,
        GoalStatus::Stalled,
    ] {
        assert_eq!(rg::state_of(s, false), SlotState::Delivered);
    }
    assert_eq!(
        rg::state_of(GoalStatus::Blocked, false),
        SlotState::Ended("blocked".into())
    );
    assert_eq!(SlotState::Waiting.word(), "waiting");
    assert_eq!(SlotState::Working.word(), "working");
    assert_eq!(SlotState::Delivered.word(), "delivered");
    assert_eq!(
        SlotState::Ended("cleared".into()).word(),
        "ended without delivering (cleared)"
    );
    assert_eq!(
        SlotState::Ambiguous(vec![R.into(), L.into()]).word(),
        format!("ambiguous ({R}, {L})")
    );
    assert_eq!(SlotState::NotStarted.word(), "not started");
    assert_eq!(Role::Lane.word(), "lane");
    assert_eq!(Role::Skeptic.word(), "skeptic");
}

#[test]
fn i1349_every_reason_names_its_slot_and_none_says_passed() {
    let lane = SlotName {
        role: Role::Lane,
        lane: "alpha".into(),
    };
    let sk = SlotName {
        role: Role::Skeptic,
        lane: "alpha".into(),
    };
    let gaps = vec![
        Gap::Slot(lane.clone(), SlotState::NotStarted),
        Gap::Slot(sk.clone(), SlotState::Waiting),
        Gap::Slot(lane.clone(), SlotState::Working),
        Gap::Slot(lane.clone(), SlotState::Ended("blocked".into())),
        Gap::Slot(lane.clone(), SlotState::Ambiguous(vec![R.into(), L.into()])),
        Gap::NoReport(lane.clone(), L.into()),
        Gap::Headings(lane.clone(), L.into(), vec!["Evidence"]),
        Gap::Outside(lane.clone(), L.into(), vec!["src/a.rs".into()]),
        Gap::NoChanges(lane.clone(), L.into(), "the delivery has none".into()),
        Gap::BadRecord(lane.clone(), L.into(), "FINDING not json".into()),
        Gap::DuplicateId("alpha".into(), "F1".into()),
        Gap::NoVerdict("alpha".into(), "F1".into()),
        Gap::ManyVerdicts("alpha".into(), "F1".into(), 2),
        Gap::NoZip(L.into(), "no zip".into()),
    ];
    for g in &gaps {
        let s = g.sentence();
        assert!(s.contains("alpha") || s.contains(L), "{s}");
        says_none_of_never(&s);
    }
    let line = rg::incomplete_line(&gaps);
    assert!(line.starts_with("INCOMPLETE: "), "{line}");
    assert!(
        line.contains("lane alpha") && line.contains("skeptic of lane alpha"),
        "{line}"
    );
    // A worker's text in a reason reaches the terminal without its escape sequences.
    let odd = Gap::Outside(
        lane.clone(),
        L.into(),
        vec!["src/\u{1b}]0;x\u{7}.rs".into()],
    );
    assert!(!odd.sentence().contains('\u{1b}'));
    let (_, g) = group();
    assert_eq!(
        rg::complete_line(&g.digest, 3, 4),
        format!(
            "review group {}: 3 findings from 4 lanes; every lane and skeptic delivered",
            g.digest
        )
    );
    says_none_of_never(review::NOT_APPROVAL);
}

// ---- the command --------------------------------------------------------------------------------------------------------------------------

#[test]
fn i1349_the_two_forms_parse_and_read_back_unchanged() {
    assert!(SUBCOMMANDS.contains(&"review"));
    for (argv, spec, findings) in [
        (vec!["review", R], None, false),
        (
            vec!["review", R, "--spec", "lanes.md"],
            Some("lanes.md"),
            false,
        ),
        (vec!["review", R, "--findings"], None, true),
        (
            vec!["review", R, "--findings", "--spec", "lanes.md"],
            Some("lanes.md"),
            true,
        ),
    ] {
        let inv = parse(&argv).unwrap();
        assert_eq!(
            inv.command,
            Command::Review {
                run_id: R.into(),
                spec: spec.map(str::to_string),
                findings,
            },
            "{argv:?}"
        );
        assert_eq!(parse(&inv.to_argv()), Ok(inv.clone()));
        let json = Invocation { json: true, ..inv };
        assert_eq!(parse(&json.to_argv()), Ok(json));
    }
    for bad in [
        vec!["review"],
        vec!["review", "not-a-run"],
        vec!["review", R, "--spec", "a.md", "--spec", "b.md"],
        vec!["review", R, "--lanes", "4"],
        vec!["review", R, "--spec"],
        vec!["review", R, "extra"],
    ] {
        let e = parse(&bad).unwrap_err();
        assert!(e.to_string().starts_with("usage:"), "{bad:?}: {e}");
    }
}

#[test]
fn i1349_the_registry_help_and_effects_rows() {
    let e = registry::subcommand("review").unwrap();
    assert_eq!(e.name, "review");
    assert!(e.help.len() <= 80);
    let start = parse(&["review", R]).unwrap().command;
    let findings = parse(&["review", R, "--findings"]).unwrap().command;
    assert_eq!(
        effects_of(&start),
        Effects::BILLABLE.union(Effects::TERMINAL_HANDOFF)
    );
    assert_eq!(effects_of(&findings), Effects::LOCAL_WRITE);
    assert!(class_of(&start).needs_confirm());
    assert!(!class_of(&findings).needs_confirm());
    assert_eq!(e.effects, effects_of(&start).union(effects_of(&findings)));
    let help = ham_core::help::command_text("review").unwrap();
    for words in ["ham review <runId>", "--spec", "--findings", "--json"] {
        assert!(help.contains(words), "{words:?} not in {help}");
    }
    says_none_of_never(&help);
}

// ---- the review of issue 1349 -------------------------------------------------------------------------------------------------------------

#[test]
fn d1349fix_a_hash_line_inside_findings_keeps_the_later_findings() {
    // A heading is at most three spaces and one to six `#` followed by a space or the end of the line (CommonMark ATX): a Rust attribute or an
    // issue number at the start of a line of prose stays inside the Findings section, so the records after it are read.
    let report = [
        "## Findings\nThe struct reads:\n#[derive(Debug)]\n".to_string(),
        finding("F1", "low", "src/a.rs", 1, "#[derive(Debug)]"),
        "#1349 asks for this.\n#!/bin/sh\n".to_string(),
        finding("F2", "low", "src/b.rs", 2, "x"),
        "##Evidence\n".to_string(),
        finding("F3", "low", "src/c.rs", 3, "y"),
        "## Evidence\n".to_string(),
        finding("F4", "low", "a", 1, "x"),
        "#\n".to_string(),
        finding("F5", "low", "a", 1, "x"),
    ]
    .concat();
    let ids: Vec<String> = rg::findings_of(&report)
        .items
        .into_iter()
        .map(|f| f.id)
        .collect();
    assert_eq!(ids, ["F1", "F2", "F3"]);
}

fn delivered(role: Role, lane: &str, run_id: &str, report: String) -> rg::Delivered {
    rg::Delivered {
        name: SlotName {
            role,
            lane: lane.into(),
        },
        run_id: run_id.into(),
        report,
    }
}

#[test]
fn d1349fix_a_verdict_for_no_finding_is_a_gap() {
    let (_, g) = group();
    let lane = [
        "## Findings\n".to_string(),
        finding("F1", "high", "src/a.rs", 1, "let x = 1;"),
    ]
    .concat();
    let skeptic = "## Findings\n\
VERDICT {\"id\":\"F1\",\"verdict\":\"stands\",\"reason\":\"line 1 says so\"}\n\
VERDICT {\"id\":\"F7\",\"verdict\":\"refuted\",\"reason\":\"no such finding\"}\n"
        .to_string();
    let done = [
        delivered(Role::Lane, "alpha", L, lane),
        delivered(Role::Skeptic, "alpha", R, skeptic),
    ];
    let (rows, gaps) = rg::assemble(&g, &["alpha".to_string()], &done, &|_| {
        Ok("let x = 1;\n".to_string())
    });
    // The finding with its verdict is still listed.
    assert_eq!(rows.len(), 1);
    assert!(rows[0].verdict.is_some());
    let reasons: Vec<String> = gaps.iter().map(Gap::sentence).collect();
    assert_eq!(
        reasons,
        ["verdict for no finding F7 in lane alpha"],
        "{gaps:?}"
    );
    let text = rg::findings_text(&g, 1, &[], &rows, &gaps);
    let last = text.last().unwrap();
    assert!(
        last.starts_with("INCOMPLETE: ")
            && last.contains("verdict for no finding F7 in lane alpha"),
        "{last}"
    );
    let v = rg::findings_json(&g, &[], &rows, &gaps);
    assert_eq!(v["incomplete"], true);
}

#[test]
fn d1349fix_a_line_near_the_largest_number_is_not_found_and_does_not_panic() {
    let file = "fn a() {}\nlet x = 1;\nlet y = 2;\n";
    let largest: u64 = 18446744073709551615;
    assert_eq!(
        rg::check_quote(file, largest, "let z = 3;\nlet w = 4;"),
        Quote::NotFound
    );
    // The quotation is not at the named line; it is still found where it stands.
    assert_eq!(
        rg::check_quote(file, largest, "let x = 1;\nlet y = 2;"),
        Quote::OtherLine(2)
    );
}

#[test]
fn d1349fix_the_heading_check_of_a_group_report_follows_the_records_reader() {
    let all = "## Files and lines examined\n## Findings\n## Evidence\n## Coverage gaps\n";
    assert_eq!(rg::headings_in(all).1, Vec::<&str>::new());
    // A tab after the marks makes a heading too (CommonMark ATX).
    let tab = all.replace("## Findings", "##\tFindings");
    assert_eq!(rg::headings_in(&tab).1, Vec::<&str>::new());
    for (label, text) in [
        ("no space", all.replace("## Findings", "##Findings")),
        (
            "fenced",
            all.replace("## Findings", "```\n## Findings\n```"),
        ),
    ] {
        assert_eq!(rg::headings_in(&text).1, ["Findings"], "{label}");
        // The plain review check of a single review run keeps its own rule.
        assert!(review::headings_in(&text).1.is_empty(), "{label}");
    }
}

/// Issue 1349, review: a heading line holds at most three leading spaces and one to six marks, as CommonMark reads an ATX heading. Four
/// spaces make an indented code line and seven marks a paragraph; three spaces with six marks is a heading.
#[test]
fn i1349_a_heading_has_at_most_three_leading_spaces_and_six_marks() {
    let all = "## Files and lines examined\n## Findings\n## Evidence\n## Coverage gaps\n";
    for (label, findings) in [
        ("four leading spaces", "    ## Findings"),
        ("seven marks", "####### Findings"),
    ] {
        let text = all.replace("## Findings", findings);
        assert_eq!(rg::headings_in(&text).1, ["Findings"], "{label}");
    }
    for (label, findings) in [
        ("three leading spaces and six marks", "   ###### Findings"),
        ("one mark", "# Findings"),
        ("six marks", "###### Findings"),
    ] {
        let text = all.replace("## Findings", findings);
        assert_eq!(rg::headings_in(&text).1, Vec::<&str>::new(), "{label}");
    }
}
