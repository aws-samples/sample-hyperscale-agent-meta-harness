//! Issue 1375: the terminal app and the real answer route together. The events answer that handed the user's answer to the worker is lost
//! on its way, so no session has the answer although the service handed it out. The app sends the same answer again until the service queues
//! it again, and the session takes it once.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ham::api::Api;
use ham::https::HttpsPlane;
use ham::sigv4::Signer;
use ham::tui::{App, DirectSettings, Effect, Msg, perform};
use harness_protocol::envelope::EventType;
use serde_json::json;
use std::sync::Arc;
use support::{Fake, REGION, creds};

fn feed(app: &mut App, fake: &Fake, run: &str) {
    let g = fake.mem.inner.lock().unwrap();
    let events = g.events.iter().filter(|e| e.run_id == run).cloned();
    let events: Vec<_> = events.collect();
    drop(g);
    app.update(crate::i1375_answer_screen::pages(events));
}

fn ago(s: u64) -> String {
    let now = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap();
    control_api::ids::rfc3339(now.as_secs() - s)
}

/// The delivery time of the run's one answer; `set` writes it.
fn delivered(fake: &Fake, run: &str, set: Option<String>) -> Option<String> {
    let mut g = fake.mem.inner.lock().unwrap();
    let mut mine = g.controls.iter_mut().filter(|c| c.run_id == run);
    let c = mine.next().unwrap();
    assert!(mine.next().is_none(), "one answer");
    if set.is_some() {
        c.delivered_at = set;
    }
    c.delivered_at.clone()
}

fn answers(effects: Vec<Effect>) -> Vec<Effect> {
    let sent = |e: &Effect| matches!(e, Effect::Answer { .. });
    effects.into_iter().filter(sent).collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1375_an_answer_lost_on_its_way_to_the_worker_arrives_once() {
    let fake = Fake::start().await;
    let signer = Signer::new(REGION, creds());
    let api = Api::new(Arc::new(HttpsPlane::new(&fake.endpoint, signer).unwrap()));
    let dir = std::env::temp_dir();
    // The second the service handed the answer out, and the second the app got the reply to its first send (0: before it read the run's
    // events again; none: the reply was lost).
    for (label, handed, replied) in [
        ("repeat-soon", 2, Some(0)),
        ("repeat-late", 5, Some(0)),
        ("repeat-no-reply", 2, None),
        ("repeat-late-reply", 5, Some(17)),
    ] {
        let run = home::new_run(&fake, label).await;
        fake.mem.add_agent(&run, "direct", "root", "running");
        let q = fake.mem.needs_input(&run, "engine_stop");
        let mut app = App::new_direct("n".into(), None, DirectSettings::default());
        app.open_run(&run);
        feed(&mut app, &fake, &run);
        let f = KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE);
        app.handle_key(f);
        let mut first = answers(app.handle_key(f));
        let reply = perform(&api, &dir, first.pop().unwrap()).await.unwrap();
        let mut reply = Some(reply);
        match replied {
            Some(0) => app.update(reply.take().unwrap()),
            Some(_) => vec![],
            None => app.update(Msg::Answered {
                run_id: run.clone(),
                request_id: q.clone(),
                result: Err("the connection was closed".into()),
            }),
        };
        feed(&mut app, &fake, &run);
        let (mut taken_at, mut late) = (None, 0);
        for second in 1..=120_u64 {
            // The service counts from the moment it handed the answer out; the app's clock is the tick.
            if second >= handed && taken_at.is_none() {
                delivered(&fake, &run, Some(ago(second - handed)));
            }
            let repeats = answers(app.tick());
            if replied == Some(second) {
                app.update(reply.take().unwrap());
            }
            for e in repeats {
                late += usize::from(taken_at.is_some());
                app.update(perform(&api, &dir, e).await.unwrap());
            }
            if second >= handed && delivered(&fake, &run, None).is_none() {
                // Queued again: this time the worker gets it and says so.
                assert!(taken_at.is_none(), "{label}: the answer went out twice");
                taken_at = Some(second);
                delivered(&fake, &run, Some(ago(0)));
                let word = json!({"turn": 1, "answerTaken": {"requestId": q, "action": "finish", "takenAt": ago(0)}});
                fake.mem
                    .agent(&run, "direct", EventType::TurnProgress, word);
            }
            feed(&mut app, &fake, &run);
        }
        let at = taken_at.unwrap_or_else(|| panic!("{label}: the answer never arrived"));
        assert!(at <= 45, "{label}: after {at} s");
        assert_eq!(late, 0, "{label}: nothing is sent once a session has it");
    }
}
