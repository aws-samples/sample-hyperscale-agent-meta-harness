//! Issue 1346: every text of the report that is cut to a length has its values hidden first. A cut in front of the hiding can leave a part of a
//! value that no form matches any more, and that part would stand in a reason, in the `Tests` line and in EVIDENCE.md. And a command that may
//! have run out of disk, by its words alone, keeps its exit code in the reason, as one on a short volume does.
#![allow(clippy::unwrap_used)]

use crate::common;
use crate::i1346d_report_full_disk::Figures;
use agentd::direct::report::base::{CommandLines, LOG_KEEP, StepLog, report_md};
use agentd::direct::report::parse::OutputScan;
use agentd::direct::report::plan::{Plan, PlannedStep, plan_with_notes};
use agentd::direct::report::progress::Progress;
use agentd::direct::report::run::{
    RunEnv, checkout, disk_words, runtime_socket_state, shell_check,
};
use agentd::direct::report::services::{
    Declared, Kind, no_stand_in_lines, stand_in_sentence, without_stand_in,
};
use agentd::direct::report::volumes::{DISK_RULE, DiskRule};
use agentd::direct::report::{Settings, run_steps};
use agentd::events::EventRecorder;
use harness_core::refusal::redact;
use harness_protocol::direct::{TestCommandSource, TestReport, TestStep, TestStepRole};
use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

const FIGURES: &str = "5000 of 8000 MiB and 400000 of 500000 inodes free on the report's volume";

/// A value made here, so that none of this form is in the file: lower-case letters only, which nothing knows without its name.
fn named_value(n: usize) -> String {
    ('a'..='z').cycle().take(n).collect()
}

/// A value the report knows by its form alone, when it is whole: 45 characters of three kinds. 39 of them are no such value.
fn opaque() -> String {
    let kinds = ('A'..='Z').zip('a'..='z').zip(('0'..='9').cycle());
    kinds.flat_map(|((a, b), c)| [a, b, c]).take(45).collect()
}

/// No part of `value` of eight characters is in `text`.
fn holds_no_part(text: &str, value: &str) {
    let found = value.as_bytes().windows(8).find(|w| {
        let part = std::str::from_utf8(w).unwrap();
        text.contains(part)
    });
    assert_eq!(found, None, "a part of the value stays in {text:?}");
}

fn env(work: PathBuf, vars: &[(&str, &str)]) -> RunEnv {
    RunEnv {
        sandbox: None,
        work,
        run_as: None,
        path: vec![PathBuf::from("/usr/bin"), PathBuf::from("/bin")],
        engine_env: vars
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect::<BTreeMap<_, _>>(),
        engine_home: None,
        cargo_config: None,
        tmp: None,
    }
}

fn step(role: TestStepRole, command: &str) -> PlannedStep {
    PlannedStep {
        role,
        source: TestCommandSource::TestCommandFile,
        command: command.into(),
        logged: None,
        install: None,
        fallback: None,
    }
}

/// The report of `sh told`, which prints `printed` and exits with `code`, on a disk with room on every volume.
async fn told(label: &str, printed: &str, code: i32, secret: Option<&str>) -> TestReport {
    let base = common::scratch(label);
    let (work, figures) = (base.join("work"), base.join("figures"));
    std::fs::create_dir_all(&work).unwrap();
    std::fs::write(&figures, "5000 400000").unwrap();
    std::fs::write(base.join("text"), format!("{printed}\n")).unwrap();
    std::fs::write(base.join("told"), format!("cat text; exit {code}\n")).unwrap();
    let secrets: Vec<String> = secret.iter().map(|s| s.to_string()).collect();
    let vars: Vec<(&str, &str)> = secret.iter().map(|s| ("BROKER_PASSWORD", *s)).collect();
    let env = env(work, &vars);
    let steps = [step(TestStepRole::Test, "sh told")];
    let settings = Settings::from_vars(&|_: &str| None);
    let progress = Progress::new(EventRecorder::new("R1", "direct"));
    let now = Instant::now();
    let run = run_steps(
        &env,
        &steps,
        &base,
        &settings,
        now,
        &progress,
        &[],
        &secrets,
    );
    let rule = DiskRule {
        probe: Arc::new(Figures {
            file: figures,
            shm: None,
        }),
        low_mb: 512,
    };
    let (steps, status, reason) = DISK_RULE.scope(rule, run).await;
    TestReport {
        schema_version: 1,
        run_id: "R1".into(),
        head_sha: "a".repeat(40),
        status,
        reason,
        started_at: None,
        duration_ms: 1,
        steps,
        summary: None,
    }
}

