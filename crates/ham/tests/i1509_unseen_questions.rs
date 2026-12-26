//! Issue 1509: no key confirms what the person has not seen. The frame of a question, or of an answer of the stage, can wait for a terminal that
//! takes a large copy slowly; a key typed in that time was typed for the screen before it.
//!
//! Each test starts this test program again with a pipe that nobody reads as its standard output. A large copy, written by the call the event loop
//! makes, then holds the terminal for as long as the test wants, and the second process drives `ham::tui::event_loop_timed` on a paused clock:
//! every wait is a step of that clock, so no test waits for time to pass and none depends on the speed of the host. Nothing leaves the process.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;
#[allow(unused_imports)]
use crate::support;

use chat_support::{RUN, detail, env, pages, question, start_events, text_of};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};
use ham::api::Api;
use ham::http::{ControlPlane, Response, TransportError};
use ham::tui::copy::prepare_within;
use ham::tui::{App, DirectSettings, Effect, Msg, perform};
use harness_protocol::envelope::EventType;
use ratatui::Terminal;
use ratatui::backend::{Backend, ClearType, TestBackend, WindowSize};
use ratatui::buffer::Cell;
use ratatui::layout::{Position, Size};
use serde_json::json;
use std::io::Read;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::mpsc::UnboundedSender;

/// The folder of the scenario, in the environment of the second process only.
const DIR: &str = "I1509_UNSEEN_DIR";
/// The longest wait, in real time, for something another thread does.
const WAIT: Duration = Duration::from_secs(60);
/// The time before a key that opens a question may answer it.
const RIPE_MS: u64 = ham_core::router::CONFIRM_DELAY_MS;

// ---- the terminal the app draws on, and the stage --------------------------------------------------------------------------------------

/// The screen, which the test reads while the loop draws on it.
#[derive(Clone)]
struct Glass {
    on: Arc<Mutex<TestBackend>>,
    frames: Arc<AtomicUsize>,
}

impl Backend for Glass {
    type Error = std::convert::Infallible;
    fn draw<'a, I>(&mut self, content: I) -> Result<(), Self::Error>
    where
        I: Iterator<Item = (u16, u16, &'a Cell)>,
    {
        self.on.lock().unwrap().draw(content)
    }
    fn hide_cursor(&mut self) -> Result<(), Self::Error> {
        self.on.lock().unwrap().hide_cursor()
    }
    fn show_cursor(&mut self) -> Result<(), Self::Error> {
        self.on.lock().unwrap().show_cursor()
    }
    fn get_cursor_position(&mut self) -> Result<Position, Self::Error> {
        self.on.lock().unwrap().get_cursor_position()
    }
    fn set_cursor_position<P: Into<Position>>(&mut self, position: P) -> Result<(), Self::Error> {
        self.on.lock().unwrap().set_cursor_position(position)
    }
    fn clear(&mut self) -> Result<(), Self::Error> {
        self.on.lock().unwrap().clear()
    }
    fn clear_region(&mut self, clear_type: ClearType) -> Result<(), Self::Error> {
        self.on.lock().unwrap().clear_region(clear_type)
    }
    fn size(&self) -> Result<Size, Self::Error> {
        self.on.lock().unwrap().size()
    }
    fn window_size(&mut self) -> Result<WindowSize, Self::Error> {
        self.on.lock().unwrap().window_size()
    }
    fn flush(&mut self) -> Result<(), Self::Error> {
        self.frames.fetch_add(1, Ordering::SeqCst);
        self.on.lock().unwrap().flush()
    }
}

/// A stage that notes each call. It answers the read of the run list alone, and only once `answers` is set.
#[derive(Clone, Default)]
struct Stage {
    calls: Arc<Mutex<Vec<String>>>,
    answers: Arc<AtomicBool>,
}

impl ControlPlane for Stage {
    async fn call(
        &self,
        method: &str,
        path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        self.calls.lock().unwrap().push(format!("{method} {path}"));
        if method == "GET" && (path == "/v1/runs" || path.starts_with("/v1/runs?")) {
            while !self.answers.load(Ordering::SeqCst) {
                tokio::task::yield_now().await;
            }
            return Ok(Response {
                status: 200,
                body: serde_json::to_vec(&json!({"runs": [paused_row()]})).unwrap(),
                ..Response::default()
            });
        }
        std::future::pending().await
    }

    async fn fetch(
        &self,
        _url: &str,
        _range: Option<(u64, u64)>,
        _if_match: Option<&str>,
    ) -> Result<Response, TransportError> {
        std::future::pending().await
    }
}

fn paused_row() -> serde_json::Value {
    json!({"runId": RUN, "status": "paused", "phase": "green", "target": {"mode": "s3-only"},
           "statusReason": "total_time: the run used the total time it was given", "resumeMode": "follow_up", "session": 3,
           "createdAt": "2026-10-14T20:00:00Z", "ownerPrincipalArn": "arn:aws:sts::1:assumed-role/A/b"})
}

// ---- the second process: the loop, a clock that stands still, and a copy nobody reads -----------------------------------------------------

/// The driver's side of the running loop.
#[derive(Clone)]
struct Desk {
    dir: PathBuf,
    keys: UnboundedSender<(Event, Instant)>,
    glass: Glass,
    stage: Stage,
    copied: Arc<AtomicBool>,
}

/// Lets the test read the pipe when the second process fails, so that its end is not held up by the copy.
struct ReadAtEnd(PathBuf);

impl Drop for ReadAtEnd {
    fn drop(&mut self) {
        let _ = std::fs::write(self.0.join("read"), "");
    }
}

fn key(code: KeyCode) -> Event {
    Event::Key(KeyEvent::new(code, KeyModifiers::NONE))
}

fn ch(c: char) -> Event {
    let shift = if c.is_ascii_uppercase() {
        KeyModifiers::SHIFT
    } else {
        KeyModifiers::NONE
    };
    Event::Key(KeyEvent::new(KeyCode::Char(c), shift))
}

fn ctrl(c: char) -> Event {
    Event::Key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::CONTROL))
}

fn mouse(kind: MouseEventKind, column: u16, row: u16) -> Event {
    Event::Mouse(MouseEvent {
        kind,
        column,
        row,
        modifiers: KeyModifiers::NONE,
    })
}

impl Desk {
    /// Everything that can go on without the clock and without another thread has gone on.
    async fn settle(&self) {
        for _ in 0..300 {
            tokio::task::yield_now().await;
        }
    }

    async fn pass(&self, ms: u64) {
        tokio::time::advance(Duration::from_millis(ms)).await;
        self.settle().await;
    }

    /// `event` is read now.
    async fn read(&self, event: Event) {
        let now = tokio::time::Instant::now().into_std();
        self.keys.send((event, now)).unwrap();
        self.settle().await;
    }

    /// A key typed alone: the time in which the next key would make it the first of a burst passes, and it has acted.
    async fn press(&self, event: Event) {
        self.read(event).await;
        self.pass(31).await;
    }

    async fn typed(&self, text: &str) {
        for c in text.chars() {
            self.press(ch(c)).await;
            self.pass(50).await;
        }
        self.pass(300).await;
    }

    async fn until(&self, what: &str, ok: impl Fn() -> bool) {
        let started = Instant::now();
        while !ok() {
            assert!(started.elapsed() < WAIT, "never happened: {what}");
            self.settle().await;
            std::thread::sleep(Duration::from_millis(1));
        }
        self.settle().await;
    }

