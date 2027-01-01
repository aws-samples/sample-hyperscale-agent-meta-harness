//! Issue 1502: the Region of a run's model in the client. A Region the model has no passing smoke record in starts nothing; a follow-up keeps the
//! Region of the run it continues; a stage of an older release refuses the start and `ham` says so; `ham doctor` names the quota of each Region.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use ham::api::Api;
use ham::doctor::quota_check;
use ham::http::{ControlPlane, Response, TransportError};
use ham::start::start_direct;
use ham_core::models::ModelList;
use harness_protocol::api::v1::StartDirectRunRequest;
use harness_protocol::envelope::EventType;
use harness_protocol::store::s3;
use home::{Home, ham, home, text};
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::process::Output;
use std::sync::{Arc, Mutex};
use support::Fake;

const OPUS: &str = "us.anthropic.claude-opus-5-5";
const SONNET: &str = "global.anthropic.claude-sonnet-5-5";
const HEAD: &str = "9d2f1a7c4b8e03d56a1f7c9e2b4d6a8c0e1f3a5b";

fn said(o: &Output) -> String {
    let (stdout, stderr) = (text(&o.stdout), text(&o.stderr));
    format!("exit {:?}\n{stdout}\n{stderr}", o.status.code())
}

async fn start(h: &Home, extra: &[&str]) -> Output {
    let line = [
        "build x",
        "--s3-only",
        "--direct",
        "--no-rules",
        "--no-skills",
        "--no-follow",
        "--json",
    ];
    ham(h, &[&line[..], extra].concat()).await
}