/// The line that names the full disk is kept to its last 100 characters, and a value lies across the place where they begin.
#[tokio::test(flavor = "multi_thread")]
async fn i1346h_no_part_of_a_value_stays_in_the_line_about_the_disk() {
    let value = named_value(90);
    // By its name in the output, and by the value alone for the password of a server the report started.
    for (line, secret) in [
        (
            format!("cp: {}={value} No space left on device", "password"),
            None,
        ),
        (
            format!("cp: {value}: No space left on device"),
            Some(value.as_str()),
        ),
    ] {
        let r = told("i1346h-disk", &line, 7, secret).await;
        let why = r.steps[0].not_run_reason().unwrap_or_default().to_string();
        assert!(why.starts_with("may have run out of disk"), "{r:?}");
        assert!(why.ends_with("No space left on device"), "{why}");
        let summary = r.summary();
        for text in [&why, &summary.sentence(), &summary.details.join("\n")] {
            holds_no_part(text, &value);
        }
        holds_no_part(&r.steps[0].output_tail, &value);
    }
}

/// A key that is not closed on the line reaches over the system's words: the fact of the full disk stays, with those words alone.
#[test]
fn i1346h_a_value_that_reaches_over_the_words_leaves_the_words() {
    let mut scan = OutputScan::new(4096);
    let frame = format!("-----BEGIN {} KEY-----", "PRIVATE");
    let value = named_value(40);
    scan.feed(format!("cp: {frame} {value} No space left on device\n").as_bytes());
    let line = scan.finish("make test").out_of_disk.unwrap();
    holds_no_part(&line, &value);
    assert_eq!(line, "No space left on device");
}

/// Point 3 of the reading: every volume had room, so the failure may be the repository's own, and the reason has the exit code.
#[tokio::test(flavor = "multi_thread")]
async fn i1346h_a_command_that_may_have_run_out_of_disk_keeps_its_exit_code() {
    let r = told("i1346h-code", "cp: No space left on device", 7, None).await;
    let why = format!("may have run out of disk (exit 7; {FIGURES}): cp: No space left on device");
    assert_eq!(r.steps[0].not_run_reason(), Some(why.as_str()), "{r:?}");
    let line = r.summary().sentence();
    assert!(
        line.contains("may have run out of disk (exit 7; 5000 of 8000 MiB"),
        "{line}"
    );
}

/// The lines about the container runtime are kept to their first 300 bytes.
#[test]
fn i1346h_no_part_of_a_value_stays_in_the_runtime_lines() {
    let (value, server) = (opaque(), named_value(45));
    for (hidden, secrets) in [(&value, vec![]), (&server, vec![server.clone()])] {
        for pad in [240, 250, 260, 270] {
            let mut scan = OutputScan::new(4096);
            let line = format!("docker daemon {} {hidden} said no\n", "-".repeat(pad));
            scan.feed(line.as_bytes());
            let scanned = scan.finish_hiding("make test", &secrets);
            assert_eq!(scanned.runtime_lines.len(), 1);
            assert!(scanned.runtime_lines[0].len() <= 300);
            // As `add_runtime_block` writes it.
            holds_no_part(&redact(&scanned.runtime_lines[0]), hidden);
        }
    }
}

/// The line about the runtime's socket is kept to its first 240 bytes.
#[tokio::test]
async fn i1346h_no_part_of_a_value_stays_in_the_line_of_the_socket() {
    let value = opaque();
    for pad in [190, 200, 210] {
        let host = format!("unix:///{}/{value}/docker.sock", "x".repeat(pad));
        let env = BTreeMap::from([("DOCKER_HOST".to_string(), host)]);
        let line = runtime_socket_state(&env).await.unwrap();
        holds_no_part(&redact(&line), &value);
    }
}

