//! Issue 1509: nothing writes into a frame of the terminal app. `/copy`, the notification, the bell and `/mouse` write to the terminal from
//! other threads than the one that draws, and one cursor move of a frame reaches standard output in several writes, so a piece that lands
//! between them breaks the move (`57;2H` on the screen) and can spoil the clipboard text.
//!
//! Each test starts this test program again with a real pseudo-terminal as its standard input and output; that second process runs
//! `ham::tui::run` and the writers through `ham::tui::perform`, the call the event loop makes. The test types, reads, or stops reading (a slow
//! terminal), and judges the bytes in the order the terminal got them. Nothing leaves the process: the plane is a stand-in that notes each call.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;
#[allow(unused_imports)]
use crate::support;

use chat_support::{RUN, detail, env, pages, question, start_events};
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use ham::api::Api;
use ham::http::{ControlPlane, Response, TransportError};
use ham::tui::copy::prepare_within;
use ham::tui::session::Modes;
use ham::tui::{App, DirectSettings, Effect, perform};
use ham_core::alert::Alert;
use harness_protocol::api::v1::EventsPage;
use harness_protocol::envelope::EventType;
use rustix::fs::{Mode, OFlags};
use rustix::pty::{OpenptFlags, grantpt, openpt, ptsname, unlockpt};
use rustix::termios::{LocalModes, Winsize, tcgetattr, tcsetwinsize};
use std::fs::File;
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The folder of the scenario, in the environment of the second process only.
const DIR: &str = "I1509_DIR";
/// The longest wait for one thing a test waits for.
const WAIT: Duration = Duration::from_secs(60);
/// The terminal reports that its window has focus again: the app clears the screen and writes every cell.
const FOCUS: &[u8] = b"\x1b[I";
/// The commit a finished run delivered, for the panel of a follow-up.
const HEAD: &str = "4b825dc642cb6eb9a060e54bf8d69288fbee4904";
/// The last words of the preview of `/cancel`.
const PREVIEW: &str = "Press Enter to run it";
const CLEAR: &[u8] = b"\x1b[2J";
/// The text of the small copies and the bytes `/copy` writes for it.
const SMALL: &str = "copied text of issue 1509";
const SMALL_BYTES: &[u8] = b"\x1b]52;c;Y29waWVkIHRleHQgb2YgaXNzdWUgMTUwOQ==\x07";
const NOTIFY_BYTES: &[u8] = b"\x1b]9;ham: Cline needs you (run 01K6A000)\x07";
const MOUSE_ON: &[u8] = b"\x1b[?1000h\x1b[?1002h\x1b[?1006h";
const MOUSE_OFF: &[u8] = b"\x1b[?1006l\x1b[?1002l\x1b[?1000l";

// ---- the second process: the app on the terminal -----------------------------------------------------------------------------------

/// A plane that notes each call in `calls` and never answers it, but for the read of the run, which `ham cancel` makes first (a 404), and the
/// reads of its events, which bring a question once the file `question` is there.
struct Noted(PathBuf);

