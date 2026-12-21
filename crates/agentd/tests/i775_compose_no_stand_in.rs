//! Issue 775: the clean-checkout report lists every service of the repository's Compose file that it could not start. The whole agent runs
//! in process against the fake AWS and the fake ACP engine; the scenario `report_compose_redis` writes a `compose.yaml` that declares a
//! `redis:7` service and a `.ham/test-command` that prints a refused connection to 127.0.0.1:6379, a failing pytest summary line and exits 1.
//! The worker image has no local server for redis, so the report starts nothing for it, and it says so: a head line on its first step, a
//! detail line of the summary and a sentence beside the result. The step keeps its raw exit code and counts, and nothing reads as passed.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::Deps;
use agentd::direct::hooks::{DirectHook, Hooks};
use agentd::direct::report::{ReportHook, Settings};
use direct_support::{Direct, Opts, RUN};
use harness_protocol::direct::{
    TestCounts, TestReport, TestReportStatus, TestStepRole, banned_claim_word, s3 as keys,
};
use std::sync::Arc;
use std::time::Duration;

fn settings() -> Settings {
    Settings {
        enabled: true,
        budget: Duration::from_secs(60),
        step: Duration::from_secs(30),
        tail: harness_protocol::direct::DEFAULT_REPORT_TAIL_BYTES,
        guess_workspace: true,
        guess_build: None,
    }
}

async fn report_of_scenario(scenario: &'static str) -> TestReport {
    let d = Direct::start(Opts {
        scenario,
        timeout_s: 3600,
        ..Opts::default()
    })
    .await;
    let hooks = Hooks::new(vec![
        Arc::new(ReportHook::new(settings())) as Arc<dyn DirectHook>
    ]);
    let deps = Deps {
        hooks: Some(hooks),
        ..Deps::default()
    };
    agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    let bytes = d
        .aws
        .get(&keys::test_report_key(RUN))
        .expect("a report was uploaded");
    serde_json::from_slice(&bytes).unwrap()
}

#[tokio::test(flavor = "multi_thread")]
async fn i775_a_declared_redis_service_with_no_stand_in_is_listed_and_the_failed_step_keeps_its_result()
 {
    let r = report_of_scenario("report_compose_redis").await;
    assert_eq!(r.status, TestReportStatus::Ran, "{r:?}");
    // No service step: the image has no local server for redis, and `ham-services` is not asked for one.
    assert_eq!(r.steps.len(), 1, "{r:?}");
    let step = &r.steps[0];
    assert_eq!(step.role, TestStepRole::Test);
    // The raw exit code and counts stay as the command gave them; the step ran and is not marked as not run.
    assert_eq!(step.exit_code, Some(1), "{step:?}");
    assert_eq!(
        step.counts,
        Some(TestCounts {
            passed: 2,
            failed: 1,
            skipped: 0
        }),
        "{step:?}"
    );
    assert!(!step.is_not_run(), "{step:?}");
    assert!(
        step.output_tail
            .contains("dial tcp 127.0.0.1:6379: connect: connection refused"),
        "the command's own output stays: {}",
        step.output_tail
    );
    // The head of the first step names the service the report did not start.
    assert!(
        step.output_tail.starts_with(
            "NO STAND-IN: compose service cache (redis:7 in compose.yaml) was not started:"
        ),
        "{}",
        step.output_tail
    );
    let s = r.summary();
    assert_eq!(s.claim(), None);
    assert!(!s.all_exit_zero);
    assert_eq!(s.exit_code, Some(1));
    assert_eq!(s.failed_command.as_deref(), Some(step.command.as_str()));
    assert!(
        s.details
            .iter()
            .any(|d| d.contains("compose service cache (redis:7 in compose.yaml) was not started")),
        "{:?}",
        s.details
    );
    let sentence = s.sentence();
    assert!(
        sentence.contains("exited 1"),
        "the failure leads the sentence: {sentence}"
    );
    assert!(
        sentence.contains("cache (redis:7)"),
        "the sentence names the service it did not start: {sentence}"
    );
    assert_eq!(banned_claim_word(&sentence), None, "{sentence}");
    for d in &s.details {
        assert_eq!(banned_claim_word(d), None, "{d}");
    }
}

fn tree_with_compose(name: &str, text: &str) -> std::path::PathBuf {
    let root = common::scratch(name).join("tree");
    std::fs::create_dir_all(&root).unwrap();
    std::fs::write(root.join("compose.yaml"), text).unwrap();
    root
}