    /// A large copy has the terminal: its pipe is full and nobody reads it.
    async fn hold_the_terminal(&self) {
        let copy = Effect::Copy(prepare_within(&"x".repeat(1024 * 1024), usize::MAX / 8).unwrap());
        let (api, dir) = (Api::new(Arc::new(self.stage.clone())), self.dir.clone());
        let copied = Arc::clone(&self.copied);
        tokio::spawn(async move {
            perform(&api, &dir, copy).await;
            copied.store(true, Ordering::SeqCst);
        });
        self.until("the copy fills the pipe", || {
            rustix::io::ioctl_fionread(std::io::stdout()).unwrap() >= 4096
        })
        .await;
        assert!(!self.copied.load(Ordering::SeqCst));
    }

    /// The pipe is read, so the copy ends and the frame that waits is drawn. The clock stands still meanwhile.
    async fn free_the_terminal(&self) {
        assert!(!self.copied.load(Ordering::SeqCst), "the copy ended before");
        std::fs::write(self.dir.join("read"), "").unwrap();
        self.until("the end of the copy", || self.copied.load(Ordering::SeqCst))
            .await;
    }

    fn frames(&self) -> usize {
        self.glass.frames.load(Ordering::SeqCst)
    }

    fn screen(&self) -> String {
        text_of(self.glass.on.lock().unwrap().buffer())
    }

    /// The words on the screen with every run of blanks and borders as one blank.
    fn words(&self) -> String {
        self.screen()
            .split(|c: char| c.is_whitespace() || "\u{2502}\u{2500}".contains(c))
            .filter(|w| !w.is_empty())
            .collect::<Vec<_>>()
            .join(" ")
    }

    /// The calls made to `call`, a method and a path, with any query.
    fn calls(&self, call: &str) -> usize {
        let calls = self.stage.calls.lock().unwrap();
        calls
            .iter()
            .filter(|c| c.split('?').next() == Some(call))
            .count()
    }

    #[track_caller]
    fn sees(&self, words: &str) {
        assert!(
            self.words().contains(words),
            "no {words:?} on the screen:\n{}",
            self.screen()
        );
    }
}

/// Runs `drive` in the second process, beside the loop of `app`; in the first one starts that process and checks how it ended.
fn play<F, W>(test: &str, extra: &[(&str, &str)], first: Vec<Effect>, make: fn() -> App, drive: F)
where
    F: FnOnce(Desk) -> W,
    W: Future<Output = ()>,
{
    let Some(dir) = std::env::var_os(DIR).map(PathBuf::from) else {
        return start(test, extra);
    };
    // The app counts from its own start, which comes before the clock that then stands still.
    let app = make();
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .start_paused(true)
        .build()
        .unwrap();
    // Dropped before the runtime, whose end waits for the thread that writes the copy.
    let _read = ReadAtEnd(dir.clone());
    runtime.block_on(async {
        let (keys, events) = tokio::sync::mpsc::unbounded_channel();
        let glass = Glass {
            on: Arc::new(Mutex::new(TestBackend::new(120, 40))),
            frames: Arc::default(),
        };
        let desk = Desk {
            dir: dir.clone(),
            keys,
            glass: glass.clone(),
            stage: Stage::default(),
            copied: Arc::default(),
        };
        let api = Api::new(Arc::new(desk.stage.clone()));
        let mut terminal = Terminal::new(glass).unwrap();
        let app_loop = ham::tui::event_loop_timed(
            &mut terminal,
            api,
            dir.clone(),
            app,
            first,
            events,
            Duration::from_secs(1),
        );
        tokio::select! {
            ended = app_loop => panic!("the app ended: {:?}", ended.map(|_| ())),
            () = async {
                desk.settle().await;
                assert!(desk.frames() >= 1, "no first frame");
                drive(desk.clone()).await;
            } => {}
        }
    });
    runtime.shutdown_background();
}

fn start(test: &str, extra: &[(&str, &str)]) {
    let dir = support::scratch("i1509-unseen");
    let mut cmd = Command::new(std::env::current_exe().unwrap());
    cmd.args(["--exact", &format!("i1509_unseen_questions::{test}")])
        .args(["--nocapture", "--test-threads=1"])
        .env(DIR, &dir)
        .env("HOME", &dir)
        // Over ssh the only way to the clipboard is the terminal's own sequence.
        .env("SSH_TTY", "yes")
        .env_remove("XDG_CONFIG_HOME")
        .stdin(Stdio::null())
        .stdout(Stdio::piped());
    for (k, v) in extra {
        cmd.env(k, v);
    }
    let mut child = cmd.spawn().unwrap();
    let started = Instant::now();
    while !dir.join("read").exists() {
        if child.try_wait().unwrap().is_some() {
            break;
        }
        if started.elapsed() > 2 * WAIT {
            let _ = child.kill();
            panic!("the second process never let its output be read");
        }
        std::thread::sleep(Duration::from_millis(2));
    }
    let mut out = Vec::new();
    child.stdout.take().unwrap().read_to_end(&mut out).unwrap();
    let status = child.wait().unwrap();
    let end = String::from_utf8_lossy(&out[out.len().saturating_sub(100)..]).into_owned();
    assert!(
        status.success() && end.contains("test result: ok. 1 passed"),
        "{status}: {end}"
    );
}

/// The first call a run makes when it is opened.
fn events_of_the_run() -> String {
    format!("GET /v1/runs/{RUN}/events")
}

// ---- the screens the tests start from ----------------------------------------------------------------------------------------------------

fn runs() -> App {
    App::new_direct("n".into(), None, DirectSettings::default())
}

/// The Runs screen with one paused run on it.
fn runs_with_a_paused_run() -> App {
    let mut app = runs();
    let rows = serde_json::from_value(json!([paused_row()])).unwrap();
    app.update(Msg::Runs(Ok(rows)));
    app
}

/// A run on screen, in browse mode.
fn run() -> App {
    let mut app = runs();
    app.set_now(1_792_000_000);
    app.open_run(RUN);
    app.update(pages(start_events()));
    app.update(detail());
    app
}

/// [`run`] with a question of the engine that `f f` can answer.
fn run_that_asks() -> App {
    let mut app = run();
    app.update(pages(vec![question()]));
    app
}

/// [`run`] ended blocked: nothing was delivered and `r` offers to start it again.
fn blocked_run() -> App {
    let mut app = run();
    let ended =
        json!({"status": "blocked", "outcome": "delivery_failed", "label": "Not delivered"});
    app.update(pages(vec![
        env(
            20,
            EventType::GoalBlocked,
            None,
            json!({"reason": "the run machine failed"}),
        ),
        env(
            21,
            EventType::GoalStatus,
            None,
            json!({"status": "blocked", "phase": "delivering"}),
        ),
        env(22, EventType::RunCompleted, None, ended),
    ]));
    app
}

/// [`run`] with 200 steps in its conversation.
fn long_run() -> App {
    let mut app = run();
    app.update(pages(
        (0..200)
            .map(|n| {
                env(
                    100 + n,
                    EventType::ToolSummary,
                    Some("direct"),
                    json!({"toolCallId": format!("t{n}"), "title": format!("step {n:03}"),
                        "kind": "execute", "status": "completed"}),
                )
            })
            .collect(),
    ));
    app
}

// ---- point 1: what the stage and the timer bring waits for its frame -----------------------------------------------------------------------