/// What git says of a checkout that failed is kept to 200 characters.
#[tokio::test]
async fn i1346h_no_part_of_a_value_stays_in_the_words_of_git() {
    let (base, value) = (common::scratch("i1346h-git"), opaque());
    for pad in (1..200).step_by(12) {
        let bundle = base.join("p".repeat(pad)).join(&value);
        let dest = base.join(format!("dest-{pad}"));
        let why = checkout(&bundle, &"a".repeat(40), &dest).await.unwrap_err();
        holds_no_part(&redact(&why), &value);
    }
}

/// What the shell says of a command it cannot read is kept to 200 characters. A shell that does not quote the word says nothing of it.
#[tokio::test]
async fn i1346h_no_part_of_a_value_stays_in_the_words_of_the_shell() {
    let (base, value) = (common::scratch("i1346h-shell"), opaque());
    let mut env = env(base.join("work"), &[]);
    // A shell that quotes the word it stopped at, as bash does: the shell of the host may be one that does not, and then no cut meets the value.
    let sh = base.join("bin/sh");
    std::fs::create_dir_all(sh.parent().unwrap()).unwrap();
    let quotes = "#!/bin/sh\necho \"sh: -c: line 1: syntax error near unexpected token '${3##* }'\" >&2\nexit 2\n";
    std::fs::write(&sh, quotes).unwrap();
    std::fs::set_permissions(&sh, std::fs::Permissions::from_mode(0o755)).unwrap();
    env.path.insert(0, base.join("bin"));
    let (mut whole, mut cut) = (0, 0);
    for pad in (90..180).step_by(10) {
        let command = format!("if true; then :; fi {}/{value}", "p".repeat(pad));
        let limit = Duration::from_secs(60);
        let why = shell_check(&env, &command, &base, limit).await.unwrap_err();
        assert!(why.contains("unexpected token 'ppp"), "{why}");
        whole += usize::from(why.contains("<redacted>'"));
        cut += usize::from(!why.contains("<redacted>'"));
        holds_no_part(&redact(&why), &value);
    }
    assert!(
        whole > 0 && cut > 0,
        "the words are cut on both sides of the value: {whole} {cut}"
    );
}

/// The file pytest did not find is named with 60 characters.
#[tokio::test(flavor = "multi_thread")]
async fn i1346h_no_part_of_a_value_stays_in_the_file_pytest_did_not_find() {
    let (base, value) = (common::scratch("i1346h-pytest"), opaque());
    let (bin, work) = (base.join("bin"), base.join("work"));
    std::fs::create_dir_all(&bin).unwrap();
    std::fs::create_dir_all(&work).unwrap();
    let program = bin.join("pytest");
    let says = "#!/bin/sh\necho \"ERROR: file or directory not found: $1\"\nexit 4\n";
    std::fs::write(&program, says).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    let mut env = env(work, &[]);
    env.path.insert(0, bin);
    let word = format!("tests/{}/{value}", "p".repeat(20));
    let steps = [step(TestStepRole::Test, &format!("pytest {word}"))];
    let settings = Settings::from_vars(&|_: &str| None);
    let progress = Progress::new(EventRecorder::new("R1", "direct"));
    let now = Instant::now();
    let (done, ..) = run_steps(&env, &steps, &base, &settings, now, &progress, &[], &[]).await;
    let why = done[0].not_run_reason().unwrap_or_default();
    assert!(why.starts_with("could not run as written"), "{done:?}");
    holds_no_part(why, &value);
}

/// A command of the log that the plan left out is named with 80 characters.
#[test]
fn i1346h_no_part_of_a_value_stays_in_the_command_the_plan_left_out() {
    let (root, value) = (common::scratch("i1346h-plan"), opaque());
    let file = format!("checks/{}/{value}.py", "p".repeat(20));
    for (rel, text) in [
        (file.clone(), "def test_a():\n    pass\n".to_string()),
        (
            ".ham/lifecycle/LOG.md".to_string(),
            format!("RUN | python3 -m pytest {file} -q | exit 0 | pass 3 fail 0 | ok\n"),
        ),
    ] {
        let path = root.join(rel);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }
    let Plan::NoCommand(why) = plan_with_notes(&root).0 else {
        panic!("the tree has a command");
    };
    assert!(why.contains("was left out"), "{why}");
    // As the store hides the reason of a report.
    holds_no_part(&redact(&why), &value);
}