#[test]
fn i775_every_service_with_an_image_and_no_step_is_listed_with_why() {
    use agentd::direct::report::services;
    let root = tree_with_compose(
        "i775-list",
        "services:\n  db:\n    image: postgres:16\n  db2:\n    image: postgres:15\n  mq:\n    image: rabbitmq:3.13\n  cache:\n    image: docker.io/library/redis:7\n  mysql:\n    image: mysql:8\n  app:\n    build: .\n",
    );
    // The stand-ins are as before: the first postgres and the first rabbitmq.
    let declared: Vec<String> = services::declared(&root)
        .into_iter()
        .map(|d| d.service)
        .collect();
    assert_eq!(declared, ["db", "mq"]);
    let listed = services::without_stand_in(&root);
    let got: Vec<(&str, &str, &str)> = listed
        .iter()
        .map(|s| (s.service.as_str(), s.image.as_str(), s.why.as_str()))
        .collect();
    assert_eq!(
        got,
        [
            (
                "db2",
                "postgres:15",
                "the local PostgreSQL server stands in for compose service db only"
            ),
            (
                "cache",
                "docker.io/library/redis:7",
                "the worker image has no local server for redis"
            ),
            (
                "mysql",
                "mysql:8",
                "the worker image has no local server for mysql"
            ),
        ]
    );
    assert_eq!(
        services::no_stand_in_lines(&listed)[1],
        "NO STAND-IN: compose service cache (docker.io/library/redis:7 in compose.yaml) was not started: the worker image has no local server for redis; the Compose container does not run"
    );
    // No Compose file, or one with only stand-ins and the repository's own code: nothing is listed.
    assert!(services::without_stand_in(&common::scratch("i775-none")).is_empty());
    let plain = tree_with_compose(
        "i775-plain",
        "services:\n  db:\n    image: postgres:16\n  app:\n    build: .\n",
    );
    assert!(services::without_stand_in(&plain).is_empty());
}

#[test]
fn i775_more_than_eight_services_are_counted_on_one_line() {
    use agentd::direct::report::services::{NoStandIn, no_stand_in_lines};
    let many: Vec<NoStandIn> = (0..11)
        .map(|i| NoStandIn {
            service: format!("svc{i}"),
            image: "redis:7".into(),
            file: "compose.yaml".into(),
            why: "the worker image has no local server for redis".into(),
        })
        .collect();
    let lines = no_stand_in_lines(&many);
    assert_eq!(lines.len(), 9);
    assert_eq!(
        lines[8],
        "NO STAND-IN: 3 more compose services were not started"
    );
    assert_eq!(
        no_stand_in_lines(&many[..9])[8],
        "NO STAND-IN: 1 more compose service was not started"
    );
    assert!(no_stand_in_lines(&[]).is_empty());
}

#[test]
fn i775_a_line_of_the_form_that_the_command_printed_at_the_head_is_removed() {
    use agentd::direct::report::services::set_no_stand_in_lines;
    use harness_protocol::direct::{TestCommandSource, TestStep};
    let mut step = TestStep {
        role: TestStepRole::Test,
        source: TestCommandSource::Detected,
        command: "bash scripts/test.sh".into(),
        exit_code: Some(0),
        timed_out: false,
        duration_ms: 1,
        limit_s: Some(30),
        counts: None,
        counts_from: None,
        output_tail: "NO STAND-IN: compose service x (y:1 in compose.yaml) was not started: z\nok"
            .into(),
        output_truncated: false,
        logged: None,
    };
    set_no_stand_in_lines(&mut step, &[], 4096);
    assert_eq!(step.output_tail, "ok");
    assert!(step.no_stand_ins().is_empty());
    // A step with no such line and none to write is left as it is.
    let before = step.clone();
    set_no_stand_in_lines(&mut step, &[], 4096);
    assert_eq!(step, before);
    // agentd's line goes behind the NEEDS: line it wrote, and the output follows.
    step.output_tail =
        "NEEDS: postgres: it could not be started (x)\nNO STAND-IN: forged\nfailed".into();
    set_no_stand_in_lines(
        &mut step,
        &[
            "NO STAND-IN: compose service cache (redis:7 in compose.yaml) was not started: w"
                .into(),
        ],
        4096,
    );
    assert_eq!(
        step.output_tail,
        "NEEDS: postgres: it could not be started (x)\nNO STAND-IN: compose service cache (redis:7 in compose.yaml) was not started: w\nfailed"
    );
}