/// The first answer of the stage that comes while the terminal is busy: a key typed then acts on the screen the person sees, not on the answer.
#[test]
fn i1509_a_key_does_not_act_on_an_answer_that_is_not_drawn() {
    play(
        "i1509_a_key_does_not_act_on_an_answer_that_is_not_drawn",
        &[],
        vec![Effect::LoadRuns],
        runs,
        |desk| async move {
            assert_eq!(desk.calls("GET /v1/runs"), 1);
            desk.hold_the_terminal().await;
            let frames = desk.frames();
            desk.stage.answers.store(true, Ordering::SeqCst);
            desk.settle().await;
            // The list on the screen is empty: Enter has no run to open.
            desk.press(key(KeyCode::Enter)).await;
            assert_eq!(desk.frames(), frames, "the terminal is busy");
            assert_eq!(
                desk.calls(&events_of_the_run()),
                0,
                "Enter opened a run of a list that nobody saw: {:?}",
                desk.stage.calls
            );
            // The answer is not lost: with the terminal free it is drawn, and the same key opens the run.
            desk.free_the_terminal().await;
            desk.sees("paused");
            desk.press(key(KeyCode::Enter)).await;
            assert!(
                desk.calls(&events_of_the_run()) > 0,
                "{:?}",
                desk.stage.calls
            );
        },
    );
}

/// The first tick of the timer that comes while the terminal is busy waits as well: the fifth tick on the Runs screen reads the list again.
#[test]
fn i1509_a_tick_waits_for_its_frame() {
    play(
        "i1509_a_tick_waits_for_its_frame",
        &[],
        vec![],
        runs,
        |desk| async move {
            // The first tick comes at once, so three seconds make four.
            for _ in 0..3 {
                desk.pass(1_000).await;
            }
            assert_eq!(desk.calls("GET /v1/runs"), 0);
            desk.hold_the_terminal().await;
            let frames = desk.frames();
            desk.pass(1_000).await;
            assert_eq!(desk.frames(), frames, "the terminal is busy");
            assert_eq!(
                desk.calls("GET /v1/runs"),
                0,
                "a tick acted while its frame could not be drawn"
            );
            desk.free_the_terminal().await;
            assert_eq!(desk.calls("GET /v1/runs"), 1, "the tick is not lost");
        },
    );
}

// ---- points 2 and 3: a question counts from the frame that shows it -------------------------------------------------------------------------

/// Opens a question while the terminal is busy, answers it before and right after its frame, and then when its time has come. `words` are the
/// words of the question, `call` the call its answer makes.
async fn ask_and_answer(desk: Desk, open: Event, answer: Event, words: &str, call: &str) {
    let before = desk.calls(call);
    desk.hold_the_terminal().await;
    let frames = desk.frames();
    desk.press(open).await;
    // Far more than the 0.3 s, counted from the key that opened it.
    desk.pass(900).await;
    desk.press(answer.clone()).await;
    assert_eq!(desk.frames(), frames, "the terminal is busy");
    assert_eq!(
        desk.calls(call),
        before,
        "a key typed before the question was drawn confirmed it"
    );
    desk.pass(900).await;
    desk.free_the_terminal().await;
    desk.sees(words);
    // The question has just appeared.
    desk.pass(RIPE_MS - 200).await;
    desk.press(answer.clone()).await;
    assert_eq!(
        desk.calls(call),
        before,
        "a key {} ms after the question appeared confirmed it",
        RIPE_MS - 200
    );
    desk.sees(words);
    desk.pass(RIPE_MS).await;
    desk.press(answer).await;
    assert_eq!(
        desk.calls(call),
        before + 1,
        "the key confirms once the question has been on the screen: {:?}",
        desk.stage.calls
    );
}

/// Point 2: the 0.3 s of a typed command run from the frame of its preview, not from the Enter that opened it.
#[test]
fn i1509_an_enter_right_after_the_preview_appears_confirms_nothing() {
    play(
        "i1509_an_enter_right_after_the_preview_appears_confirms_nothing",
        &[],
        vec![],
        run,
        |desk| async move {
            desk.typed("i/cancel").await;
            ask_and_answer(
                desk,
                key(KeyCode::Enter),
                key(KeyCode::Enter),
                "Press Enter to run it",
                &format!("GET /v1/runs/{RUN}"),
            )
            .await;
        },
    );
}

// ---- point 4: what is not a typed key ------------------------------------------------------------------------------------------------------

/// A paste that comes while a preview waits for its frame is refused with a word, and it neither takes the preview away nor answers it.
#[test]
fn i1509_a_paste_before_the_preview_is_drawn_is_refused_with_a_word() {
    play(
        "i1509_a_paste_before_the_preview_is_drawn_is_refused_with_a_word",
        &[],
        vec![],
        run,
        |desk| async move {
            desk.typed("i/cancel").await;
            desk.hold_the_terminal().await;
            desk.press(key(KeyCode::Enter)).await;
            desk.read(Event::Paste("some pasted text".into())).await;
            desk.free_the_terminal().await;
            desk.sees("paste ignored");
            desk.sees("Press Enter to run it");
            assert!(!desk.words().contains("pasted text"), "{}", desk.screen());
            assert_eq!(desk.calls(&format!("GET /v1/runs/{RUN}")), 0);
        },
    );
}

/// A finished run on screen, with the message box open.
fn finished_run() -> App {
    let mut events = crate::chatfx::finished_events();
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../ham-core/tests/fixtures/capability/first-engine.json"
    );
    let record = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    events.push(crate::chatfx::capability_event(6, record));
    crate::chatfx::ready(events)
}

/// Issue 1519: beside the panel of a follow-up the message box is still edited, so what is pasted before the panel is on the screen is not lost.
#[test]
fn i1519_a_paste_before_the_panel_of_a_follow_up_is_drawn_goes_into_the_text() {
    play(
        "i1519_a_paste_before_the_panel_of_a_follow_up_is_drawn_goes_into_the_text",
        &[],
        vec![],
        finished_run,
        |desk| async move {
            desk.typed("add the docs").await;
            desk.hold_the_terminal().await;
            desk.press(key(KeyCode::Enter)).await;
            desk.read(Event::Paste("some pasted text".into())).await;
            desk.free_the_terminal().await;
            desk.sees("new billable run");
            desk.sees("some pasted text");
        },
    );
}

/// The question of `R` stands on the row of the notices: the word about the paste must not take its place.
#[test]
fn i1509_the_word_about_a_paste_leaves_the_question_on_the_screen() {
    play(
        "i1509_the_word_about_a_paste_leaves_the_question_on_the_screen",
        &[],
        vec![],
        runs_with_a_paused_run,
        |desk| async move {
            desk.hold_the_terminal().await;
            desk.press(ch('R')).await;
            desk.read(Event::Paste("some pasted text".into())).await;
            desk.free_the_terminal().await;
            desk.sees("paste ignored");
            desk.sees("Resume 1 run");
        },
    );
}

/// The same for a paste that is read behind the Enter before the loop woke to handle that Enter.
#[test]
fn i1509_a_paste_right_behind_the_enter_is_refused_with_a_word() {
    let (mut app, mut clock) = chat_support::ready();
    chat_support::type_text(&mut app, &mut clock, "/cancel");
    let enter = KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE);
    assert!(app.terminal_key_at(enter, clock.after(100)).is_empty());
    let effects = app.terminal_paste_at("pasted text".into(), clock.after(50));
    assert!(effects.is_empty(), "{effects:?}");
    let screen = chat_support::screen(&app);
    assert!(screen.contains("Press Enter to run it"), "{screen}");
    assert!(
        screen.contains("paste ignored"),
        "the paste went without a word: {screen}"
    );
}