/// Issue 1514: the `Tests` line shows that reason, so a command that is cut there ends with the mark of a cut.
#[test]
fn i1514_the_command_the_plan_left_out_is_marked_where_it_is_cut() {
    for (folder, shown) in [
        ("p".repeat(90), "p...` of the lifecycle log"),
        ("p".into(), "a.py -q` of the lifecycle log"),
    ] {
        let root = common::scratch("i1514-plan");
        let file = format!("checks/{folder}/a.py");
        for (rel, text) in [
            (file.clone(), "def test_a():\n    pass\n".to_string()),
            (
                ".ham/lifecycle/LOG.md".to_string(),
                format!("RUN | python3 -m pytest {file} -q | exit 0 | pass 3 fail 0 | ok\n"),
            ),
        ] {
            let path = root.join(rel);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, text).unwrap();
        }
        let Plan::NoCommand(why) = plan_with_notes(&root).0 else {
            panic!("the tree has a command");
        };
        assert!(why.contains(shown), "{why}");
    }
}

/// The services of the Compose file without a server are named with 80 characters each: the service, the image and the image's own name.
#[test]
fn i1346h_no_part_of_a_value_stays_in_the_services_without_a_server() {
    let (root, value) = (common::scratch("i1346h-compose"), opaque());
    for (service, image) in [
        (format!("{}/{value}", "s".repeat(50)), "redis:7".to_string()),
        (
            "cache".to_string(),
            format!("{}/{value}/redis:7", "r".repeat(50)),
        ),
        ("cache".to_string(), format!("{}.{value}:7", "r".repeat(50))),
    ] {
        let compose = format!("services:\n  {service}:\n    image: {image}\n");
        std::fs::write(root.join("compose.yaml"), compose).unwrap();
        let lines = no_stand_in_lines(&without_stand_in(&root));
        assert_eq!(lines.len(), 1, "{lines:?}");
        holds_no_part(&lines[0], &value);
    }
}

/// The base leg keeps the first and the last bytes of a long output: a value across either place leaves no part.
#[test]
fn i1346h_no_part_of_a_value_stays_in_the_log_of_the_base_leg() {
    let value = opaque();
    let shown = |text: &str| {
        let mut log = StepLog::default();
        for piece in text.as_bytes().chunks(70_001) {
            log.feed(piece);
        }
        // As the leg writes it.
        redact(&String::from_utf8_lossy(&log.copied()))
    };
    let fill = |n: usize| "####\n".repeat(n / 5 + 1)[..n].to_string();
    for at in [1, 10, 22, 38, 44] {
        let text = format!("{}{value}{}", fill(LOG_KEEP - at), fill(3 * LOG_KEEP));
        holds_no_part(&shown(&text), &value);
        let text = format!("{}{value}{}", fill(3 * LOG_KEEP), fill(LOG_KEEP - at));
        holds_no_part(&shown(&text), &value);
    }
    // A log that fits is whole, and one that does not keeps its first and last bytes.
    assert_eq!(shown(&fill(2 * LOG_KEEP)), fill(2 * LOG_KEEP));
    let long = shown(&format!("first\n{}last\n", fill(3 * LOG_KEEP)));
    assert!(long.starts_with("first\n") && long.ends_with("last\n"));
    assert!(long.contains(&format!("[the harness cut {} bytes here]", LOG_KEEP + 11)));
}

/// The failing names of the base leg are kept to the length of a path; no part of a value stays in them, nor a whole one.
#[test]
fn i1346h_no_part_of_a_value_stays_in_the_failing_names_of_the_base_leg() {
    let value = opaque();
    for pad in (0..200).step_by(9) {
        let name = format!("tests/test_a.py::test_{}[{value}]", "x".repeat(pad));
        let command = CommandLines {
            command: "make test".into(),
            exit: Some(1),
            limit_s: None,
            counts: None,
            names: Ok(vec![name]),
            log: None,
        };
        let text = report_md("done", &"a".repeat(40), "G1", &[command]);
        assert!(text.contains("make test :: tests/test_a.py"), "{text}");
        holds_no_part(&text, &value);
    }
}

