//! Issue 1270 the update notice of the terminal app with several backends. With two or more backends the version of the title is the word
//! `mixed` while their versions differ, which is no version; the notice compares the client and the oldest version the backends reported
//! instead (the app's backend view), so it shows when `ham update` has a stage or the client to update. The look is answered by the test
//! (`Msg::UpdateLook`) and the git the app is told is never started.
#![allow(clippy::unwrap_used)]

use ham::tui::version_tag;
use ham::tui::{App, DirectSettings, Effect, Msg};
use ham::update::LookOutcome;
use ham::version::{self, CLIENT};
use ham_core::backends::{BackendInfo, BackendView, Health};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::path::PathBuf;
use std::sync::{Mutex, PoisonError};

/// The tests that pin the process-wide backend cell run one at a time.
static CELL: Mutex<()> = Mutex::new(());

fn next(by: u32) -> String {
    let (major, minor) = CLIENT.split_once('.').unwrap();
    format!("{major}.{:02}", minor.parse::<u32>().unwrap() + by)
}

fn info(alias: &str, version: Option<&str>) -> BackendInfo {
    BackendInfo {
        alias: alias.to_string(),
        health: Health::Up,
        version: version.map(str::to_string),
        stale: false,
        customer_content: false,
        profile: None,
    }
}

/// An app whose look found the release after this build's, and whose backends reported `versions`.
fn app_with(versions: &[(&str, Option<&str>)]) -> App {
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    app.set_update_look(Some(PathBuf::from("/usr/bin/git")));
    let generation = app
        .update_look_first()
        .iter()
        .find_map(|e| match e {
            Effect::LookForUpdate { generation, .. } => Some(*generation),
            _ => None,
        })
        .unwrap();
    app.update(Msg::UpdateLook {
        generation,
        outcome: LookOutcome::Newest(next(1)),
        source: Some("https://git.example.test/team/ham.git".into()),
    });
    app.update(Msg::Backends(Some(BackendView {
        backends: versions.iter().map(|(a, v)| info(a, *v)).collect(),
    })));
    app
}

fn notice_on(app: &App) -> Option<String> {
    let mut t = Terminal::new(TestBackend::new(140, 30)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    let buf = t.backend().buffer().clone();
    let row: String = (0..buf.area.width)
        .map(|x| buf[(x, 0)].symbol().to_string())
        .collect();
    let (_, notice, _) = version_tag::split_row0(&row);
    notice.map(str::to_string)
}

/// Two backends of different versions: the title reads `mixed`, and the notice compares the older of the two, so it shows.
#[test]
fn i1270_with_two_backends_of_different_versions_the_notice_compares_the_older() {
    let _g = CELL.lock().unwrap_or_else(PoisonError::into_inner);
    // What `version::backend()` reads for a client with several backends whose versions differ.
    version::set_backend_for_test(Some(version::MIXED));
    let newest = next(1);
    let want = Some(format!("v{newest} available"));
    let app = app_with(&[("work", Some(CLIENT)), ("spare", Some(&newest))]);
    assert_eq!(
        notice_on(&app),
        want,
        "an older stage: ham update has something to do"
    );
    // A backend that reported no version yet is left out; the one that reported is compared.
    let app = app_with(&[("work", None), ("spare", Some(CLIENT))]);
    assert_eq!(notice_on(&app), want);
    // No backend reported a version yet: ham update could not tell, so no notice.
    let app = app_with(&[("work", None), ("spare", None)]);
    assert_eq!(notice_on(&app), None);
    // A stage past the newest release the look named: ham update never moves it back, so that stage gives no notice.
    let app = app_with(&[("work", Some(&next(2))), ("spare", Some(&next(2)))]);
    assert_eq!(notice_on(&app), None);
}