/// A suggested prompt stands where the messages of the form stand: the word about a paste that was read before it was drawn has a row there too.
#[test]
fn i1509_a_paste_before_a_suggested_prompt_is_refused_with_a_word() {
    play(
        "i1509_a_paste_before_a_suggested_prompt_is_refused_with_a_word",
        &[],
        vec![],
        every_question::suggested,
        |desk| async move {
            desk.sees("Find out why the login test fails.");
            // The loop gets to it after the frame; it was read while that frame was written.
            let read = tokio::time::Instant::now().into_std() - Duration::from_millis(1);
            desk.keys
                .send((Event::Paste("some pasted text".into()), read))
                .unwrap();
            desk.settle().await;
            desk.sees("paste ignored");
            desk.sees("Find out why the login test fails.");
            std::fs::write(desk.dir.join("read"), "").unwrap();
        },
    );
}

/// The button that comes up while a preview waits for its frame ends the drag: the selection is made and copied.
#[test]
fn i1509_the_release_of_the_button_counts_while_a_preview_waits() {
    play(
        "i1509_the_release_of_the_button_counts_while_a_preview_waits",
        &[],
        vec![],
        long_run,
        |desk| async move {
            desk.typed("i/cancel").await;
            desk.hold_the_terminal().await;
            let left = MouseButton::Left;
            desk.read(mouse(MouseEventKind::Down(left), 5, 12)).await;
            desk.read(mouse(MouseEventKind::Drag(left), 40, 14)).await;
            desk.pass(400).await;
            desk.press(key(KeyCode::Enter)).await;
            desk.read(mouse(MouseEventKind::Up(left), 40, 14)).await;
            desk.free_the_terminal().await;
            desk.until("the notice of the copy", || {
                desk.words().to_lowercase().contains("copied")
            })
            .await;
            desk.sees("Press Enter to run it");
        },
    );
}

// ---- point 6: a child that waits for the terminal ------------------------------------------------------------------------------------------

/// The editor waits for the copy that has the terminal. Esc gives it up, the keys work again at once, and the editor never opens.
#[test]
fn i1509_esc_gives_up_an_editor_that_waits_for_a_copy() {
    let home = support::scratch("i1509-unseen-editor");
    let ran = home.join("ran");
    let editor =
        support::script::shell_command(&home.join("editor"), &format!(": > '{}'\n", ran.display()));
    play(
        "i1509_esc_gives_up_an_editor_that_waits_for_a_copy",
        &[("VISUAL", &editor)],
        vec![],
        run,
        |desk| async move {
            desk.typed("idraft").await;
            desk.hold_the_terminal().await;
            desk.press(ctrl('g')).await;
            desk.typed("xyz").await;
            desk.press(key(KeyCode::Esc)).await;
            // The app has the keys again while the copy goes on: Esc leaves the box, r opens the Runs list.
            desk.pass(200).await;
            desk.press(key(KeyCode::Esc)).await;
            desk.pass(200).await;
            desk.press(ch('r')).await;
            assert_eq!(
                desk.calls("GET /v1/runs"),
                1,
                "the keys wait for the copy: {:?}",
                desk.stage.calls
            );
            desk.free_the_terminal().await;
            desk.settle().await;
        },
    );
    assert!(!ran.exists(), "the editor was given up and opened anyway");
}

/// What the person reads after that: the editor did not open, and the draft is as it was.
#[test]
fn i1509_an_editor_that_was_given_up_is_named_and_keeps_the_draft() {
    play(
        "i1509_an_editor_that_was_given_up_is_named_and_keeps_the_draft",
        &[("VISUAL", "true")],
        vec![],
        run,
        |desk| async move {
            desk.typed("idraft").await;
            desk.hold_the_terminal().await;
            desk.press(ctrl('g')).await;
            desk.typed("xyz").await;
            desk.press(key(KeyCode::Esc)).await;
            desk.free_the_terminal().await;
            desk.sees("the editor was not opened");
            desk.sees("draft");
            assert!(!desk.words().contains("xyz"), "{}", desk.screen());
        },
    );
}

/// What stays: without an Esc the editor opens when the copy has ended, and the keys typed meanwhile are the app's after it.
#[test]
fn i1509_an_editor_that_waited_opens_after_the_copy_and_no_key_is_lost() {
    let home = support::scratch("i1509-unseen-editor");
    let ran = home.join("ran");
    let editor =
        support::script::shell_command(&home.join("editor"), &format!(": > '{}'\n", ran.display()));
    play(
        "i1509_an_editor_that_waited_opens_after_the_copy_and_no_key_is_lost",
        &[("VISUAL", &editor)],
        vec![],
        run,
        |desk| async move {
            desk.typed("idraft").await;
            desk.hold_the_terminal().await;
            desk.press(ctrl('g')).await;
            desk.typed("xyz").await;
            desk.free_the_terminal().await;
            desk.until("the keys behind the editor", || {
                desk.words().contains("draftxyz")
            })
            .await;
        },
    );
    // The second process has no VISUAL of its own and leaves before this line.
    if std::env::var_os(DIR).is_none() {
        assert!(ran.exists(), "the editor did not open");
    }
}

/// Point 3: the previews that two keys open and confirm on the run screen stand under the same rule.
#[test]
fn i1509_the_second_c_cancels_only_a_run_whose_question_was_seen() {
    play(
        "i1509_the_second_c_cancels_only_a_run_whose_question_was_seen",
        &[],
        vec![],
        run,
        |desk| async move {
            let call = format!("POST /v1/runs/{RUN}/cancel");
            ask_and_answer(desk, ch('c'), ch('c'), "press c again to cancel run", &call).await;
        },
    );
}

#[test]
fn i1509_the_second_r_resumes_only_what_was_seen() {
    play(
        "i1509_the_second_r_resumes_only_what_was_seen",
        &[],
        vec![],
        run,
        |desk| async move {
            let words = "press R again to resume every paused and stalled run";
            ask_and_answer(desk, ch('R'), ch('R'), words, "GET /v1/runs").await;
        },
    );
}

/// The question of `R` on the Runs screen, which Enter answers too.
#[test]
fn i1509_enter_answers_the_question_of_the_runs_screen_only_once_it_was_seen() {
    play(
        "i1509_enter_answers_the_question_of_the_runs_screen_only_once_it_was_seen",
        &[],
        vec![],
        runs_with_a_paused_run,
        |desk| async move {
            let call = "GET /v1/runs";
            ask_and_answer(desk, ch('R'), key(KeyCode::Enter), "Resume 1 run", call).await;
        },
    );
}

/// The preview of `/tag`, which stands in the panel and not in the box of the commands.
#[test]
fn i1509_enter_changes_tags_only_after_the_change_was_seen() {
    play(
        "i1509_enter_changes_tags_only_after_the_change_was_seen",
        &[],
        vec![],
        run,
        |desk| async move {
            desk.typed("i/tag nightly").await;
            let (open, answer) = (key(KeyCode::Enter), key(KeyCode::Enter));
            ask_and_answer(
                desk,
                open,
                answer,
                "Change the tags of run",
                "POST /v1/tags/edit",
            )
            .await;
        },
    );
}

/// `r` on a blocked run offers to start it again, and the second `r` starts a billable run.
#[test]
fn i1509_the_second_r_retries_a_blocked_run_only_after_the_offer_was_seen() {
    play(
        "i1509_the_second_r_retries_a_blocked_run_only_after_the_offer_was_seen",
        &[],
        vec![],
        blocked_run,
        |desk| async move {
            let call = "GET /v1/runs";
            ask_and_answer(desk, ch('r'), ch('r'), "Retry blocked run?", call).await;
        },
    );
}