/// Issue 1514: the other known forms, each shorter than any long run: the id of a role or of a user, a web token of two parts, a password that
/// looks like a word and the credentials of the basic scheme. A name with one of those words in it stays.
#[test]
fn i1514_p7_a_short_value_of_a_known_form_in_a_test_name_stays_hidden() {
    let id: String = ('A'..='Z').take(16).collect();
    let word = format!("S{}", named_value(11));
    let web = format!("{}{}", "eyJ", named_value(12));
    for (name, value) in [
        (format!("TestRole/{}{id}", "AROA"), &id),
        (format!("test_a.py::test_x[{}{id}]", "AIDA"), &id),
        (format!("TestWeb/{web}.{}", named_value(10)), &web),
        (format!("test_a.py::test_x[password={word}]"), &word),
        (format!("test_a.py::test_x[basic {web}==]"), &web),
    ] {
        for line in failing_lines(&[&name]) {
            assert!(line.starts_with(&name[..8]), "{line}");
            holds_no_part(&line, value);
        }
    }
    let names = [
        "test_a.py::test_x[basic functionality of the token refreshing]",
        "test_a.py::test_x[basic Authentication and bearer non-expiring]",
        "auth::token::refresh",
    ];
    assert_eq!(failing_lines(&names), names);
}

/// Issue 1516: more than 20 letters in a row behind the word of an authorization scheme are no word: they are hidden, small letters alone too.
#[test]
fn i1516_a_long_run_of_letters_behind_a_scheme_stays_hidden() {
    let values = [
        named_value(21),
        named_value(40),
        ["correct", "horse", "battery", "staple"].concat(),
        format!("K{}", named_value(20)),
        format!("a-{}", named_value(21)),
        "cafebead".repeat(3),
    ];
    for scheme in ["bearer", "basic", "token", "Bearer", "BASIC"] {
        for value in &values {
            for name in [
                format!("test_a.py::test_x[{scheme} {value}]"),
                format!("TestAuth/{scheme} {value}"),
            ] {
                let line = &failing_lines(&[&name])[0];
                assert!(line.contains(&format!("{scheme} <redacted>")), "{line}");
                holds_no_part(line, value);
            }
        }
    }
}

/// Issue 1516: up to 20 letters in a row stay, whatever word they make: the engine knows the test by its name, and the file is read on its own
/// machine alone. A capital, a digit or `=` behind the first character still hides the value, and behind `bearer` 16 characters do, as before.
#[test]
fn i1516_up_to_twenty_letters_behind_a_scheme_stay_readable() {
    let twenty = format!("test_a.py::test_x[token {}]", named_value(20));
    let names = [
        "test_a.py::test_x[basic nginx-vhost]",
        "test_a.py::test_x[token hwclock-rtc]",
        "test_a.py::test_x[basic qwertyuiop]",
        "basic kubectl-rbac",
        "basic sbt-jvm-ffmpeg",
        "Bearer mxgraph-dtd",
        &twenty,
    ];
    assert_eq!(failing_lines(&names), names);
    for value in ["kxqzv7wpmt", "kxqzvJwpmt", "kxqzvjwpmt="] {
        let line = &failing_lines(&[&format!("test_a.py::test_x[bearer {value}]")])[0];
        assert_eq!(line, "test_a.py::test_x[bearer <redacted>]");
    }
    let line = &failing_lines(&[&format!("test_a.py::test_x[bearer {}]", named_value(16))])[0];
    assert_eq!(line, "test_a.py::test_x[bearer <redacted>]");
}

/// Issue 1516: the same behind the name of a token: the scheme alone was hidden there.
#[test]
fn i1516_p4_credentials_behind_a_scheme_and_the_name_of_a_token_stay_hidden() {
    let value = named_value(21);
    let random = ["kxqzv", "7wpmt", "rbhfy"].concat();
    for (name, value) in [
        (format!("test_a.py::test_x[token=bearer {value}]"), &value),
        (format!("test_a.py::test_x[token: basic {random}]"), &random),
        (
            format!("test_a.py::test_x[authorization=bearer {random}]"),
            &random,
        ),
    ] {
        holds_no_part(&failing_lines(&[&name])[0], value);
    }
}

