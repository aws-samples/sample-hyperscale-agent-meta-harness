//! Issue 1399 in the terminal app: the follow-up box of a finished run keeps the run's inputs as `ham continue` does. The app already read
//! the run's summary; its `startInputs` go into the follow-up's job, the confirmation panel says what the new run keeps and names the files
//! it does not send again (with `ham continue <runId>` for another choice, because the box takes text only), and the start's one request
//! holds the source's `readRepos` and `compute`. A summary without `startInputs` (a run stored before 1.90.0) says that ham cannot read them.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chatfx;

use chatfx::*;
use ham::api::Api;
use ham::http::{ControlPlane, Response, TransportError};
use ham::tui::ext::{Done, Job, perform_with_env};
use ham::tui::{App, Effect, Msg};
use harness_protocol::api::v1::RunDetail;
use harness_protocol::envelope::Payload;
use harness_protocol::start_inputs::StartInputs;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

const NEW: &str = "01M9ZA0000000000000000Q403";

fn inputs() -> Value {
    json!({
        "readRepos": [{"repo": "cc:hamh-e2e-harness", "ref": "eval"}],
        "attachments": ["notes.md"],
        "compute": {"mode": "instances"}
    })
}

fn flat(s: &str) -> String {
    s.chars()
        .map(|c| {
            if ('\u{2500}'..='\u{257f}').contains(&c) {
                ' '
            } else {
                c
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

/// A finished `s3-only` run on screen whose summary holds `start_inputs` (none when `None`).
fn finished_with(start_inputs: Option<Value>) -> App {
    let mut app = ready(finished_events());
    let mut summary = json!({"runId": RUN, "status": "complete", "phase": "green", "target": {"mode": "s3-only"},
                             "createdAt": "2026-10-16T08:00:00Z", "ownerPrincipalArn": "arn:aws:sts::1:assumed-role/A/b"});
    if let Some(v) = start_inputs {
        summary["startInputs"] = v;
    }
    let detail: RunDetail = serde_json::from_value(json!({
        "summary": summary, "objective": "add percent_change", "tokensUsed": 0, "costUsd": 0.0
    }))
    .unwrap();
    app.update(Msg::Detail(Ok(Box::new(detail))));
    app
}

fn found_none() -> Msg {
    Msg::Ext(Done::FollowUpFound {
        run_id: RUN.into(),
        result: Ok(None),
    })
}

fn carried_of(effects: &[Effect]) -> Vec<Option<StartInputs>> {
    jobs(effects)
        .into_iter()
        .filter_map(|j| match j {
            Job::StartFollowUp { start_inputs, .. }
            | Job::StartRepoFollowUp { start_inputs, .. } => Some(start_inputs.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn d1399fix_the_follow_up_panel_says_what_the_new_run_keeps_and_the_job_carries_it() {
    let mut app = finished_with(Some(inputs()));
    let mut clock = Clock::new();
    send(&mut app, &mut clock, "now add the docs");
    let text = flat(&screen(&app, 220, 60));
    for want in [
        &format!(
            "the new run keeps what run {RUN} was started with: --read cc:hamh-e2e-harness@eval --compute instances"
        ),
        &format!("ham continue {RUN} --no-carry keeps none of it"),
        &format!(
            "run {RUN} was started with the file notes.md; ham continue does not send a file again"
        ),
        &format!("the same --attach to ham continue {RUN} sends it"),
    ] {
        assert!(text.contains(want.as_str()), "{want}\n{text}");
    }
    enter(&mut app, &mut clock, 400);
    let start = app.update(found_none());
    let want: StartInputs = serde_json::from_value(inputs()).unwrap();
    assert_eq!(carried_of(&start), vec![Some(want)], "{start:?}");
}

#[test]
fn d1399fix_a_summary_without_start_inputs_is_named_in_the_panel() {
    let mut app = finished_with(None);
    let mut clock = Clock::new();
    send(&mut app, &mut clock, "now add the docs");
    let text = flat(&screen(&app, 220, 60));
    let want = format!("ham cannot read the --read, --attach and --compute of run {RUN}");
    assert!(text.contains(&want), "{want}\n{text}");
    assert!(
        text.contains(&format!("give them to ham continue {RUN} if it needs them")),
        "{text}"
    );
}

// ---- the start itself --------------------------------------------------------------------------------------------------------

type Call = (String, String, Value);

#[derive(Default)]
struct Scripted {
    calls: Mutex<Vec<Call>>,
}

impl ControlPlane for Scripted {
    async fn call(
        &self,
        method: &str,
        path: &str,
        _headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        self.calls.lock().unwrap().push((
            method.to_string(),
            path.to_string(),
            serde_json::from_slice(&body).unwrap_or(Value::Null),
        ));
        Ok(Response {
            status: 202,
            headers: BTreeMap::new(),
            body: serde_json::to_vec(&json!({"runId": NEW, "status": "active"})).unwrap(),
        })
    }
    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        Err(TransportError::Refused("not used".into()))
    }
}

fn env_with_rules() -> impl Fn(&str) -> Option<String> {
    // A folder of its own under the temporary folder: the clock and a counter name it, `create_dir` refuses a name that is there and
    // the loop passes over it.
    static NEXT: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let root = loop {
        let candidate = std::env::temp_dir().join(format!(
            "ham-d1399fix-tui-{}-{}",
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos()),
            NEXT.fetch_add(1, std::sync::atomic::Ordering::SeqCst)
        ));
        match std::fs::create_dir(&candidate) {
            Ok(()) => break candidate,
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(e) => panic!("{}: {e}", candidate.display()),
        }
    };
    let rules = root.join("config/ham/rules");
    std::fs::create_dir_all(&rules).unwrap();
    std::fs::write(rules.join("10-tdd.md"), "Write the test first.\n").unwrap();
    let config = root.join("config");
    move |k: &str| match k {
        "XDG_CONFIG_HOME" => Some(config.display().to_string()),
        "HOME" => Some(root.display().to_string()),
        _ => None,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn d1399fix_the_follow_up_start_sends_the_source_s_reads_and_compute() {
    let plane = Arc::new(Scripted::default());
    let api = Api::new(plane.clone());
    let env = env_with_rules();
    let done = perform_with_env(
        &api,
        Job::StartFollowUp {
            run_id: RUN.into(),
            text: "now add the docs".into(),
            head: None,
            engine: None,
            model: None,
            stage_models: Default::default(),
            start_inputs: Some(serde_json::from_value(inputs()).unwrap()),
        },
        &env,
    )
    .await;
    match done {
        Done::FollowUpStarted { result, .. } => assert_eq!(result, Ok(NEW.to_string())),
        other => panic!("{other:?}"),
    }
    let calls = plane.calls.lock().unwrap().clone();
    assert_eq!(
        calls.len(),
        1,
        "one request and no read of the run: {calls:?}"
    );
    let (method, _, body) = &calls[0];
    assert_eq!(method, "POST");
    assert_eq!(
        body["readRepos"],
        json!([{"repo": "cc:hamh-e2e-harness", "ref": "eval"}]),
        "{body}"
    );
    assert_eq!(body["compute"], json!({"mode": "instances"}), "{body}");
    assert!(
        body.get("attachments")
            .is_none_or(|a| a.as_array().is_some_and(Vec::is_empty)),
        "no file is sent again: {body}"
    );
}

/// Issue 1502: a follow-up sent before the summary of the finished run arrived keeps the Region that the run's session named. The first Region of the
/// model is what a start without the member gets, so it is not named: the same follow-up after the summary is then the same request.
#[test]
fn i1502_a_follow_up_before_the_summary_keeps_the_region_of_the_session() {
    assert_eq!(
        region_kept_before_the_summary("us-west-2"),
        [Some("us-west-2".to_string())]
    );
    assert_eq!(region_kept_before_the_summary("us-east-1"), [None]);
}

fn region_kept_before_the_summary(region: &str) -> Vec<Option<String>> {
    let mut events = finished_events();
    let Payload::Inline { value } = &mut events[1].payload else {
        panic!("{events:?}");
    };
    value["region"] = json!(region);
    let mut app = ready(events);
    let mut clock = Clock::new();
    send(&mut app, &mut clock, "now add the docs");
    enter(&mut app, &mut clock, 400);
    let start = app.update(found_none());
    carried_of(&start)
        .into_iter()
        .map(|i| i.and_then(|i| i.model_region))
        .collect()
}

/// Issue 1502: the follow-up that keeps the model of the run on screen keeps the Region that run named, and takes none of the file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1502_the_follow_up_of_the_app_keeps_the_region_of_the_run_on_screen() {
    for region in [Some("us-east-1"), None] {
        let plane = Arc::new(Scripted::default());
        let job = Job::StartFollowUp {
            run_id: RUN.into(),
            text: "now add the docs".into(),
            head: None,
            engine: Some("cline".into()),
            model: Some("us.anthropic.claude-opus-5-5".into()),
            stage_models: Default::default(),
            start_inputs: Some(serde_json::from_value(json!({"modelRegion": region})).unwrap()),
        };
        let done = perform_with_env(&Api::new(plane.clone()), job, &env_with_rules()).await;
        assert!(
            matches!(&done, Done::FollowUpStarted { result: Ok(_), .. }),
            "{done:?}"
        );
        let body = &plane.calls.lock().unwrap()[0].2;
        assert_eq!(
            body.get("modelRegion"),
            region.map(|r| json!(r)).as_ref(),
            "{body}"
        );
    }
}