/// `f f` has no 0.3 s, but the second `f` still answers only a question that was on the screen.
#[test]
fn i1509_the_second_f_finishes_a_run_only_after_the_question_was_seen() {
    play(
        "i1509_the_second_f_finishes_a_run_only_after_the_question_was_seen",
        &[],
        vec![],
        run_that_asks,
        |desk| async move {
            let call = format!("POST /v1/runs/{RUN}/input");
            desk.hold_the_terminal().await;
            desk.press(ch('f')).await;
            desk.pass(900).await;
            desk.press(ch('f')).await;
            assert_eq!(
                desk.calls(&call),
                0,
                "f finished a run before its question was drawn"
            );
            desk.free_the_terminal().await;
            desk.sees("press f again to finish run");
            desk.pass(50).await;
            desk.press(ch('f')).await;
            assert_eq!(desk.calls(&call), 1, "{:?}", desk.stage.calls);
        },
    );
}

/// Ctrl-C passes while a question waits, and on the run screen it does not take the question of `c` away when text is unsent: the `c` that
/// comes next answers nothing.
#[test]
fn i1509_a_ctrl_c_opens_no_way_to_confirm_what_was_not_seen() {
    play(
        "i1509_a_ctrl_c_opens_no_way_to_confirm_what_was_not_seen",
        &[],
        vec![],
        run,
        |desk| async move {
            let call = format!("POST /v1/runs/{RUN}/cancel");
            desk.typed("iunsent").await;
            desk.press(key(KeyCode::Esc)).await;
            desk.pass(400).await;
            desk.hold_the_terminal().await;
            desk.press(ch('c')).await;
            desk.pass(900).await;
            desk.read(ctrl('c')).await;
            desk.pass(10).await;
            desk.press(ch('c')).await;
            desk.pass(900).await;
            desk.press(ch('c')).await;
            assert_eq!(
                desk.calls(&call),
                0,
                "c confirmed a question that was not drawn"
            );
            desk.free_the_terminal().await;
            desk.sees("press c again to cancel run");
        },
    );
}

// ---- every question is under the rule --------------------------------------------------------------------------------------------------------

mod every_question {
    //! The event loop learns of a question from [`App::take_flush`]. Each place that puts one up says so, whatever key or answer opened it.
    use crate::{chatfx, tagsfx};
    use chatfx::*;
    use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
    use ham::tui::ext::Done;
    use ham::tui::{App, DirectSettings, Effect, HelpAnswer, Msg, Screen, SharingAsk, settings};
    use serde_json::{Value, json};

    fn record() -> Value {
        let path = concat!(
            env!("CARGO_MANIFEST_DIR"),
            "/../ham-core/tests/fixtures/capability/first-engine.json"
        );
        serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap()
    }

    #[track_caller]
    fn asked(app: &mut App, words: &str) {
        let text = screen(app, 140, 40);
        assert!(text.contains(words), "no {words:?}: {text}");
        assert!(
            app.take_flush(),
            "the loop is not told of the question {words:?}"
        );
        assert!(!app.take_flush(), "it is told once");
    }

    fn working() -> App {
        let mut events = base_events();
        events.push(capability_event(4, record()));
        ready(events)
    }

    #[test]
    fn i1509_an_interrupt_is_a_question() {
        let (mut app, mut clock) = (working(), Clock::new());
        send(&mut app, &mut clock, "/now stop the sleep");
        asked(&mut app, "Interrupt");
    }

    #[test]
    fn i1509_the_second_sending_of_a_held_message_is_a_question() {
        let (mut app, mut clock) = (working(), Clock::new());
        let message = json!({"messageId": "01M5A2R7K3C9XJ4D8E6FM00001", "seq": 1, "mode": "next", "state": "held",
            "text": "held text", "epoch": "s-1", "epochNo": 1,
            "acceptedAt": "2026-10-16T08:15:10Z", "updatedAt": "2026-10-16T08:15:10Z"});
        let page = json!({"runId": RUN, "messages": [message], "admission": "open", "epoch": "s-3", "epochNo": 3,
            "watermark": 9});
        app.update(Msg::Ext(Done::Messages {
            run_id: RUN.into(),
            result: Ok(serde_json::from_value(page).unwrap()),
        }));
        press(&mut app, &mut clock, KeyCode::Esc, 50);
        press(&mut app, &mut clock, KeyCode::Char('x'), 400);
        asked(&mut app, "Send this message again?");
    }

    #[test]
    fn i1509_a_follow_up_is_a_question_and_so_is_the_one_that_is_going() {
        let mut events = finished_events();
        events.push(capability_event(6, record()));
        let (mut app, mut clock) = (ready(events), Clock::new());
        send(&mut app, &mut clock, "now add the docs");
        asked(&mut app, "new billable run");
        enter(&mut app, &mut clock, 400);
        app.update(Msg::Ext(Done::FollowUpFound {
            run_id: RUN.into(),
            result: Ok(Some((
                "01K6A0000000000000000000R2".into(),
                harness_protocol::goal::GoalStatus::Active,
            ))),
        }));
        asked(&mut app, "Enter opens it");
    }

    #[test]
    fn i1509_a_follow_up_that_could_not_be_looked_for_is_a_question() {
        let mut events = finished_events();
        events.push(capability_event(6, record()));
        let (mut app, mut clock) = (ready(events), Clock::new());
        send(&mut app, &mut clock, "now add the docs");
        app.take_flush();
        enter(&mut app, &mut clock, 400);
        app.update(Msg::Ext(Done::FollowUpFound {
            run_id: RUN.into(),
            result: Err("no answer".into()),
        }));
        asked(&mut app, "Enter starts it anyway");
    }

    #[test]
    fn i1509_the_removal_of_a_tag_is_a_question() {
        let (mut app, _) = tagsfx::small();
        tagsfx::ch(&mut app, 't');
        tagsfx::ch(&mut app, 'd');
        asked(&mut app, "? y/n");
    }

    #[test]
    fn i1509_the_argument_a_command_lacks_is_a_question() {
        let (mut app, mut clock) = (working(), Clock::new());
        send(&mut app, &mut clock, "/push");
        asked(&mut app, "git");
    }

    fn form() -> App {
        let mut app = App::new_direct("n".into(), None, DirectSettings::default());
        app.handle_key(key(KeyCode::Char('n')));
        assert_eq!(app.screen(), Screen::Composer);
        app.handle_paste("fix the login test, it fails now and then".to_string());
        app
    }

    pub(super) fn review(app: &mut App) {
        let words = ["--prompt", "build x", "--s3-only", "--no-rules", "--direct"];
        let ham_core::command::Command::StartDirect(args) =
            ham_core::command::parse(&words).unwrap().command
        else {
            panic!("not a start");
        };
        app.update(Msg::SharingAsk(Box::new(SharingAsk {
            args,
            nonce: "n-0".into(),
            backend: None,
            model: "A Model".into(),
            id: "a.model".into(),
            question: "A Model needs AWS data review.".into(),
            shown: ham_core::sharing::Shown {
                region: "us-east-1".into(),
                account: None,
                plan: ham_core::sharing::Plan::Keep {
                    mode: "aws_review".into(),
                },
            },
        })));
    }

    #[test]
    fn i1509_aws_data_review_is_a_question() {
        let mut app = form();
        review(&mut app);
        asked(&mut app, "needs AWS data review");
    }