/// Issue 1516: a scheme or the state of a token in a name uncovers nothing that stands beside it: the name of a secret behind the scheme still names
/// its value, a cookie is hidden to its end, and a state that goes on is a value.
#[test]
fn i1516_p4_nothing_beside_a_scheme_or_a_state_is_uncovered() {
    let word = ["sun", "shine"].concat();
    let id: String = "k3jd9s8f7a6s5d4f".chars().rev().collect();
    for (name, value) in [
        (format!("t.py::test_x[basic password='{word}']"), &word),
        (format!("TestLogin/basic password=\"{word}\""), &word),
        (
            format!("t.py::test_x[token CLIENT_SECRET=\"{word}\"]"),
            &word,
        ),
        (format!("t.py::test_x[basic API_PASSWORD: {word}]"), &word),
        (
            format!("t.py::test_x[token=basic password='{word}']"),
            &word,
        ),
        (format!("TestJar/Cookie: token=expired; sid={id}"), &id),
        (format!("t.py::test_x[token=session|{id}]"), &id),
        (format!("t.py::test_x[token=user){id}]"), &id),
        (format!("t.py::test_x[token=expired]{id}"), &id),
        (format!("t.py::test_x[token=expired][{id}]"), &id),
        (
            format!("t.py::test_x[pass=ab:token=expired;{word}]"),
            &"ab:token".to_string(),
        ),
        (
            "t.py::test_x[bearer kxqzvjwpmt-token=expired]".to_string(),
            &"kxqzvjwpmt".to_string(),
        ),
    ] {
        let line = &failing_lines(&[&name])[0];
        assert!(line.contains("<redacted>"), "{line}");
        holds_no_part(line, value);
    }
}

/// Issue 1516: ordinary words behind those words of a scheme stay readable.
#[test]
fn i1516_guard_ordinary_words_behind_a_scheme_stay_readable() {
    let names = [
        "test_a.py::test_x[basic authentication]",
        "test_a.py::test_x[bearer missing-scope]",
        "test_a.py::test_x[token rotation when the refresh fails]",
        "TestToken/token validation/basic arithmetic",
        "basic workflow with a token expiring in between",
        "basic keyboard shortcuts",
        "token deserialization",
        "basic internationalization",
        "basic webhooks and RabbitMQ",
        "basic misconfiguration",
    ];
    assert_eq!(failing_lines(&names), names);
}

/// Issue 1516: the short names of protocols, languages and tools stay readable too, alone and beside a word.
#[test]
fn i1516_p4_the_names_of_protocols_and_tools_behind_a_scheme_stay_readable() {
    let names = [
        "test_a.py::test_x[basic sql-query]",
        "test_a.py::test_x[token jwt-claims]",
        "test_a.py::test_x[basic graphql-query]",
        "test_a.py::test_x[basic kafka-topic]",
        "test_a.py::test_x[basic aws-sdk-dynamodb]",
        "test_a.py::test_x[basic http-body]",
        "basic mysqldump",
        "basic sqlalchemy session",
        "basic mvn-verify",
        "basic ajax-html-pdf",
        "basic csrf-https-sdk",
        "basic npm-rpc-yaml",
        "basic xml-kms-tcp",
    ];
    assert_eq!(failing_lines(&names), names);
}

/// Issue 1516: two tests that differ in the state of a token are two lines, each with the state the runner printed.
#[test]
fn i1516_p4_the_states_of_a_token_stay_apart() {
    let names = [
        "test_a.py::test_x[token=expired]",
        "test_a.py::test_x[token=missing-scope]",
        "test_a.py::test_x[token=wrong_audience]",
        "test_a.py::test_x[token=Revoked]",
        "test_a.py::test_x[access_token=expired]",
        "test_a.py::test_x (token='expired')",
        "test_a.py::test_x (token=malformed)",
        "TestAuth/token=expired",
        "test_a.py::test_x[bearer token=expired]",
        "test_a.py::test_x[GET-token=expired]",
        "test_a.py::test_x[token=expired] (attempt 2)",
        "test_a.py::test_x[credentials=missing]",
    ];
    assert_eq!(failing_lines(&names), names);
}