fn last_start(fake: &Fake) -> Value {
    serde_json::from_slice(&fake.mem.posts("/v1/direct/runs").last().unwrap().body).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1502_a_region_without_a_record_starts_nothing() {
    let fake = Fake::start_with(true).await;
    let h = home(&fake, "i1502-refused");
    let o = start(&h, &["--model", OPUS, "--model-region", "eu-west-1"]).await;
    assert_ne!(o.status.code(), Some(0), "{}", said(&o));
    assert!(
        said(&o).contains("its Regions are: us-east-1"),
        "{}",
        said(&o)
    );
    assert_eq!(
        fake.mem.posts("/v1/direct/runs").len(),
        0,
        "nothing was sent"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1502_a_follow_up_keeps_the_region_of_the_run_it_continues() {
    for region in [Some("us-east-1"), None] {
        let fake = Fake::start_with(false).await;
        let h = home(&fake, "i1502-continue");
        let named = region.map_or(vec![], |r| vec!["--model-region", r]);
        let o = start(&h, &named).await;
        let line: Value = serde_json::from_str(text(&o.stdout).lines().next().unwrap_or_default())
            .unwrap_or_else(|_| panic!("{}", said(&o)));
        let run = line["runId"]
            .as_str()
            .unwrap_or_else(|| panic!("{}", said(&o)));
        fake.mem.finish_run(run);
        let mut b =
            format!("# v2 git bundle\n{HEAD} refs/heads/harness/{run}\n\nPACK").into_bytes();
        b.extend(std::iter::repeat_n(7u8, 2000));
        fake.mem.put_object(&s3::verified_bundle_key(run), b);
        let o = ham(
            &h,
            &[
                "continue",
                run,
                "go on",
                "--no-rules",
                "--no-skills",
                "--no-follow",
            ],
        )
        .await;
        assert!(said(&o).contains("started run"), "{}", said(&o));
        let sent = last_start(&fake);
        assert!(
            sent.get("continueFrom").is_some(),
            "TRIGGER PRESENT: {sent}"
        );
        assert_eq!(
            sent.get("modelRegion"),
            region.map(|r| json!(r)).as_ref(),
            "{sent}"
        );
    }
}

/// A stage whose strict request type does not know `modelRegion`: it answers as the service does, with the place in the body.
#[derive(Default)]
struct Older(Mutex<Vec<Vec<u8>>>);

impl ControlPlane for Older {
    async fn call(
        &self,
        _method: &str,
        _path: &str,
        _headers: &[(String, String)],
        body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        let older = String::from_utf8(body.clone())
            .unwrap()
            .replace("\"modelRegion\"", "\"modelRegioX\"");
        let (status, answer) = match serde_json::from_str::<StartDirectRunRequest>(&older) {
            Ok(_) => (
                202,
                json!({"runId": "01M9ZA0000000000000000Q403", "status": "active"}),
            ),
            Err(e) => {
                let at = format!("(line {}, column {})", e.line(), e.column());
                let words = "the body has a member this API does not know";
                (
                    400,
                    json!({"code": "bad-request", "message": format!("StartDirectRunRequest: {words} {at}")}),
                )
            }
        };
        self.0.lock().unwrap().push(body);
        Ok(Response {
            status,
            headers: BTreeMap::new(),
            body: answer.to_string().into_bytes(),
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1502_an_older_stage_is_named_and_takes_a_start_that_names_no_region() {
    let request = |region: Option<&str>| -> StartDirectRunRequest {
        let mut v = json!({"prompt": "p", "target": {"mode": "s3-only"}, "model": OPUS});
        if let Some(r) = region {
            v["modelRegion"] = json!(r);
        }
        serde_json::from_value(v).unwrap()
    };
    let stage = Arc::new(Older::default());
    let api = Api::new(stage.clone());
    let e = start_direct(&api, &request(Some("us-west-2")), "n1")
        .await
        .unwrap_err()
        .to_string();
    for words in [
        "this stage predates the Region of a run's model, so it cannot start a run in us-west-2",
        "drop --model-region, run `ham config unset run.model_region`, or update the stage",
    ] {
        assert!(e.contains(words), "{words:?} is not in: {e}");
    }
    assert_eq!(
        stage.0.lock().unwrap().len(),
        1,
        "the request is not sent again without the Region"
    );
    start_direct(&api, &request(None), "n2").await.unwrap();
}

#[test]
fn i1502_doctor_names_the_quota_of_each_region() {
    let quota = |region: &str, state: &str| json!({"code": "L-A4430697", "account": "111122223333", "region": region, "state": state});
    let list: ModelList = serde_json::from_value(json!({"default": OPUS, "models": [{
        "id": OPUS, "name": "Claude Opus 5.5", "vendor": "anthropic", "protocol": "converse", "region": "us-east-1", "contextTokens": 1,
        "maxOutputTokens": 1, "selectable": true, "default": true, "tpmQuota": quota("us-east-1", "available"),
        "moreRegions": [{"region": "us-west-2", "selectable": true, "tpmQuota": quota("us-west-2", "zero")}]
    }]}))
    .unwrap();
    let c = quota_check(Ok(&list)).unwrap();
    assert!(
        c.warn && c.detail.contains("(us-west-2)") && !c.detail.contains("(us-east-1)"),
        "{}",
        c.detail
    );
}

/// The `default-model` line names no model that a start refuses: a start also reads `run.model_region`.
#[test]
fn i1502_doctor_warns_when_the_default_model_lacks_the_region_of_the_file() {
    let line = |region: &str| {
        let file = format!("configVersion = 1\n[run]\nmodel_region = \"{region}\"\n");
        let cfg = ham_core::config::parse_config(&file).unwrap();
        let list = ham_core::models::builtin_catalog().list();
        ham::doctor::default_model_check(&list, &|_: &str| None, &cfg)
    };
    let c = line("eu-west-1");
    assert!(
        c.warn && c.detail.contains("its Regions are: us-east-1"),
        "{}",
        c.detail
    );
    assert!(!line("us-east-1").warn, "{}", line("us-east-1").detail);
}

/// A run on Claude Sonnet 5.5 whose session works in eu-west-1, which is no inference Region, so no row of the shipped list can have it.
async fn elsewhere(fake: &Fake, label: &str) -> String {
    let run = home::new_run(fake, label).await;
    fake.mem.add_agent(&run, "direct", "root", "running");
    fake.mem.enable_messages(&run);
    let session =
        json!({"agentId": "direct", "engine": "cline", "modelId": SONNET, "region": "eu-west-1"});
    fake.mem.harness(&run, EventType::SessionStarted, session);
    let mut stored = fake.mem.stored_request_of(&run);
    stored["modelRegion"] = json!("eu-west-1");
    fake.mem
        .put_object(&s3::request_key(&run), serde_json::to_vec(&stored).unwrap());
    run
}

fn refused_elsewhere(o: &Output) {
    assert_eq!(o.status.code(), Some(1), "{}", said(o));
    let words = said(o);
    assert!(
        words.contains(&format!(
            "Model {OPUS} is not one of the models this run can switch to"
        )) && words.contains("eu-west-1")
            && words.contains(&format!("({SONNET})")),
        "{words}"
    );
}

/// The list of this ham has no record of the run's own model in eu-west-1, so the stage has a newer one and decides: ham prints its refusal.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1502_a_run_whose_region_this_ham_does_not_list_is_refused_by_the_stage() {
    let fake = Fake::start().await;
    let run = elsewhere(&fake, "i1502-say").await;
    let h = home(&fake, "i1502-say");
    let o = ham(&h, &["say", &run, "go on", "--model", "opus"]).await;
    refused_elsewhere(&o);
    assert_eq!(fake.mem.posts(&format!("/v1/runs/{run}/messages")).len(), 1);
    assert!(fake.mem.controls_of(&run).is_empty(), "no switch was put");
}

/// A route that the question offers is taken, also when the list of this ham has no record of it in the Region of the run.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1502_ham_sends_the_model_that_the_question_offers() {
    let fake = Fake::start().await;
    fake.mem.inner.lock().unwrap().auto_ack_input = true;
    let run = elsewhere(&fake, "i1502-offered").await;
    let h = home(&fake, "i1502-offered");
    fake.mem.needs_input(&run, "engine_stop");
    let o = ham(&h, &["try-model", &run, "opus"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", said(&o));
    assert_eq!(fake.mem.posts(&format!("/v1/runs/{run}/input")).len(), 1);
}

/// ham cannot see the approved list of a run, so a model that has a record in the Region of the run is the stage's to refuse, in the words of the list.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1502_a_model_off_the_approved_list_is_refused_with_the_list() {
    let fake = Fake::start().await;
    let run = home::new_run(&fake, "i1502-list").await;
    fake.mem.add_agent(&run, "direct", "root", "running");
    fake.mem.enable_messages(&run);
    let session =
        json!({"agentId": "direct", "engine": "cline", "modelId": SONNET, "region": "us-east-1"});
    fake.mem.harness(&run, EventType::SessionStarted, session);
    let mut stored = fake.mem.stored_request_of(&run);
    stored["allowedModels"] = json!([SONNET]);
    fake.mem
        .put_object(&s3::request_key(&run), serde_json::to_vec(&stored).unwrap());
    let h = home(&fake, "i1502-list");
    let o = ham(&h, &["say", &run, "go on", "--model", "fable"]).await;
    assert_eq!(o.status.code(), Some(1), "{}", said(&o));
    let words = format!("is not on this run's approved model list ({SONNET})");
    assert!(said(&o).contains(&words), "{}", said(&o));
}