    /// The Runs screen; the question about AWS data review came after the person had left the form, so it stands there and nobody saw it.
    pub(super) fn review_behind_the_runs() -> App {
        let mut app = form();
        app.handle_key(key(KeyCode::Esc));
        assert_eq!(app.screen(), Screen::Runs);
        let rows = serde_json::from_value(json!([super::paused_row()])).unwrap();
        app.update(Msg::Runs(Ok(rows)));
        review(&mut app);
        app
    }

    /// The result of a command that ran before takes the panel in which a question stands: the question is gone from the screen, so the next
    /// key asks it again and answers nothing.
    #[test]
    fn i1509_a_question_that_a_result_covered_is_asked_again() {
        let result = || Msg::CommandDone {
            argv: vec!["runs".into()],
            out: ham::tui::handoff::failed("the result of a command\n".into()),
        };
        #[track_caller]
        fn covered(app: &mut App, clock: &mut Clock, result: Msg, words: &str) {
            assert!(screen(app, 140, 40).contains(words));
            app.update(result);
            assert!(!screen(app, 140, 40).contains(words));
            app.take_flush();
            let effects = enter(app, clock, 900);
            assert!(jobs(&effects).is_empty(), "{words}: {effects:?}");
            assert!(
                !effects.iter().any(|e| matches!(e, Effect::EditTags { .. })),
                "{words}: {effects:?}"
            );
            assert!(
                screen(app, 140, 40).contains(words),
                "{}",
                screen(app, 140, 40)
            );
            assert!(app.take_flush(), "{words}: the loop is not told");
        }
        let (mut app, mut clock) = (working(), Clock::new());
        send(&mut app, &mut clock, "/now stop the sleep");
        covered(&mut app, &mut clock, result(), "Interrupt Cline?");

        let (mut app, mut clock) = (working(), Clock::new());
        send(&mut app, &mut clock, "/tag nightly");
        covered(&mut app, &mut clock, result(), "Change the tags of run");

        let mut events = finished_events();
        events.push(capability_event(6, record()));
        let (mut app, mut clock) = (ready(events), Clock::new());
        send(&mut app, &mut clock, "now add the docs");
        covered(
            &mut app,
            &mut clock,
            result(),
            "This starts a new billable run",
        );
    }

    /// Two questions share the panel: the later one takes it, and Enter never answers the one that is gone from the screen.
    #[test]
    fn i1509_a_follow_up_over_a_tag_question_answers_no_tag_question() {
        let tag_edits = |effects: &[Effect]| {
            let edits = |e: &&Effect| matches!(e, Effect::EditTags { .. });
            effects.iter().filter(edits).count()
        };
        let mut events = finished_events();
        events.push(capability_event(6, record()));
        let (mut app, mut clock) = (ready(events), Clock::new());
        send(&mut app, &mut clock, "now add the docs");
        enter(&mut app, &mut clock, 400);
        let at = clock.after(400);
        app.handle_key_at(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL), at);
        send(&mut app, &mut clock, "/tag nightly");
        assert!(screen(&app, 140, 40).contains("Change the tags of run"));
        // The look for a follow-up that is going answers only now.
        app.update(Msg::Ext(Done::FollowUpFound {
            run_id: RUN.into(),
            result: Ok(Some((
                "01K6A0000000000000000000R2".into(),
                harness_protocol::goal::GoalStatus::Active,
            ))),
        }));
        let text = screen(&app, 140, 40);
        assert!(text.contains("Enter opens it"), "{text}");
        assert!(!text.contains("Change the tags of run"), "{text}");
        let effects = enter(&mut app, &mut clock, 900);
        assert_eq!(tag_edits(&effects), 0, "{effects:?}");
    }

    /// A follow-up that gave way to another question starts nothing when its look ends: the box holds other words by then.
    #[test]
    fn i1509_a_follow_up_that_gave_way_starts_no_run() {
        let mut events = finished_events();
        events.push(capability_event(6, record()));
        let (mut app, mut clock) = (ready(events), Clock::new());
        send(&mut app, &mut clock, "now add the docs");
        enter(&mut app, &mut clock, 400);
        let at = clock.after(400);
        app.handle_key_at(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL), at);
        send(&mut app, &mut clock, "/tag nightly");
        let effects = app.update(Msg::Ext(Done::FollowUpFound {
            run_id: RUN.into(),
            result: Ok(None),
        }));
        assert!(jobs(&effects).is_empty(), "{effects:?}");
        let text = screen(&app, 140, 40);
        assert!(text.contains("Change the tags of run"), "{text}");
    }

    /// Issue 1519: the delivered commit joins the panel of a follow-up, and so does the line about changed settings: what Enter confirms is new to
    /// the person. An answer that changes no word of the panel asks nothing new.
    #[test]
    fn i1519_a_follow_up_that_says_something_new_is_a_new_question() {
        let mut events = finished_events();
        events.push(capability_event(6, record()));
        let (mut app, mut clock) = (ready(events), Clock::new());
        send(&mut app, &mut clock, "now add the docs");
        asked(&mut app, "new billable run");
        app.update(Msg::Ext(Done::EngineSettings { result: Ok(None) }));
        assert!(!app.take_flush(), "the panel says what it said");
        let sha = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
        let head = json!({"runId": RUN, "headSha": sha, "runStatus": "complete"});
        app.update(Msg::Ext(Done::Head {
            run_id: RUN.into(),
            result: Ok(serde_json::from_value(head).unwrap()),
        }));
        asked(&mut app, &format!("from commit {} of run", &sha[..7]));
    }

    /// Issue 1519: Enter was pressed before the commit was known, and the commit comes while the app looks for a follow-up that is going. That Enter
    /// confirmed other words, so nothing starts, and the next one confirms what the panel says now.
    #[test]
    fn i1519_a_commit_that_comes_after_the_enter_is_confirmed_again() {
        let mut events = finished_events();
        events.push(capability_event(6, record()));
        let (mut app, mut clock) = (ready(events), Clock::new());
        send(&mut app, &mut clock, "now add the docs");
        let looks = |e: &[Effect]| format!("{e:?}").contains("FindFollowUp");
        assert!(looks(&enter(&mut app, &mut clock, 400)), "TRIGGER ABSENT");
        let sha = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
        let head = json!({"runId": RUN, "headSha": sha, "runStatus": "complete"});
        app.update(Msg::Ext(Done::Head {
            run_id: RUN.into(),
            result: Ok(serde_json::from_value(head).unwrap()),
        }));
        let none = || {
            Msg::Ext(Done::FollowUpFound {
                run_id: RUN.into(),
                result: Ok(None),
            })
        };
        let effects = app.update(none());
        assert!(effects.is_empty(), "it started: {effects:?}");
        let text = screen(&app, 140, 40);
        assert!(text.contains("press Enter again"), "{text}");
        assert!(looks(&enter(&mut app, &mut clock, 400)));
        let effects = format!("{:?}", app.update(none()));
        assert!(
            effects.contains("StartFollowUp") && effects.contains(sha),
            "{effects}"
        );
    }

    /// The answer about the engine's settings redraws the follow-up only while the follow-up is the question on the screen.
    #[test]
    fn i1509_a_late_answer_for_a_follow_up_leaves_the_tag_question() {
        let mut events = finished_events();
        events.push(capability_event(6, record()));
        let (mut app, mut clock) = (ready(events), Clock::new());
        send(&mut app, &mut clock, "now add the docs");
        let at = clock.after(400);
        app.handle_key_at(KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL), at);
        send(&mut app, &mut clock, "/tag nightly");
        app.update(Msg::Ext(Done::EngineSettings { result: Ok(None) }));
        let text = screen(&app, 140, 40);
        assert!(text.contains("Change the tags of run"), "{text}");
    }

    /// The form with the suggestion of the helper on it.
    pub(super) fn suggested() -> App {
        let mut app = form();
        app.set_prompt_help(true);
        app.handle_key(key(KeyCode::Tab));
        app.handle_key(key(KeyCode::Right));
        app.handle_key(key(KeyCode::Right));
        let effects = app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
        let [Effect::PromptHelp { id, .. }] = effects.as_slice() else {
            panic!("{effects:?}");
        };
        let id = *id;
        asked(&mut app, "Asking the helper");
        app.update(Msg::PromptHelp {
            id,
            answer: HelpAnswer::Suggestion("Find out why the login test fails.".into()),
        });
        app
    }

    #[test]
    fn i1509_a_suggested_prompt_is_a_question() {
        asked(&mut suggested(), "Find out why the login test fails.");
    }

    #[test]
    fn i1509_a_write_of_the_settings_screen_is_a_question() {
        let dir = crate::support::scratch("i1509-settings");
        let env = |k: &str| (k == "XDG_CONFIG_HOME").then(|| dir.display().to_string());
        let mut app = App::new_direct("n".into(), None, DirectSettings::default());
        app.handle_key(key(KeyCode::Char('s')));
        app.update(Msg::Settings(settings::perform(&env, settings::Job::Load)));
        for _ in 0..200 {
            if screen(&app, 140, 40).contains("\u{25b6} Goal loop") {
                break;
            }
            app.handle_key(key(KeyCode::Down));
        }
        app.handle_key(key(KeyCode::Enter));
        asked(&mut app, "This adds the first table to config.toml");
    }
}