/// A guard, green before the change too: a value that is no word, a password and a credential behind such a word stay hidden.
#[test]
fn i1516_guard_a_value_behind_the_name_of_a_token_stays_hidden() {
    let value = named_value(12);
    let random = ["kxqzv", "jwpmt", "rbhfy"].concat();
    let long = ["correct", "horse", "battery"].concat();
    let word = "sunshine".to_string();
    for (name, value) in [
        (format!("test_a.py::test_x[token={value}]"), &value),
        (format!("test_a.py::test_x[token={random}]"), &random),
        (format!("test_a.py::test_x[token={long}]"), &long),
        (format!("test_a.py::test_x[api_key={value}]"), &value),
        (format!("test_a.py::test_x[password={word}]"), &word),
        (format!("test_a.py::test_x[client_secret={word}]"), &word),
        (
            format!("test_a.py::test_x[token=expired&password={word}]"),
            &word,
        ),
        (format!("test_a.py::test_x[token=expired7{value}]"), &value),
    ] {
        let line = &failing_lines(&[&name])[0];
        assert!(line.starts_with("test_a.py::test_x["), "{line}");
        holds_no_part(line, value);
    }
}

/// Issue 1514: a random value of no known form is not taken for a name because a few of its letters happen to stand in a row.
#[test]
fn i1514_p7_a_random_value_is_seldom_taken_for_the_name_of_a_test() {
    let abc: Vec<char> = ('A'..='Z').chain('a'..='z').chain('0'..='9').collect();
    let mut seed = 987_654_321_u64;
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        abc[(seed % abc.len() as u64) as usize]
    };
    let shown = (0..2_000)
        .map(|_| (0..45).map(|_| next()).collect::<String>())
        .filter(|value| failing_lines(&[&format!("a.py::test_x[{value}]")])[0].contains(value))
        .count();
    assert!(shown <= 20, "{shown} of 2000 values stay");
}

/// The lines of `report.md` that name `names` as failing at the base.
fn failing_lines(names: &[&str]) -> Vec<String> {
    let command = CommandLines {
        command: "make test".into(),
        exit: Some(1),
        limit_s: None,
        counts: None,
        names: Ok(names.iter().map(|n| n.to_string()).collect()),
        log: None,
    };
    let text = report_md("done", &"a".repeat(40), "G1", &[command]);
    let lines = text
        .lines()
        .filter_map(|l| l.strip_prefix("  - make test :: "));
    lines.map(str::to_string).collect()
}

/// Issue 1514: the engine reads there which test fails already, so an ordinary long name, one with a word such as `token` in its path and the name
/// of a subtest stand as the runner printed them.
#[test]
fn i1514_p7_a_long_test_name_stays_readable_in_the_report_of_the_base() {
    let names = [
        "TestCreateUserWithInvalidEmailAddressReturns400BadRequest",
        "TestServer/returns_404_when_the_User_is_missing_from_the_table",
        "auth::token::refresh_keeps_the_Session_for_3600_seconds_and_no_longer",
        "tests/test_api.py::TestUploads::test_Retry_after_503_keeps_the_same_multipart_upload",
        "tests/test_api.py::test_status[404]",
        "test_a.py::test_if_a_is_in_b_or_in_c_it_is_ok_to_do_A_or_B_2_of_10",
    ];
    assert_eq!(failing_lines(&names), names);
}

/// A guard, green before the change too: a value of a known form in a name stays hidden, and so does a long run of three kinds in the brackets of a
/// parameter, which hold data and no name.
#[test]
fn i1514_p7_a_value_of_a_known_form_in_a_test_name_stays_hidden() {
    let (named, key) = (named_value(60), format!("{}{}", "AKIA", "Q7".repeat(8)));
    let hub = format!("{}_{}", "ghp", opaque());
    for (name, value) in [
        (format!("TestLogin/password={named}"), &named),
        (format!("TestClone/{key}"), &key),
        (format!("TestClone/{hub}"), &hub),
        (format!("test_a.py::test_x[{}]", opaque()), &opaque()),
    ] {
        for line in failing_lines(&[&name]) {
            holds_no_part(&line, value);
        }
    }
}