impl ControlPlane for Noted {
    async fn call(
        &self,
        method: &str,
        path: &str,
        _headers: &[(String, String)],
        _body: Vec<u8>,
    ) -> Result<Response, TransportError> {
        let mut log = File::options()
            .create(true)
            .append(true)
            .open(self.0.join("calls"))
            .unwrap();
        log.write_all(format!("{method} {path}\n").as_bytes())
            .unwrap();
        if path == format!("/v1/runs/{RUN}") {
            return Ok(Response {
                status: 404,
                ..Response::default()
            });
        }
        // The delivered head of a finished run comes once the file `head` is there.
        if let Some(run) = path
            .strip_prefix("/v1/runs/")
            .and_then(|p| p.strip_suffix("/head"))
        {
            until_file(&self.0.join("head")).await;
            let body = serde_json::json!({"runId": run, "headSha": HEAD, "runStatus": "complete"});
            return Ok(Response {
                status: 200,
                body: serde_json::to_vec(&body).unwrap(),
                ..Response::default()
            });
        }
        if path.contains("/events?shard=") {
            until_file(&self.0.join("question")).await;
            let q = question();
            let shard = harness_protocol::store::event_shard(q.authority, q.agent_id.as_deref());
            let mine = path.ends_with(&format!("shard={shard}"));
            let page = EventsPage {
                next_after: mine.then(|| q.event_id.clone()),
                events: if mine { vec![q] } else { vec![] },
            };
            return Ok(Response {
                status: 200,
                body: serde_json::to_vec(&page).unwrap(),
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

fn runs_app() -> App {
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    // The tag explorer (the key t) then asks the stage for the synonyms: a call that only a key makes.
    app.set_meaning_search(true);
    app
}

/// [`run_app`] with 200 steps in its conversation, the last ones on the screen.
fn long_app() -> App {
    let mut app = run_app();
    app.update(pages(
        (0..200)
            .map(|n| {
                env(
                    100 + n,
                    EventType::ToolSummary,
                    Some("direct"),
                    serde_json::json!({"toolCallId": format!("t{n}"), "title": format!("step {n:03}"),
                        "kind": "execute", "status": "completed"}),
                )
            })
            .collect(),
    ));
    app
}

/// A run on screen, in browse mode.
fn run_app() -> App {
    let mut app = runs_app();
    app.set_now(1_792_000_000);
    app.open_run(RUN);
    app.update(pages(start_events()));
    app.update(detail());
    app
}

fn copy(text: &str) -> Effect {
    Effect::Copy(prepare_within(text, usize::MAX / 8).unwrap())
}

fn notify() -> Effect {
    Effect::Notify(Alert {
        run_id: RUN.into(),
        bell: false,
        notify: true,
        tmux: false,
    })
}

/// The bytes of the large copy: far more than a terminal holds unread.
const BIG: usize = 1024 * 1024;

/// One large copy, made ready before the test makes the terminal slow, so that `copying` is the start of its write.
async fn big_copy(api: Api<Noted>, dir: PathBuf) {
    let effect = copy(&"x".repeat(BIG));
    std::fs::write(dir.join("ready"), "").unwrap();
    until_file(&dir.join("go")).await;
    std::fs::write(dir.join("copying"), "").unwrap();
    perform(&api, &dir, effect).await;
    std::fs::write(dir.join("copied"), "").unwrap();
}

async fn until_file(path: &Path) {
    while !path.exists() {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

/// The folder of the scenario when this process is the second one.
fn second() -> Option<PathBuf> {
    std::env::var_os(DIR).map(PathBuf::from)
}

/// Runs the app on this process's terminal with `beside` next to it, until the test ends it.
fn play<F, W>(dir: &Path, app: App, beside: F)
where
    F: FnOnce(Api<Noted>, PathBuf) -> W,
    W: Future<Output = ()> + Send + 'static,
{
    // The pseudo-terminal becomes this process's controlling terminal, as a shell's is.
    rustix::process::setsid().unwrap();
    rustix::process::ioctl_tiocsctty(std::io::stdin()).unwrap();
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(4)
        .enable_all()
        .build()
        .unwrap();
    let api = Api::new(Arc::new(Noted(dir.to_path_buf())));
    runtime.block_on(async {
        tokio::spawn(beside(api.clone(), dir.to_path_buf()));
        let ended = ham::tui::run(api, dir.to_path_buf(), app, vec![], Modes::tui(false))
            .await
            .map(|_| ());
        let words = ended
            .as_ref()
            .map_or_else(ToString::to_string, |()| "quit".into());
        std::fs::write(dir.join("ended"), words).unwrap();
        // A test that ends the app with a signal reads the words of that end in the file.
        if !dir.join("signal").exists() {
            ended.unwrap();
        }
        // `ham` ends a moment after the app; what still runs beside it has that moment here too.
        tokio::time::sleep(Duration::from_millis(100)).await;
    });
    runtime.shutdown_background();
}

// ---- the test's side: the terminal -------------------------------------------------------------------------------------------------

struct Glass {
    master: File,
    /// The path of the terminal the second process runs on.
    tty: std::ffi::CString,
    child: Child,
    seen: Arc<Mutex<Vec<u8>>>,
    reading: Arc<AtomicBool>,
    /// The reader stands still. It stops only behind the read it is in, which takes what comes next.
    parked: Arc<AtomicBool>,
    dir: support::Scratch,
}

impl Drop for Glass {
    fn drop(&mut self) {
        self.reading.store(true, Ordering::SeqCst);
        // A second process that is ending gets the time for it: one that is killed while it writes its counts spoils a coverage run.
        let ends = Instant::now() + Duration::from_secs(3);
        while matches!(self.child.try_wait(), Ok(None)) && Instant::now() < ends {
            std::thread::sleep(Duration::from_millis(5));
        }
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn find(bytes: &[u8], what: &[u8]) -> Option<usize> {
    bytes.windows(what.len()).position(|w| w == what)
}

fn count(bytes: &[u8], what: &[u8]) -> usize {
    bytes.windows(what.len()).filter(|w| *w == what).count()
}

/// The bytes as a person can read them in a failure, cut to the last 1,500.
fn shown(bytes: &[u8]) -> String {
    let from = bytes.len().saturating_sub(1_500);
    String::from_utf8_lossy(&bytes[from..])
        .escape_debug()
        .to_string()
}

impl Glass {
    /// This test again, as a second process on a pseudo-terminal of 100 columns and 30 rows, up to its first whole frame.
    fn start(test: &str, extra: &[(&str, &str)]) -> Self {
        let dir = support::scratch("i1509");
        let master = openpt(OpenptFlags::RDWR | OpenptFlags::NOCTTY).unwrap();
        grantpt(&master).unwrap();
        unlockpt(&master).unwrap();
        let name = ptsname(&master, Vec::new()).unwrap();
        let slave = File::from(
            rustix::fs::open(&name, OFlags::RDWR | OFlags::NOCTTY, Mode::empty()).unwrap(),
        );
        tcsetwinsize(
            &slave,
            Winsize {
                ws_row: 30,
                ws_col: 100,
                ws_xpixel: 0,
                ws_ypixel: 0,
            },
        )
        .unwrap();
        let mut cmd = Command::new(std::env::current_exe().unwrap());
        cmd.args(["--exact", &format!("i1509_frame_writers::{test}")])
            .args(["--nocapture", "--test-threads=1"])
            .env(DIR, &dir)
            .env("HOME", &dir)
            .env("TERM", "xterm-256color")
            // Over ssh the only way to the clipboard is the terminal's own sequence.
            .env("SSH_TTY", "yes")
            .env_remove("XDG_CONFIG_HOME")
            .stdin(Stdio::from(slave.try_clone().unwrap()))
            .stdout(Stdio::from(slave.try_clone().unwrap()))
            .stderr(Stdio::from(slave));
        for (k, v) in extra {
            cmd.env(k, v);
        }
        let child = cmd.spawn().unwrap();
        // The command holds the test's own ends of the terminal: with them gone the reads end when the second process does.
        drop(cmd);
        let master = File::from(master);
        let seen: Arc<Mutex<Vec<u8>>> = Arc::default();
        let reading = Arc::new(AtomicBool::new(true));
        let parked = Arc::new(AtomicBool::new(false));
        let (mut from, to, on, still) = (
            master.try_clone().unwrap(),
            Arc::clone(&seen),
            Arc::clone(&reading),
            Arc::clone(&parked),
        );
        std::thread::spawn(move || {
            let mut buf = [0u8; 16 * 1024];
            loop {
                while !on.load(Ordering::SeqCst) {
                    still.store(true, Ordering::SeqCst);
                    std::thread::sleep(Duration::from_millis(2));
                }
                still.store(false, Ordering::SeqCst);
                match from.read(&mut buf) {
                    Ok(n) if n > 0 => to.lock().unwrap().extend_from_slice(&buf[..n]),
                    _ => return,
                }
            }
        });
        let glass = Self {
            master,
            tty: name,
            child,
            seen,
            reading,
            parked,
            dir,
        };
        glass.wait("the first frame", |b| {
            find(b, b"\x1b[?1049h").is_some_and(|at| find(&b[at..], b"\x1b[?25").is_some())
        });
        glass
    }

    fn bytes(&self) -> Vec<u8> {
        self.seen.lock().unwrap().clone()
    }

    #[track_caller]
    fn wait(&self, what: &str, done: impl Fn(&[u8]) -> bool) -> Vec<u8> {
        let started = Instant::now();
        loop {
            let bytes = self.bytes();
            if done(&bytes) {
                return bytes;
            }
            assert!(
                started.elapsed() < WAIT,
                "no {what} after {WAIT:?}; the terminal got {}",
                shown(&bytes)
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }

    /// Whether `name` is in the scenario's folder within `limit`.
    fn file_within(&self, name: &str, limit: Duration) -> bool {
        let started = Instant::now();
        while !self.dir.join(name).exists() {
            if started.elapsed() >= limit {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }

    fn mark(&self, name: &str) {
        std::fs::write(self.dir.join(name), "").unwrap();
    }

    /// The calls the app made to the stage that hold `part`.
    fn calls(&self, part: &str) -> usize {
        std::fs::read_to_string(self.dir.join("calls"))
            .unwrap_or_default()
            .lines()
            .filter(|l| l.contains(part))
            .count()
    }

    fn calls_within(&self, part: &str, more_than: usize, limit: Duration) -> bool {
        let started = Instant::now();
        while self.calls(part) <= more_than {
            if started.elapsed() >= limit {
                return false;
            }
            std::thread::sleep(Duration::from_millis(5));
        }
        true
    }

    fn send(&mut self, bytes: &[u8]) {
        self.master.write_all(bytes).unwrap();
    }

    /// Keys at a person's pace.
    fn typed(&mut self, keys: &str) {
        for k in keys.bytes() {
            self.send(&[k]);
            std::thread::sleep(Duration::from_millis(80));
        }
    }

    /// Keys at a person's pace by the clock of the app too: each one is read before the next is sent, so a slow host makes no burst of them.
    fn typed_apart(&mut self, keys: &str) {
        for k in keys.bytes() {
            self.send(&[k]);
            self.taken();
            std::thread::sleep(Duration::from_millis(80));
        }
    }

    /// The terminal stops taking bytes and the large copy starts; a whole frame that is asked for then waits for it.
    fn slow_with_a_large_copy(&mut self) {
        assert!(self.file_within("ready", WAIT));
        self.read_on(false);
        self.mark("go");
        assert!(self.file_within("copying", WAIT));
        self.full();
        self.send(FOCUS);
        self.taken();
        assert!(!self.dir.join("copied").exists());
    }

    #[track_caller]
    fn until(&self, what: &str, mut ok: impl FnMut() -> bool) {
        let started = Instant::now();
        while !ok() {
            assert!(started.elapsed() < WAIT, "no {what} after {WAIT:?}");
            std::thread::sleep(Duration::from_millis(2));
        }
    }

    /// The terminal holds all it can hold unread: the writer that fills it, the large copy, has the terminal and waits.
    #[track_caller]
    fn full(&self) {
        self.until("full terminal", || self.is_full());
    }

    fn is_full(&self) -> bool {
        self.parked.load(Ordering::SeqCst)
            && rustix::io::ioctl_fionread(&self.master).unwrap() >= 4_095
    }

    /// Fills the terminal from outside until it takes nothing more; nobody of the second process holds it meanwhile.
    fn fill(&self) {
        let flags = OFlags::WRONLY | OFlags::NOCTTY | OFlags::NONBLOCK;
        let mut on = File::from(rustix::fs::open(&self.tty, flags, Mode::empty()).unwrap());
        // The kernel moves what was written to the reading side in its own time, which makes room again: full is when both sides are.
        self.until("full terminal", || {
            let there = self.is_full();
            while on.write(&[b' '; 512]).is_ok() {}
            while on.write(b" ").is_ok() {}
            there
        });
    }

    /// The terminal of the second process, opened for one question.
    fn slave(&self) -> File {
        let flags = OFlags::RDWR | OFlags::NOCTTY;
        File::from(rustix::fs::open(&self.tty, flags, Mode::empty()).unwrap())
    }

    /// The app has read every key that was sent. It stamps a key when it reads it, so what is drawn later was drawn after that key.
    #[track_caller]
    fn taken(&self) {
        self.until("key read by the app", || {
            rustix::io::ioctl_fionread(self.slave()).unwrap() == 0
        });
    }

    /// The terminal reads lines again, as a shell needs it: the last thing the app gives back, after its other modes.
    fn is_restored(&self) -> bool {
        tcgetattr(self.slave())
            .unwrap()
            .local_modes
            .contains(LocalModes::ICANON)
    }

    /// The terminal takes bytes, or is so slow that it takes none.
    fn read_on(&self, on: bool) {
        self.reading.store(on, Ordering::SeqCst);
    }

    /// Ends the app with `key` and gives all it wrote; a second process that failed fails the test.
    fn end(mut self, key: &[u8]) -> Vec<u8> {
        self.send(key);
        self.finish()
    }

    /// [`Glass::end`] for an app that ends or has ended by something else than a key.
    fn finish(mut self) -> Vec<u8> {
        let bytes = self.wait("end of the second process", |b| {
            // The whole line: the terminal can hand over its first words alone.
            find(b, b"test result:").is_some_and(|at| find(&b[at..], b"finished in").is_some())
        });
        assert!(
            find(&bytes, b"test result: ok. 1 passed").is_some(),
            "{}",
            shown(&bytes)
        );
        // The second process ends by itself, so that a coverage run gets its counts.
        let status = self.child.wait().unwrap();
        assert!(status.success(), "{status}");
        bytes
    }

    /// The words of a frame that writes every cell, asked for now.
    #[track_caller]
    fn words(&mut self) -> String {
        let before = count(&self.bytes(), CLEAR);
        self.send(FOCUS);
        let whole = |b: &[u8]| {
            let at = b.windows(CLEAR.len()).rposition(|w| w == CLEAR)?;
            find(&b[at..], b"\x1b[?25").map(|n| b[at..at + n].to_vec())
        };
        let bytes = self.wait("whole frame", |b| {
            count(b, CLEAR) > before && whole(b).is_some()
        });
        // The text of the frame: a blank cell is a cursor move, so every sequence reads as a blank.
        let mut text = String::new();
        let mut inside = false;
        for c in String::from_utf8_lossy(&whole(&bytes).unwrap()).chars() {
            match c {
                '\x1b' => {
                    inside = true;
                    text.push(' ');
                }
                _ if inside => inside = !(c.is_ascii_alphabetic()),
                _ => text.push(c),
            }
        }
        text.split_whitespace().collect::<Vec<_>>().join(" ")
    }

    /// Asks for whole frames until `ok` holds for the words of one, and gives them.
    #[track_caller]
    fn until_words(&mut self, what: &str, ok: impl Fn(&str) -> bool) -> String {
        let started = Instant::now();
        loop {
            let words = self.words();
            if ok(&words) {
                return words;
            }
            assert!(started.elapsed() < WAIT, "no {what} on the screen: {words}");
        }
    }

    /// The first step of the conversation on the screen.
    fn top_step(&mut self) -> u32 {
        let text = self.words();
        let words: Vec<&str> = text.split_whitespace().collect();
        let step = words
            .windows(2)
            .find_map(|w| (w[0] == "step").then(|| w[1].parse().ok()).flatten());
        step.unwrap_or_else(|| panic!("no step on the screen: {words:?}"))
    }
}

/// What the app wrote between entering the alternate screen and the first mode it turns off on the way out.
fn on_the_screen(bytes: &[u8]) -> &[u8] {
    let from = find(bytes, b"\x1b[?1049h").unwrap();
    let to = find(&bytes[from..], b"\x1b[?1004l").unwrap();
    &bytes[from..from + to]
}

/// Reads the bytes as the terminal does and names each place where another writer landed inside a frame or inside a sequence. A frame is
/// what the app draws in one go: an optional clear, cursor moves, colours and text, then the cursor hidden, or shown and moved.
fn landed_inside(bytes: &[u8]) -> Vec<String> {
    #[derive(PartialEq)]
    enum At {
        Between,
        Inside,
        CursorShown,
    }
    let mut out = Vec::new();
    let mut at = At::Between;
    let mut i = 0;
    let near = |i: usize| {
        let to = (i + 40).min(bytes.len());
        String::from_utf8_lossy(&bytes[i.saturating_sub(30)..to])
            .escape_debug()
            .to_string()
    };
    while i < bytes.len() {
        let piece = match (bytes[i], bytes.get(i + 1)) {
            (0x07, _) => {
                i += 1;
                true
            }
            (0x1b, Some(b']')) => {
                let end = bytes[i + 2..].iter().position(|b| *b < 0x20);
                let Some(end) = end.map(|n| i + 2 + n) else {
                    break;
                };
                if bytes[end] != 0x07 {
                    out.push(format!("a sequence is cut: {}", near(end)));
                    i = end;
                } else {
                    i = end + 1;
                }
                true
            }
            (0x1b, Some(b'[')) => {
                let end = bytes[i + 2..]
                    .iter()
                    .position(|b| !(b'0'..=b'?').contains(b))
                    .map(|n| i + 2 + n);
                let Some(end) = end else { break };
                let params = &bytes[i + 2..end];
                let last = bytes[end];
                if !(0x40..=0x7e).contains(&last) {
                    out.push(format!("a sequence is cut: {}", near(end)));
                    i = end;
                    at = At::Inside;
                    continue;
                }
                i = end + 1;
                match (params, last) {
                    (b"?25", b'l') => {
                        at = At::Between;
                        false
                    }
                    (b"?25", b'h') => {
                        at = At::CursorShown;
                        false
                    }
                    (_, b'H') if at == At::CursorShown => {
                        at = At::Between;
                        false
                    }
                    (p, b'h' | b'l') if p.starts_with(b"?") => true,
                    _ => {
                        at = At::Inside;
                        false
                    }
                }
            }
            _ => {
                i += 1;
                at = At::Inside;
                false
            }
        };
        if piece && at != At::Between {
            out.push(format!("a piece is inside a frame: {}", near(i)));
        }
    }
    out
}

// ---- the tests ---------------------------------------------------------------------------------------------------------------------

/// The judge itself: it passes whole frames with pieces between them and names a piece at each place inside one.
#[test]
fn i1509_the_judge_finds_a_piece_at_every_place_inside_a_frame() {
    let frame = b"\x1b[2J\x1b[57;2Hab\x1b[39m\x1b[?25h\x1b[3;4H";
    for piece in [SMALL_BYTES, NOTIFY_BYTES, b"\x07", MOUSE_ON, MOUSE_OFF] {
        let between = [frame, piece, piece, frame].concat();
        assert_eq!(landed_inside(&between), Vec::<String>::new());
        for cut in 1..frame.len() {
            let inside = [&frame[..cut], piece, &frame[cut..], frame].concat();
            // Behind a first ESC the piece's own ESC starts a new sequence; the rest of the cut one is then text.
            assert!(
                !landed_inside(&inside).is_empty(),
                "cut at {cut}: {}",
                shown(&inside)
            );
        }
    }
}

/// Point 4: many copies, notifications, bells and mouse switches while the app draws whole frames all the time.
#[test]
fn i1509_no_writer_lands_inside_a_frame() {
    /// The pieces of each of the four writers.
    const EACH: usize = 100;
    if let Some(dir) = second() {
        play(&dir, runs_app(), |api, dir| async move {
            until_file(&dir.join("go")).await;
            let mut tasks = Vec::new();
            for kind in 0..4 {
                let (api, dir) = (api.clone(), dir.clone());
                tasks.push(tokio::spawn(async move {
                    for n in 0..EACH {
                        let effect = match kind {
                            0 => copy(SMALL),
                            1 => notify(),
                            2 => Effect::Bell,
                            _ => Effect::SetMouse { on: n % 2 == 0 },
                        };
                        perform(&api, &dir, effect).await;
                        tokio::time::sleep(Duration::from_millis(1)).await;
                    }
                }));
            }
            for t in tasks {
                t.await.unwrap();
            }
            std::fs::write(dir.join("done"), "").unwrap();
        });
        return;
    }
    let mut glass = Glass::start("i1509_no_writer_lands_inside_a_frame", &[]);
    glass.mark("go");
    let started = Instant::now();
    while !glass.dir.join("done").exists() {
        assert!(started.elapsed() < WAIT, "{}", shown(&glass.bytes()));
        glass.send(FOCUS);
        std::thread::sleep(Duration::from_millis(1));
    }
    let all = glass.end(b"q");
    let bytes = on_the_screen(&all);
    let frames = count(bytes, CLEAR);
    assert!(frames >= 20, "only {frames} whole frames were drawn");
    let landed = landed_inside(bytes);
    assert!(
        landed.is_empty(),
        "{} sequences landed inside a frame or were cut ({frames} whole frames); the first: {}",
        landed.len(),
        landed[0]
    );
    // Point 5: every piece arrived, byte for byte as it was before.
    for (what, piece, n) in [
        ("copies", SMALL_BYTES, EACH),
        ("notifications", NOTIFY_BYTES, EACH),
        ("mouse on", MOUSE_ON, EACH / 2),
        ("mouse off", MOUSE_OFF, EACH / 2),
        ("BEL bytes", b"\x07", 3 * EACH),
    ] {
        assert_eq!(count(bytes, piece), n, "{what}");
    }
}

/// Point 1: a frame holds the lock of standard output, so also a writer that takes no turn (a stray print of a library) stays out of it.
#[test]
fn i1509_a_writer_that_takes_no_turn_stays_out_of_a_frame() {
    if let Some(dir) = second() {
        play(&dir, runs_app(), |_api, dir| async move {
            until_file(&dir.join("go")).await;
            for _ in 0..200 {
                let mut out = std::io::stdout();
                out.write_all(SMALL_BYTES).unwrap();
                out.flush().unwrap();
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            std::fs::write(dir.join("done"), "").unwrap();
        });
        return;
    }
    let mut glass = Glass::start(
        "i1509_a_writer_that_takes_no_turn_stays_out_of_a_frame",
        &[],
    );
    glass.mark("go");
    let started = Instant::now();
    while !glass.dir.join("done").exists() {
        assert!(started.elapsed() < WAIT, "{}", shown(&glass.bytes()));
        glass.send(FOCUS);
        std::thread::sleep(Duration::from_millis(1));
    }
    let all = glass.end(b"q");
    let bytes = on_the_screen(&all);
    let frames = count(bytes, CLEAR);
    assert!(frames >= 20, "only {frames} whole frames were drawn");
    assert_eq!(count(bytes, SMALL_BYTES), 200);
    let landed = landed_inside(bytes);
    assert!(
        landed.is_empty(),
        "{} of 200 pieces landed inside a frame ({frames} whole frames); the first: {}",
        landed.len(),
        landed[0]
    );
}

/// Point 3: the terminal takes a large copy slowly (here: not at all for a while), and the keys still work.
#[test]
fn i1509_a_large_copy_does_not_hold_up_the_keys() {
    if let Some(dir) = second() {
        play(&dir, runs_app(), big_copy);
        return;
    }
    let mut glass = Glass::start("i1509_a_large_copy_does_not_hold_up_the_keys", &[]);
    // The key makes its call while the terminal is quick: the second call below is then the key's too.
    glass.typed("t");
    assert!(
        glass.calls_within("/v1/tags/synonyms", 0, WAIT),
        "t asks for the synonyms"
    );
    glass.typed("\x1b");
    glass.until_words("Runs screen", |w| w.contains("n new run"));
    glass.slow_with_a_large_copy();
    glass.typed("t");
    let acted = glass.calls_within("/v1/tags/synonyms", 1, Duration::from_secs(10));
    // And once more: by now the loop has gone round with the frame waiting.
    glass.typed("\x1bt");
    let acted = acted && glass.calls_within("/v1/tags/synonyms", 2, Duration::from_secs(10));
    glass.read_on(true);
    assert!(glass.file_within("copied", WAIT));
    let all = glass.end(b"\x03");
    assert!(
        acted,
        "the key t did nothing for 10 s while the terminal took a large copy"
    );
    // The copy was under way when the key acted, and it arrived whole, outside every frame.
    let bytes = on_the_screen(&all);
    let from = find(bytes, b"\x1b]52;c;").unwrap() + 7;
    let len = bytes[from..].iter().position(|b| *b == 0x07).unwrap();
    assert_eq!(len, BIG.div_ceil(3) * 4);
    assert_eq!(landed_inside(bytes), Vec::<String>::new());
}

/// Point 3: a frame waits for the piece that is being written and for none of those behind it.
#[test]
fn i1509_a_frame_waits_for_one_piece_and_not_for_the_copies_behind_it() {
    const COPIES: usize = 12;
    if let Some(dir) = second() {
        play(&dir, runs_app(), |api, dir| async move {
            // Each is more than a terminal holds unread, so none ends before the terminal reads again.
            let effect = copy(&"x".repeat(256 * 1024));
            std::fs::write(dir.join("ready"), "").unwrap();
            until_file(&dir.join("go")).await;
            for _ in 0..COPIES {
                let (api, dir, effect) = (api.clone(), dir.clone(), effect.clone());
                tokio::spawn(async move { perform(&api, &dir, effect).await });
            }
        });
        return;
    }
    let mut glass = Glass::start(
        "i1509_a_frame_waits_for_one_piece_and_not_for_the_copies_behind_it",
        &[],
    );
    assert!(glass.file_within("ready", WAIT));
    glass.read_on(false);
    glass.mark("go");
    glass.full();
    glass.send(FOCUS);
    // The frame stands in the queue: the call of the first t shows that the loop took the keys up to it, and the call of the second one that
    // it went round after that.
    glass.typed("t");
    assert!(glass.calls_within("/v1/tags/synonyms", 0, WAIT));
    glass.typed("\x1bt");
    assert!(glass.calls_within("/v1/tags/synonyms", 1, WAIT));
    glass.read_on(true);
    glass.wait("all the copies", |b| count(b, b"eA==\x07") >= COPIES);
    let all = glass.end(b"\x03");
    let bytes = on_the_screen(&all);
    let clear = find(bytes, CLEAR).unwrap();
    let first = count(&bytes[..clear], b"\x1b]52;c;");
    assert!(
        first <= 1,
        "{first} of {COPIES} copies went to the terminal before the frame"
    );
    assert_eq!(landed_inside(bytes), Vec::<String>::new());
}

// ---- the end of the app while a copy has the terminal ------------------------------------------------------------------------------------

/// The time in which the app has to end although its terminal takes nothing: far more than it gives a copy that has begun.
const ENDS: Duration = Duration::from_secs(20);

/// The app, and a sign of its life: the app holds the strong end, so the other end is dead once the loop has let the app go.
fn watched_app() -> (App, std::sync::Weak<()>) {
    let mut app = runs_app();
    let life = Arc::new(());
    let sign = Arc::downgrade(&life);
    let owner = move |_: &str| {
        let _ = &life;
        None
    };
    app.set_backends(ham::tui::OwnerLookup(Arc::new(owner)), None);
    (app, sign)
}

/// Three copies, each more than a terminal holds unread: one begins, two wait behind it. The file `left` says that the loop has ended.
fn play_three_copies(dir: &Path) {
    let (app, sign) = watched_app();
    play(dir, app, |api, dir| async move {
        let effect = copy(&"x".repeat(256 * 1024));
        std::fs::write(dir.join("ready"), "").unwrap();
        until_file(&dir.join("go")).await;
        for _ in 0..3 {
            let (api, dir, effect) = (api.clone(), dir.clone(), effect.clone());
            tokio::spawn(async move { perform(&api, &dir, effect).await });
        }
        while sign.strong_count() > 0 {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
        std::fs::write(dir.join("left"), "").unwrap();
    });
}

/// The app in the second process, with a full terminal that the first of the three copies has.
fn stuck(test: &str, extra: &[(&str, &str)]) -> Glass {
    let glass = Glass::start(test, extra);
    assert!(glass.file_within("ready", WAIT));
    glass.read_on(false);
    glass.mark("go");
    glass.full();
    glass
}

/// The app has ended although nobody read: the terminal has its modes back, one copy began, it was closed as given up, and nothing of a copy
/// follows. The bytes come when the terminal reads again.
fn ended_with_a_stuck_copy(glass: Glass, words: &str) {
    assert!(
        glass.file_within("ended", ENDS),
        "the app still waits for its copies {ENDS:?} after its end was asked for"
    );
    let how = std::fs::read_to_string(glass.dir.join("ended")).unwrap();
    assert_eq!(how, words);
    assert!(glass.is_restored(), "the terminal is still raw");
    glass.read_on(true);
    let all = glass.finish();
    assert_eq!(
        count(&all, b"\x1b]52;"),
        1,
        "a copy that had not begun was begun"
    );
    let copy = find(&all, b"\x1b]52;").unwrap();
    let given_up = copy + find(&all[copy..], b"\x18").expect("the cut copy is closed");
    assert!(
        all[copy + 7..given_up]
            .iter()
            .all(u8::is_ascii_alphanumeric)
    );
    for mode in [
        &b"\x1b[?2004l"[..],
        b"\x1b[?1004l",
        b"\x1b[?1049l",
        b"\x1b[?25h",
    ] {
        assert!(find(&all[given_up..], mode).is_some(), "{}", shown(&all));
    }
}

/// Quitting while the terminal takes nothing: the copies that wait are dropped, the one that has begun is given up after a bound.
#[test]
fn i1509_a_quit_ends_the_app_although_the_terminal_takes_nothing() {
    if let Some(dir) = second() {
        play_three_copies(&dir);
        return;
    }
    let mut glass = stuck(
        "i1509_a_quit_ends_the_app_although_the_terminal_takes_nothing",
        &[],
    );
    glass.typed("\x03");
    ended_with_a_stuck_copy(glass, "quit");
}

/// The same for a signal.
#[test]
fn i1509_a_signal_ends_the_app_although_the_terminal_takes_nothing() {
    if let Some(dir) = second() {
        play_three_copies(&dir);
        return;
    }
    let glass = stuck(
        "i1509_a_signal_ends_the_app_although_the_terminal_takes_nothing",
        &[],
    );
    glass.mark("signal");
    let pid = rustix::process::Pid::from_child(&glass.child);
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
    ended_with_a_stuck_copy(glass, "ended by SIGTERM");
}

/// What stays: with unsent text the second Ctrl-C ends the app, also when the terminal could not show the warning of the first one.
#[test]
fn i1509_a_second_ctrl_c_ends_the_app_although_its_warning_was_not_shown() {
    if let Some(dir) = second() {
        play(&dir, run_app(), big_copy);
        return;
    }
    let mut glass = Glass::start(
        "i1509_a_second_ctrl_c_ends_the_app_although_its_warning_was_not_shown",
        &[],
    );
    glass.typed("iunsent");
    glass.typed("\x1b");
    glass.until_words("browse mode", |w| w.contains("q quit"));
    glass.slow_with_a_large_copy();
    glass.typed("\x03");
    assert!(!glass.file_within("ended", Duration::from_secs(1)));
    glass.typed("\x03");
    assert!(glass.file_within("ended", ENDS), "the app does not end");
    glass.read_on(true);
    glass.finish();
}

/// The same with no copy at all: the terminal takes nothing while the app writes a frame, and that write must not hold up the end.
#[test]
fn i1509_a_signal_ends_the_app_although_a_frame_is_not_taken() {
    if let Some(dir) = second() {
        play(&dir, runs_app(), |_api, _dir| async {});
        return;
    }
    let mut glass = Glass::start(
        "i1509_a_signal_ends_the_app_although_a_frame_is_not_taken",
        &[],
    );
    glass.read_on(false);
    let started = Instant::now();
    while !glass.is_full() {
        assert!(
            started.elapsed() < WAIT,
            "the frames do not fill the terminal"
        );
        glass.send(FOCUS);
        glass.taken();
    }
    // More frames than the terminal can still hold: the app is inside the write of one of them.
    for _ in 0..40 {
        glass.send(FOCUS);
        glass.taken();
        std::thread::sleep(Duration::from_millis(5));
    }
    glass.mark("signal");
    let pid = rustix::process::Pid::from_child(&glass.child);
    rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
    assert!(
        glass.file_within("ended", ENDS),
        "the app still writes a frame {ENDS:?} after the signal"
    );
    let how = std::fs::read_to_string(glass.dir.join("ended")).unwrap();
    assert_eq!(how, "ended by SIGTERM");
    assert!(glass.is_restored(), "the terminal is still raw");
    glass.read_on(true);
    let all = glass.finish();
    assert!(find(&all, b"\x1b[?1049l").is_some(), "{}", shown(&all));
}

/// The same for the person's own Ctrl-C: the app is inside the write of a frame, and still the key is heard.
#[test]
fn i1509_a_ctrl_c_ends_the_app_although_a_frame_is_not_taken() {
    if let Some(dir) = second() {
        play(&dir, runs_app(), |_api, _dir| async {});
        return;
    }
    let mut glass = Glass::start(
        "i1509_a_ctrl_c_ends_the_app_although_a_frame_is_not_taken",
        &[],
    );
    glass.read_on(false);
    glass.fill();
    glass.send(FOCUS);
    glass.taken();
    glass.typed("\x03");
    assert!(
        glass.file_within("ended", ENDS),
        "the app still writes a frame {ENDS:?} after Ctrl-C"
    );
    assert!(glass.is_restored(), "the terminal is still raw");
    glass.read_on(true);
    let all = glass.finish();
    assert!(find(&all, b"\x1b[?1049l").is_some(), "{}", shown(&all));
}

/// A frame that the terminal does not take holds up the keys for a bounded time only; when the terminal reads again it gets the rest, in one piece,
/// and the picture that the key made.
#[test]
fn i1509_a_frame_that_nobody_takes_holds_up_no_key() {
    if let Some(dir) = second() {
        play(&dir, runs_app(), |_api, _dir| async {});
        return;
    }
    let mut glass = Glass::start("i1509_a_frame_that_nobody_takes_holds_up_no_key", &[]);
    glass.read_on(false);
    glass.fill();
    glass.send(FOCUS);
    glass.taken();
    glass.typed("t");
    assert!(
        glass.calls_within("/v1/tags/synonyms", 0, ENDS),
        "the key waits for a frame that nobody takes"
    );
    glass.read_on(true);
    glass.until_words("tag explorer", |w| w.starts_with("ham \u{b7} Tags"));
    glass.typed("\x1b");
    glass.end(b"\x03");
}

/// A frame that the terminal does not take throws nothing away: a copy that the terminal has accepted and not read yet arrives whole.
#[test]
fn i1509_a_frame_that_nobody_takes_cuts_no_copy_before_it() {
    if let Some(dir) = second() {
        play(&dir, runs_app(), |api, dir| async move {
            until_file(&dir.join("go")).await;
            perform(&api, &dir, copy(SMALL)).await;
            std::fs::write(dir.join("copied"), "").unwrap();
        });
        return;
    }
    let mut glass = Glass::start(
        "i1509_a_frame_that_nobody_takes_cuts_no_copy_before_it",
        &[],
    );
    glass.read_on(false);
    // More than the reading side of the terminal holds, so that the copy stands in the queue behind it.
    glass.until("terminal nobody reads", || {
        glass.parked.load(Ordering::SeqCst)
    });
    glass.slave().write_all(&[b' '; 6_000]).unwrap();
    glass.mark("go");
    assert!(glass.file_within("copied", WAIT));
    glass.fill();
    glass.send(FOCUS);
    glass.taken();
    glass.typed("t");
    assert!(glass.calls_within("/v1/tags/synonyms", 0, ENDS));
    glass.read_on(true);
    glass.until_words("tag explorer", |w| w.starts_with("ham \u{b7} Tags"));
    let all = glass.end(b"\x03");
    assert_eq!(count(&all, SMALL_BYTES), 1, "the copy was cut");
}

/// `/mouse off` is given up at the end: the terminal still has to be told that it reports no mouse any more.
#[test]
fn i1509_a_mouse_off_that_was_given_up_is_written_at_the_end() {
    if let Some(dir) = second() {
        let (app, sign) = watched_app();
        play(&dir, app, |api, dir| async move {
            // The app has the terminal by then: before that `/mouse` has nothing to switch.
            until_file(&dir.join("begun")).await;
            perform(&api, &dir, Effect::SetMouse { on: true }).await;
            std::fs::write(dir.join("ready"), "").unwrap();
            until_file(&dir.join("go")).await;
            let off = tokio::spawn({
                let (api, dir) = (api.clone(), dir.clone());
                async move { perform(&api, &dir, Effect::SetMouse { on: false }).await }
            });
            while sign.strong_count() > 0 {
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
            // A piece that had begun has its 2 s after the loop; one that had not is dropped at once.
            let left = Instant::now();
            let _ = off.await;
            if left.elapsed() >= Duration::from_secs(1) {
                std::fs::write(dir.join("given-up"), "").unwrap();
            }
        });
        return;
    }
    for _ in 0..10 {
        let mut glass = Glass::start(
            "i1509_a_mouse_off_that_was_given_up_is_written_at_the_end",
            &[],
        );
        glass.mark("begun");
        assert!(glass.file_within("ready", WAIT));
        // What the terminal has not read when a piece is given up is thrown away.
        glass.wait("mouse on", |b| find(b, MOUSE_ON).is_some());
        glass.read_on(false);
        glass.fill();
        glass.mark("go");
        std::thread::sleep(Duration::from_millis(50));
        glass.typed("\x03");
        assert!(glass.file_within("ended", ENDS));
        // A frame can have had the terminal first; then nothing was given up and the round proves nothing.
        let given_up = glass.dir.join("given-up").exists();
        glass.read_on(true);
        let all = glass.finish();
        assert!(
            find(&all, MOUSE_OFF).is_some(),
            "the terminal still reports the mouse: {}",
            shown(&all)
        );
        if given_up {
            return;
        }
    }
    panic!("/mouse off never had the terminal at the end");
}

/// A signal while the terminal is being handed to an editor and takes nothing: every mode is given back.
#[test]
fn i1509_a_signal_in_the_hand_over_gives_every_mode_back() {
    if let Some(dir) = second() {
        play(&dir, run_app(), |_api, _dir| async {});
        return;
    }
    for _ in 0..20 {
        let mut glass = Glass::start(
            "i1509_a_signal_in_the_hand_over_gives_every_mode_back",
            &[("VISUAL", "true")],
        );
        glass.typed("i");
        glass.read_on(false);
        // The key is drawn, waits 30 ms for a second one and then hands the terminal over: it has to be full by then.
        glass.send(b"\x07");
        glass.taken();
        std::thread::sleep(Duration::from_millis(12));
        glass.fill();
        // The reader is parked for the editor when it leaves this key alone.
        std::thread::sleep(Duration::from_millis(120));
        glass.send(b"z");
        std::thread::sleep(Duration::from_millis(120));
        if rustix::io::ioctl_fionread(glass.slave()).unwrap() == 0 {
            continue;
        }
        glass.mark("signal");
        let pid = rustix::process::Pid::from_child(&glass.child);
        rustix::process::kill_process(pid, rustix::process::Signal::TERM).unwrap();
        assert!(glass.file_within("ended", ENDS));
        assert!(glass.is_restored(), "the terminal is still raw");
        glass.read_on(true);
        let all = glass.finish();
        for mode in [
            &b"\x1b[?2004l"[..],
            b"\x1b[?1004l",
            b"\x1b[?1049l",
            b"\x1b[?25h",
        ] {
            let last = |what: &[u8]| all.windows(what.len()).rposition(|w| w == what);
            let on = [&mode[..mode.len() - 1], b"h"].concat();
            assert!(
                mode == b"\x1b[?25h" || last(mode) > last(&on),
                "{} is still on: {}",
                String::from_utf8_lossy(mode).escape_debug(),
                shown(&all)
            );
        }
        return;
    }
    panic!("the hand-over never met a full terminal");
}

/// A frame is stuck, a copy waits behind it, and `last` asks for a child that needs the terminal: the hand-over fails, and the copy has the
/// terminal next. The loop must not wait for it, or no key ends the app.
fn fail_a_hand_over(test: &str, before: &str, last: &[u8]) {
    let mut glass = Glass::start(test, &[("VISUAL", "true")]);
    glass.typed(before);
    // The preview of a command has to be older than its 0.3 s, counted from its frame.
    std::thread::sleep(Duration::from_millis(400));
    assert!(glass.file_within("ready", WAIT));
    glass.read_on(false);
    glass.fill();
    glass.send(FOCUS);
    glass.taken();
    glass.mark("go");
    assert!(glass.file_within("copying", WAIT));
    glass.send(last);
    // The hand-over has failed when its two waits of 2 s are over: the one for the frame and its own.
    std::thread::sleep(Duration::from_secs(5));
    glass.typed("\x03\x03");
    assert!(
        glass.file_within("ended", ENDS),
        "Ctrl-C did nothing for {ENDS:?}: the loop waits for the copy"
    );
    assert!(glass.is_restored(), "the terminal is still raw");
    glass.read_on(true);
    glass.finish();
}

#[test]
fn i1509_a_failed_hand_over_to_the_editor_leaves_the_keys_working() {
    if let Some(dir) = second() {
        play(&dir, run_app(), big_copy);
        return;
    }
    let test = "i1509_a_failed_hand_over_to_the_editor_leaves_the_keys_working";
    fail_a_hand_over(test, "i", b"\x07");
}

#[test]
fn i1509_a_failed_hand_over_to_a_command_leaves_the_keys_working() {
    if let Some(dir) = second() {
        // The preview is up and 0.3 s old before the terminal gets stuck: what is tested is its second Enter.
        let mut app = run_app();
        for c in "i/rules edit".chars() {
            app.handle_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
        }
        app.handle_key(KeyEvent::new(KeyCode::Enter, KeyModifiers::NONE));
        play(&dir, app, big_copy);
        return;
    }
    let test = "i1509_a_failed_hand_over_to_a_command_leaves_the_keys_working";
    fail_a_hand_over(test, "", b"\r");
}

/// The same for a panic of the app itself: its hook gives the terminal back, also when a copy has it.
#[test]
fn i1509_a_panic_gives_the_terminal_back_although_it_takes_nothing() {
    if let Some(dir) = second() {
        play_three_copies(&dir);
        return;
    }
    let mut glass = stuck(
        "i1509_a_panic_gives_the_terminal_back_although_it_takes_nothing",
        &[("HAMH_TEST_PANIC_AFTER_KEYS", "1")],
    );
    glass.typed("t");
    let started = Instant::now();
    while !glass.is_restored() {
        assert!(
            started.elapsed() < ENDS,
            "the terminal is still raw {ENDS:?} after the panic"
        );
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// A copy that has begun is finished when the terminal reads on in time; the two behind it are dropped at the quit.
#[test]
fn i1509_a_quit_finishes_the_copy_that_has_begun_and_drops_the_others() {
    if let Some(dir) = second() {
        play_three_copies(&dir);
        return;
    }
    for _ in 0..10 {
        let mut glass = stuck(
            "i1509_a_quit_finishes_the_copy_that_has_begun_and_drops_the_others",
            &[],
        );
        let asked = Instant::now();
        glass.typed("\x03");
        assert!(glass.file_within("left", WAIT), "the loop did not end");
        glass.read_on(true);
        // A host that took longer than the app gives a copy proves nothing here.
        let in_time = asked.elapsed() < Duration::from_millis(1_500);
        let all = glass.finish();
        if !in_time {
            continue;
        }
        assert_eq!(
            count(&all, b"\x1b]52;"),
            1,
            "a copy that had not begun was written after the quit"
        );
        let bytes = on_the_screen(&all);
        let from = find(bytes, b"\x1b]52;c;").unwrap() + 7;
        let len = bytes[from..].iter().position(|b| *b == 0x07).unwrap();
        assert_eq!(len, (256 * 1024usize).div_ceil(3) * 4);
        assert_eq!(landed_inside(bytes), Vec::<String>::new());
        return;
    }
    panic!("this host was too slow ten times");
}

/// Point 2: a panic on another thread does not end the app, so its message waits until the terminal is given back.
#[test]
fn i1509_a_panic_of_another_thread_is_printed_after_the_app() {
    if let Some(dir) = second() {
        play(&dir, runs_app(), |_api, dir| async move {
            // The app has the terminal by then: a panic before that is printed at once, as in any program.
            until_file(&dir.join("go")).await;
            let died = tokio::spawn(async { panic!("words of the panic of issue 1509") }).await;
            assert!(died.is_err());
            std::fs::write(dir.join("panicked"), "").unwrap();
        });
        return;
    }
    let mut glass = Glass::start(
        "i1509_a_panic_of_another_thread_is_printed_after_the_app",
        &[],
    );
    glass.mark("go");
    assert!(glass.file_within("panicked", WAIT));
    glass.send(FOCUS);
    glass.wait("frame after the panic", |b| {
        find(b, CLEAR).is_some_and(|at| find(&b[at..], b"\x1b[?25").is_some())
    });
    let all = glass.end(b"q");
    let words = b"words of the panic of issue 1509";
    let left = find(&all, b"\x1b[?1049l").unwrap();
    assert_eq!(
        count(&all[..left], words),
        0,
        "the message of the panic is on the app's screen"
    );
    assert_eq!(count(&all[left..], words), 1, "{}", shown(&all));
    assert!(find(&all[left..], b"panicked at").is_some());
}

/// Point 2: a task that panics again and again keeps no endless list of messages: the first twenty are printed, the rest are counted.
#[test]
fn i1509_of_many_panics_the_first_are_printed_and_the_rest_counted() {
    if let Some(dir) = second() {
        play(&dir, runs_app(), |_api, dir| async move {
            until_file(&dir.join("go")).await;
            for n in 0..25 {
                let died = tokio::spawn(async move { panic!("panic number {n} of 1509") }).await;
                assert!(died.is_err());
            }
            std::fs::write(dir.join("panicked"), "").unwrap();
        });
        return;
    }
    let glass = Glass::start(
        "i1509_of_many_panics_the_first_are_printed_and_the_rest_counted",
        &[],
    );
    glass.mark("go");
    assert!(glass.file_within("panicked", WAIT));
    let all = glass.end(b"q");
    let left = find(&all, b"\x1b[?1049l").unwrap();
    assert_eq!(count(&all[..left], b" of 1509"), 0);
    assert_eq!(count(&all[left..], b" of 1509"), 20);
    assert!(find(&all[left..], b"and 5 more panics").is_some());
}

/// Point 2: a piece that comes after the app has given the terminal back is not written: the screen is the shell's again.
#[test]
fn i1509_no_piece_goes_to_the_shell_after_the_app() {
    if let Some(dir) = second() {
        play(&dir, runs_app(), |api, dir| async move {
            until_file(&dir.join("go")).await;
            for _ in 0..400 {
                perform(&api, &dir, copy(SMALL)).await;
                perform(&api, &dir, notify()).await;
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        });
        return;
    }
    let glass = Glass::start("i1509_no_piece_goes_to_the_shell_after_the_app", &[]);
    glass.mark("go");
    glass.wait("copy", |b| count(b, SMALL_BYTES) >= 5);
    let all = glass.end(b"q");
    let left = find(&all, b"\x1b[?1049l").unwrap();
    assert_eq!(
        count(&all[left..], b"\x1b]"),
        0,
        "pieces were written to the shell's screen"
    );
}

/// Point 2: while an editor has the terminal, no piece goes to its screen; the piece comes when the app is back.
#[test]
fn i1509_no_piece_goes_to_the_screen_of_a_child() {
    if let Some(dir) = second() {
        play(&dir, run_app(), |api, dir| async move {
            until_file(&dir.join("editing")).await;
            for effect in [copy(SMALL), notify(), Effect::Bell] {
                let (api, dir) = (api.clone(), dir.clone());
                tokio::spawn(async move { perform(&api, &dir, effect).await });
            }
        });
        return;
    }
    let home = support::scratch("i1509-editor");
    let editor = support::script::shell_command(
        &home.join("editor"),
        "printf 'EDITOR-ON'\n: > \"$I1509_DIR/editing\"\nsleep 1\nprintf 'EDITOR-OFF'\n",
    );
    let mut glass = Glass::start(
        "i1509_no_piece_goes_to_the_screen_of_a_child",
        &[("VISUAL", &editor)],
    );
    glass.typed("i\x07");
    glass.wait("end of the editor", |b| find(b, b"EDITOR-OFF").is_some());
    glass.wait("pieces", |b| {
        find(b, SMALL_BYTES).is_some() && find(b, NOTIFY_BYTES).is_some()
    });
    glass.wait("bell", |b| count(b, b"\x07") == 3);
    let all = glass.end(b"\x03");
    let (on, off) = (
        find(&all, b"EDITOR-ON").unwrap(),
        find(&all, b"EDITOR-OFF").unwrap(),
    );
    assert_eq!(
        String::from_utf8_lossy(&all[on..off]),
        "EDITOR-ON",
        "a piece went to the editor's screen"
    );
    let back = off + find(&all[off..], b"\x1b[?1049h").unwrap();
    assert_eq!(
        landed_inside(on_the_screen(&all[back..])),
        Vec::<String>::new()
    );
}

/// What stays: a key typed before the preview it would confirm is on the screen confirms nothing, also when the terminal is slow.
#[test]
fn i1509_a_key_typed_before_the_preview_is_drawn_confirms_nothing() {
    if let Some(dir) = second() {
        play(&dir, run_app(), big_copy);
        return;
    }
    let mut glass = Glass::start(
        "i1509_a_key_typed_before_the_preview_is_drawn_confirms_nothing",
        &[],
    );
    glass.typed("i/cancel");
    glass.slow_with_a_large_copy();
    glass.typed("\r");
    glass.taken();
    // More than the 0.3 s after which a preview that was drawn could be confirmed.
    std::thread::sleep(Duration::from_millis(600));
    glass.typed("\r");
    glass.taken();
    glass.read_on(true);
    assert!(glass.file_within("copied", WAIT));
    glass.until_words("preview", |w| w.contains(PREVIEW));
    assert_eq!(
        glass.calls("/cancel"),
        0,
        "an Enter typed before the preview was drawn cancelled the run"
    );
    // The same key does confirm once the preview has been on the screen for its 0.3 s; one that comes sooner is ignored.
    let started = Instant::now();
    while glass.calls("/cancel") == 0 && started.elapsed() < WAIT {
        glass.typed("\r");
        glass.calls_within("/cancel", 0, Duration::from_millis(500));
    }
    assert!(
        glass.calls_within("/cancel", 0, WAIT),
        "an Enter after the preview confirms it: {}",
        shown(&glass.bytes())
    );
    glass.end(b"\x03");
}

/// A finished run on screen, with the message box open.
fn finished_app() -> App {
    let mut events = crate::chatfx::finished_events();
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../ham-core/tests/fixtures/capability/first-engine.json"
    );
    let record = serde_json::from_str(&std::fs::read_to_string(path).unwrap()).unwrap();
    events.push(crate::chatfx::capability_event(6, record));
    crate::chatfx::ready(events)
}

#[test]
fn i1519_an_enter_typed_before_the_commit_is_shown_starts_no_follow_up() {
    confirms_only_a_shown_commit(
        "i1519_an_enter_typed_before_the_commit_is_shown_starts_no_follow_up",
        b"\r",
    );
}

/// Alt-Enter sends the text as it is typed, and so starts a follow-up as Enter does.
#[test]
fn i1519_an_alt_enter_typed_before_the_commit_is_shown_starts_no_follow_up() {
    confirms_only_a_shown_commit(
        "i1519_an_alt_enter_typed_before_the_commit_is_shown_starts_no_follow_up",
        b"\x1b\r",
    );
}

/// Issue 1519: the panel of a follow-up is on the screen, and the delivered commit joins it in a frame that the terminal does not take. The key
/// `starts` typed then confirms nothing, a letter goes into the text, and the same key after the commit was shown starts what it says.
fn confirms_only_a_shown_commit(test: &str, starts: &[u8]) {
    if let Some(dir) = second() {
        play(&dir, finished_app(), |_api, _dir| async {});
        return;
    }
    for round in 1..=10 {
        if key_before_the_commit_is_shown(test, starts, Duration::from_secs(round)) {
            return;
        }
    }
    panic!("TRIGGER ABSENT: the commit never joined the panel before the key");
}

/// One round of [`confirms_only_a_shown_commit`]. False when the key came before the commit had joined the panel, which the app says on the screen:
/// the host needed longer than `pause`, or the terminal had not taken a frame of the timer, behind which no answer is applied.
fn key_before_the_commit_is_shown(test: &str, starts: &[u8], pause: Duration) -> bool {
    let mut glass = Glass::start(test, &[]);
    glass.typed_apart("add the docs\r");
    glass.until_words("panel of the follow-up", |w| {
        w.contains("Looking up the delivered commit")
    });
    assert!(glass.calls_within("/head", 0, WAIT), "TRIGGER ABSENT");
    std::thread::sleep(Duration::from_millis(400));
    // The look for a follow-up that is going reads the list of the runs: the first thing a confirmed Enter does.
    let list = |g: &Glass| {
        let calls = std::fs::read_to_string(g.dir.join("calls")).unwrap();
        calls.lines().filter(|l| *l == "GET /v1/runs").count()
    };
    let before = list(&glass);
    glass.read_on(false);
    glass.fill();
    glass.mark("head");
    std::thread::sleep(pause);
    glass.typed_apart("q");
    glass.send(starts);
    glass.taken();
    std::thread::sleep(Duration::from_millis(80));
    glass.typed_apart("z");
    glass.read_on(true);
    // The app holds a key for a moment, because it can begin a paste, and handles it before the next one: a frame with the second letter tells
    // what the key between the two did.
    let words = glass.until_words("commit and the letters", |w| {
        w.contains(&format!("from commit {} of run", &HEAD[..7])) && w.contains("record]qz")
    });
    assert!(
        !words.contains("looking for a follow-up") && list(&glass) == before,
        "the key confirmed a commit that was not shown: {words}"
    );
    let in_time = !words.contains("looking up the delivered commit: press Enter again");
    if in_time {
        std::thread::sleep(Duration::from_millis(400));
        glass.send(starts);
        glass.until("start of the follow-up", || list(&glass) > before);
    }
    glass.typed("\x03\x03");
    glass.end(b"\x03");
    in_time
}

/// Point 3: Esc works while the terminal is slow, also on a preview whose frame waits.
#[test]
fn i1509_esc_withdraws_a_preview_whose_frame_waits() {
    if let Some(dir) = second() {
        play(&dir, run_app(), big_copy);
        return;
    }
    let mut glass = Glass::start("i1509_esc_withdraws_a_preview_whose_frame_waits", &[]);
    glass.typed("i/cancel");
    glass.slow_with_a_large_copy();
    glass.typed("\r");
    glass.taken();
    glass.typed("\x1b");
    glass.taken();
    glass.read_on(true);
    assert!(glass.file_within("copied", WAIT));
    glass.until_words("screen without the preview", |w| !w.contains(PREVIEW));
    // With the preview gone this Enter shows it again and cancels nothing.
    glass.typed("\r");
    glass.until_words("preview again", |w| w.contains(PREVIEW));
    assert!(
        !glass.calls_within("/cancel", 0, Duration::from_secs(2)),
        "Esc was lost: the next Enter confirmed the preview"
    );
    // The box still holds the line: the first Ctrl-C clears it and the second one quits.
    glass.typed("\x03");
    glass.end(b"\x03");
}

/// Point 3: Ctrl-C works too on a preview whose frame waits: it clears the line and with it the preview.
#[test]
fn i1509_ctrl_c_clears_a_line_whose_preview_waits_for_its_frame() {
    if let Some(dir) = second() {
        play(&dir, run_app(), big_copy);
        return;
    }
    let mut glass = Glass::start(
        "i1509_ctrl_c_clears_a_line_whose_preview_waits_for_its_frame",
        &[],
    );
    glass.typed("i/cancel");
    glass.slow_with_a_large_copy();
    glass.typed("\r");
    glass.taken();
    glass.typed("\x03");
    glass.taken();
    glass.read_on(true);
    assert!(glass.file_within("copied", WAIT));
    glass.until_words("screen without the preview", |w| !w.contains(PREVIEW));
    glass.typed("\r");
    assert!(
        !glass.calls_within("/cancel", 0, Duration::from_secs(2)),
        "Ctrl-C was lost: the next Enter confirmed the preview"
    );
    // The box is empty, so this one quits.
    glass.end(b"\x03");
}

/// Point 3: a drag held at the edge scrolls only what the person sees: it rests while a frame waits.
#[test]
fn i1509_a_held_drag_rests_while_a_frame_waits() {
    if let Some(dir) = second() {
        play(&dir, long_app(), big_copy);
        return;
    }
    let mut glass = Glass::start("i1509_a_held_drag_rests_while_a_frame_waits", &[]);
    let before = glass.top_step();
    glass.slow_with_a_large_copy();
    // The left button down inside the conversation, dragged to the first row and held there.
    glass.send(b"\x1b[<0;20;15M\x1b[<32;20;1M");
    // The time in which a drag that did not rest would scroll: more of it on a slow host only shows more.
    std::thread::sleep(Duration::from_millis(1_500));
    glass.send(b"\x1b[<0;20;1m");
    glass.taken();
    glass.read_on(true);
    assert!(glass.file_within("copied", WAIT));
    let after = glass.top_step();
    let rows = before - after;
    // TRIGGER: the drag itself scrolls. 1.5 s hold about 25 repeats of 3 rows.
    assert!(rows >= 1, "the drag did not scroll at all");
    assert!(
        rows <= 9,
        "the conversation scrolled {rows} rows that nobody saw"
    );
    glass.end(b"\x03");
}

/// Point 3: the window lost focus while the frame of a preview waited; the question that comes next is announced.
#[test]
fn i1509_a_focus_loss_counts_while_a_preview_waits_for_its_frame() {
    if let Some(dir) = second() {
        let mut app = run_app();
        app.set_notify(true);
        play(&dir, app, big_copy);
        return;
    }
    let mut glass = Glass::start(
        "i1509_a_focus_loss_counts_while_a_preview_waits_for_its_frame",
        &[],
    );
    glass.typed("i/cancel");
    glass.slow_with_a_large_copy();
    glass.typed("\r");
    glass.taken();
    glass.send(b"\x1b[O");
    glass.taken();
    glass.read_on(true);
    assert!(glass.file_within("copied", WAIT));
    glass.mark("question");
    glass.wait("notification of the question", |b| {
        find(b, NOTIFY_BYTES).is_some()
    });
    glass.typed("\x03");
    glass.end(b"\x03");
}

/// Point 2: the files of the app that write to standard output or standard error themselves are the two that hold the rule; the backend of
/// ratatui, which draws under it, is the one exception.
#[test]
fn i1509_only_the_session_and_the_turn_write_to_the_terminal() {
    let mut stack = vec![Path::new(env!("CARGO_MANIFEST_DIR")).join("src/tui")];
    let mut found = Vec::new();
    while let Some(dir) = stack.pop() {
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                stack.push(path);
                continue;
            }
            let name = path.file_name().unwrap().to_str().unwrap().to_string();
            if !name.ends_with(".rs") || name == "session.rs" || name == "turn.rs" {
                continue;
            }
            for (n, line) in std::fs::read_to_string(&path).unwrap().lines().enumerate() {
                let code = line.split("//").next().unwrap();
                let writes = ["stdout()", "stderr()", "print!(", "println!("]
                    .iter()
                    .any(|w| code.contains(w));
                if writes && !code.contains("CrosstermBackend::new(std::io::stdout())") {
                    found.push(format!("{name}:{}: {}", n + 1, line.trim()));
                }
            }
        }
    }
    assert_eq!(found, Vec::<String>::new());
}