/// The questions of `f` and of `R` stand on the row of the notices. When the notice of a copy that has just ended takes that row, the question is
/// gone from the screen: the next key asks it again and answers nothing.
#[test]
fn i1509_a_question_that_a_notice_replaced_is_asked_again() {
    let late = || Instant::now() + Duration::from_secs(5);
    let copied = || Msg::Copied(Ok("Copied 1 MiB with OSC 52.".into()));
    let f = KeyEvent::new(KeyCode::Char('f'), KeyModifiers::NONE);
    let mut app = run_that_asks();
    assert!(app.handle_key_at(f, late()).is_empty());
    app.update(copied());
    let screen = chat_support::screen(&app);
    assert!(!screen.contains("press f again"), "{screen}");
    let effects = app.handle_key_at(f, late() + Duration::from_secs(1));
    assert!(effects.is_empty(), "f finished the run: {effects:?}");
    let screen = chat_support::screen(&app);
    assert!(screen.contains("press f again to finish run"), "{screen}");
    let effects = app.handle_key_at(f, late() + Duration::from_secs(2));
    assert!(
        matches!(effects[..], [Effect::Answer { .. }]),
        "{effects:?}"
    );

    let resume = KeyEvent::new(KeyCode::Char('R'), KeyModifiers::SHIFT);
    let mut app = runs_with_a_paused_run();
    assert!(app.handle_key_at(resume, late()).is_empty());
    app.update(copied());
    let screen = chat_support::screen(&app);
    assert!(!screen.contains("Resume 1 run"), "{screen}");
    let effects = app.handle_key_at(resume, late() + Duration::from_secs(1));
    assert!(effects.is_empty(), "R started a run: {effects:?}");
    let screen = chat_support::screen(&app);
    assert!(screen.contains("Resume 1 run"), "{screen}");
    let effects = app.handle_key_at(resume, late() + Duration::from_secs(2));
    assert!(matches!(effects[..], [Effect::Ext(_)]), "{effects:?}");
}

/// A question that comes on the screen again because the person came back to its screen is as new as one that was just asked.
#[test]
fn i1509_a_question_the_person_comes_back_to_is_answered_only_once_it_is_drawn() {
    play(
        "i1509_a_question_the_person_comes_back_to_is_answered_only_once_it_is_drawn",
        &[],
        vec![],
        every_question::review_behind_the_runs,
        |desk| async move {
            let made = || desk.stage.calls.lock().unwrap().len();
            desk.pass(400).await;
            desk.hold_the_terminal().await;
            let before = made();
            desk.press(ch('n')).await;
            desk.pass(900).await;
            desk.press(ch('y')).await;
            assert_eq!(made(), before, "y agreed: {:?}", desk.stage.calls);
            desk.free_the_terminal().await;
            desk.sees("needs AWS data review");
            desk.pass(400).await;
            desk.press(ch('y')).await;
            assert!(made() > before, "{:?}", desk.stage.calls);
        },
    );
}

/// A question that waits on another screen decides nothing here: the paste is judged by the question that is open on this one.
#[test]
fn i1509_a_paste_goes_to_no_form_behind_the_screen() {
    play(
        "i1509_a_paste_goes_to_no_form_behind_the_screen",
        &[],
        vec![],
        every_question::review_behind_the_runs,
        |desk| async move {
            desk.hold_the_terminal().await;
            desk.press(ch('R')).await;
            desk.read(Event::Paste("some pasted text".into())).await;
            desk.free_the_terminal().await;
            desk.sees("Resume 1 run");
            desk.sees("paste ignored");
        },
    );
}

/// Ctrl-G and Esc are both queued when the loop gets to them: the Esc that is read already gives the editor up like one that comes later.
#[test]
fn i1509_an_esc_that_is_queued_already_gives_the_editor_up() {
    play(
        "i1509_an_esc_that_is_queued_already_gives_the_editor_up",
        &[("VISUAL", "true")],
        vec![],
        run,
        |desk| async move {
            desk.typed("idraft").await;
            desk.hold_the_terminal().await;
            let now = tokio::time::Instant::now().into_std();
            desk.keys.send((ctrl('g'), now)).unwrap();
            let later = now + Duration::from_millis(60);
            desk.keys.send((key(KeyCode::Esc), later)).unwrap();
            desk.settle().await;
            desk.free_the_terminal().await;
            desk.sees("the editor was not opened");
        },
    );
}

/// The word about it comes with the next frame, also when nothing else asks for one: no tick of the timer comes here.
#[test]
fn i1509_an_editor_that_was_given_up_is_named_at_once() {
    play(
        "i1509_an_editor_that_was_given_up_is_named_at_once",
        &[("VISUAL", "true")],
        vec![],
        run,
        |desk| async move {
            desk.typed("idraft").await;
            // Held and drawn; the copy takes the terminal inside the 30 ms of the key.
            desk.read(ctrl('g')).await;
            desk.hold_the_terminal().await;
            desk.pass(10).await;
            desk.read(key(KeyCode::Esc)).await;
            desk.free_the_terminal().await;
            desk.sees("the editor was not opened");
        },
    );
}

/// The warning about unsent text is a question too: a second `q` typed before it was drawn does not throw the text away. A second
/// Ctrl-C does, so a terminal that takes nothing keeps nobody in the app.
#[test]
fn i1509_a_second_q_loses_unsent_text_only_after_the_warning_was_seen() {
    play(
        "i1509_a_second_q_loses_unsent_text_only_after_the_warning_was_seen",
        &[],
        vec![],
        run,
        |desk| async move {
            desk.typed("iunsent").await;
            desk.press(key(KeyCode::Esc)).await;
            desk.pass(400).await;
            desk.hold_the_terminal().await;
            desk.press(ch('q')).await;
            desk.pass(900).await;
            // The app that ends fails the test.
            desk.press(ch('q')).await;
            desk.free_the_terminal().await;
            desk.sees("unsent text is lost when ham ends");
        },
    );
}