/// What was hidden near the cut of a log is not shown, so the line of the cut counts it.
#[test]
fn i1346h_the_line_of_the_cut_counts_what_was_hidden_too() {
    let mut log = StepLog::default();
    let line = format!("{} {}\n", "#".repeat(174), opaque());
    let text = line.repeat(2_000);
    log.feed(text.as_bytes());
    let copied = String::from_utf8(log.copied()).unwrap();
    let shown = copied.len()
        - copied
            .lines()
            .find(|l| l.starts_with("[the"))
            .unwrap()
            .len()
        - 2;
    let words = format!("[the harness cut or hid {} bytes here]", text.len() - shown);
    assert!(copied.contains(&words), "{words}: {}", copied.len());
}

/// The sentence of another command that names this one keeps its figures alone: the exit code is no figure of the volume.
#[test]
fn i1346h_the_words_for_another_command_hold_the_figures_alone() {
    let why = format!("may have run out of disk (exit 7; {FIGURES}): cp: No space left on device");
    let from = TestCommandSource::TestCommandFile;
    let step = TestStep::not_run(TestStepRole::Test, from, "make c", &why, None);
    let words = format!("it may have run out, with {FIGURES}");
    assert_eq!(disk_words(&step), Some(words));
}

/// The service and the image of a server the report started or could not start hide their values.
#[test]
fn i1346h_a_value_in_the_name_of_an_image_is_hidden_in_the_sentence_of_its_server() {
    let value = opaque();
    let declared = Declared {
        service: "db".into(),
        image: format!("registry/{value}/postgres:16"),
        file: "compose.yaml".into(),
        kind: Kind::Postgres,
    };
    for started in [true, false] {
        let line = stand_in_sentence(&declared, started, None);
        holds_no_part(&line, &value);
        assert!(line.contains("/postgres:16 in compose.yaml"), "{line}");
    }
}

/// Much was hidden in an output a little over the bound: the two ends that are kept do not reach into each other.
#[test]
fn i1346h_no_line_of_a_log_is_shown_twice() {
    let mut log = StepLog::default();
    let mut text = String::new();
    while text.len() < 2 * LOG_KEEP + 3_000 {
        text.push_str(&format!("line {} {}\n", text.len(), opaque()));
    }
    log.feed(text.as_bytes());
    let copied = redact(&String::from_utf8(log.copied()).unwrap());
    holds_no_part(&copied, &opaque());
    let mut lines: Vec<&str> = copied.lines().filter(|l| l.starts_with("line ")).collect();
    let shown = lines.len();
    lines.sort_unstable();
    lines.dedup();
    assert_eq!(lines.len(), shown, "lines are shown twice");
    // With the values hidden the whole output fits, so no line is missing either.
    assert_eq!(shown, text.lines().count());
    assert!(!copied.contains("[the harness"), "{}", copied.len());
}

/// Little was hidden in such an output, so it does not fit whole: no line stands in both ends, and the line of the cut counts what is gone.
#[test]
fn i1346h_the_two_ends_of_a_log_share_no_line() {
    let mut log = StepLog::default();
    let mut text = String::new();
    while text.len() < 2 * LOG_KEEP + 9_000 {
        let value = if text.len().is_multiple_of(40) {
            opaque()
        } else {
            "-".repeat(45)
        };
        text.push_str(&format!("line {} {value}\n", text.len()));
    }
    log.feed(text.as_bytes());
    let copied = String::from_utf8(log.copied()).unwrap();
    let cut = copied.lines().find(|l| l.starts_with("[the harness"));
    let cut = cut.expect("the output does not fit");
    let shown = copied.len() - cut.len() - 2;
    let words = format!("[the harness cut or hid {} bytes here]", text.len() - shown);
    assert_eq!(cut, words);
    let mut lines: Vec<&str> = copied.lines().filter(|l| l.starts_with("line ")).collect();
    let all = lines.len();
    lines.sort_unstable();
    lines.dedup();
    assert_eq!(lines.len(), all, "a line is shown twice");
}