/// The tag explorer's question has no 0.3 s: a `y` typed before it was drawn still removes nothing.
#[test]
fn i1509_a_y_removes_a_tag_only_after_the_question_was_seen() {
    play(
        "i1509_a_y_removes_a_tag_only_after_the_question_was_seen",
        &[],
        vec![],
        || crate::tagsfx::small().0,
        |desk| async move {
            desk.press(ch('t')).await;
            desk.hold_the_terminal().await;
            desk.press(ch('d')).await;
            desk.pass(900).await;
            desk.press(ch('y')).await;
            desk.read(Event::Paste("y".into())).await;
            assert_eq!(desk.calls("POST /v1/tags/edit"), 0);
            desk.free_the_terminal().await;
            desk.sees("? y/n");
            desk.sees("paste ignored");
            desk.pass(400).await;
            desk.press(ch('y')).await;
            assert_eq!(desk.calls("POST /v1/tags/edit"), 1);
        },
    );
}

/// What the preview of `c` says of a press that came too soon after its frame, when that frame came long after the first `c`.
const SOON_ON_SCREEN: &str = "too soon: a second c counts once this question has been on the screen for 0.3 s; press c again";

/// The same words for a press right after a late frame.
#[test]
fn i1509_a_hotkey_right_after_a_late_question_is_told_the_true_reason() {
    play(
        "i1509_a_hotkey_right_after_a_late_question_is_told_the_true_reason",
        &[],
        vec![],
        run,
        |desk| async move {
            desk.hold_the_terminal().await;
            desk.press(ch('c')).await;
            desk.pass(900).await;
            desk.free_the_terminal().await;
            desk.pass(100).await;
            desk.press(ch('c')).await;
            desk.sees(SOON_ON_SCREEN);
            assert!(!desk.words().contains("of the first"), "{}", desk.screen());
        },
    );
}

/// A hotkey that comes again before its preview was drawn is ignored, and the preview says why with words that are true for it.
#[test]
fn i1509_a_hotkey_pressed_before_its_question_was_drawn_is_told_so() {
    play(
        "i1509_a_hotkey_pressed_before_its_question_was_drawn_is_told_so",
        &[],
        vec![],
        run,
        |desk| async move {
            desk.hold_the_terminal().await;
            desk.press(ch('c')).await;
            desk.pass(900).await;
            desk.press(ch('c')).await;
            desk.free_the_terminal().await;
            desk.sees(SOON_ON_SCREEN);
            assert!(!desk.words().contains("of the first"), "{}", desk.screen());
        },
    );
}

/// A command that needs the terminal waits for the copy like the editor, and Esc gives it up with a word.
#[test]
fn i1509_esc_gives_up_a_command_that_waits_for_a_copy() {
    play(
        "i1509_esc_gives_up_a_command_that_waits_for_a_copy",
        &[("VISUAL", "true")],
        vec![],
        run,
        |desk| async move {
            desk.typed("i/rules edit").await;
            desk.press(key(KeyCode::Enter)).await;
            desk.pass(400).await;
            desk.sees("Press Enter to run it");
            desk.hold_the_terminal().await;
            desk.press(key(KeyCode::Enter)).await;
            desk.press(key(KeyCode::Esc)).await;
            desk.free_the_terminal().await;
            desk.sees("the command did not run");
        },
    );
}

/// What stays: the warning about unsent text is counted where each screen says it, so the second request quits on every one of them.
#[test]
fn i1509_the_second_quit_request_quits_on_every_screen() {
    type Go = fn(&mut App);
    let screens: [(&str, Go); 8] = [
        ("the run", |_| {}),
        ("the Artifacts screen", |app| {
            app.handle_key(KeyEvent::new(KeyCode::Char('a'), KeyModifiers::NONE));
        }),
        ("the Models screen", |app| {
            app.update(pages(vec![question()]));
            app.handle_key(KeyEvent::new(KeyCode::Char('m'), KeyModifiers::NONE));
        }),
        ("the answer screen", |app| {
            app.update(pages(vec![question()]));
            app.handle_key(KeyEvent::new(KeyCode::Char('p'), KeyModifiers::NONE));
            assert_eq!(app.screen(), ham::tui::Screen::Reply);
        }),
        ("the Runs screen", |app| {
            app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
        }),
        ("the tag explorer", |app| {
            app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
            app.handle_key(KeyEvent::new(KeyCode::Char('t'), KeyModifiers::NONE));
        }),
        ("the New run form", |app| {
            app.handle_key(KeyEvent::new(KeyCode::Char('n'), KeyModifiers::NONE));
        }),
        ("the Settings screen", |app| {
            app.handle_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::NONE));
            app.handle_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::NONE));
        }),
    ];
    for (name, go) in screens {
        let (mut app, mut clock) = chat_support::ready();
        chat_support::type_text(&mut app, &mut clock, "unsent");
        app.handle_key(KeyEvent::new(KeyCode::Esc, KeyModifiers::NONE));
        go(&mut app);
        let ctrl_c = KeyEvent::new(KeyCode::Char('c'), KeyModifiers::CONTROL);
        let first = app.handle_key(ctrl_c);
        assert!(!first.contains(&Effect::Quit), "{name}: {first:?}");
        assert_eq!(app.handle_key(ctrl_c), vec![Effect::Quit], "{name}");
    }
}

/// The word about an early paste must not take the place of the warning about unsent text and leave the next `q` armed.
#[test]
fn i1509_a_paste_over_the_unsent_warning_arms_no_quit() {
    play(
        "i1509_a_paste_over_the_unsent_warning_arms_no_quit",
        &[],
        vec![],
        run,
        |desk| async move {
            desk.typed("iunsent").await;
            desk.press(key(KeyCode::Esc)).await;
            desk.pass(400).await;
            desk.hold_the_terminal().await;
            desk.press(ch('q')).await;
            desk.read(Event::Paste("some pasted text".into())).await;
            desk.free_the_terminal().await;
            desk.sees("paste ignored");
            desk.pass(900).await;
            // The app that ends fails the test.
            desk.press(ch('q')).await;
            desk.sees("unsent text is lost when ham ends");
        },
    );
}

/// Another notice took the row of the warning before a frame showed it: the next `q` warns again.
#[test]
fn i1509_an_unsent_warning_that_a_notice_replaced_is_given_again() {
    let (mut app, mut clock) = chat_support::ready();
    chat_support::type_text(&mut app, &mut clock, "unsent");
    chat_support::press(&mut app, &mut clock, KeyCode::Esc, 400);
    assert!(chat_support::press(&mut app, &mut clock, KeyCode::Char('q'), 400).is_empty());
    app.update(Msg::Copied(Ok("Copied 1 MiB with OSC 52.".into())));
    let effects = chat_support::press(&mut app, &mut clock, KeyCode::Char('q'), 400);
    assert!(effects.is_empty(), "q lost the text: {effects:?}");
    let screen = chat_support::screen(&app);
    assert!(screen.contains("unsent text is lost"), "{screen}");
    let effects = chat_support::press(&mut app, &mut clock, KeyCode::Char('q'), 400);
    assert_eq!(effects, vec![Effect::Quit]);
}
