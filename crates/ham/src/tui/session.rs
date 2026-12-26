//! The terminal session guard. One object puts the terminal into the modes the TUI needs and takes every one of
//! them out again on a normal exit, Ctrl-C, SIGTERM (and SIGINT and SIGHUP) and a panic. ratatui's own restore undoes only raw mode and
//! the alternate screen, so a TUI that also turns on bracketed paste, focus events or mouse reports must undo those itself: a terminal
//! left in mouse mode prints escape sequences for every click, and one left in bracketed paste wraps the next program's input. Where the
//! terminal reports support, the session also pushes keyboard enhancement flag 1 on the alternate screen and pops it there.
//!
//! The sequences are pure functions over a writer ([`write_enter`], [`write_restore`]), tested without a terminal; [`TerminalSession`] is the
//! thin part that owns the process-wide state (raw mode, the stdout writes, the panic hook). The modes that are on are recorded in one
//! atomic, so the panic hook, the signal path and `Drop` can each call the restore and only the first one writes.

use ham_core::config::MouseMode;
use std::cell::Cell;
use std::io::{self, Write};
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};
use std::sync::{Mutex, MutexGuard, Once, PoisonError};

/// The terminal modes of a TUI session. `raw` is the tty's line discipline; `keyboard` is flag 1 of the keyboard enhancement flags;
/// the others are DEC private modes written as escape
/// sequences. Given to [`TerminalSession::enter`], `keyboard` is the setting `ui.keyboard_enhancement` (ask the terminal); the session keeps it
/// only when the terminal reports support ([`ask_keyboard`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Modes {
    pub raw: bool,
    pub alt_screen: bool,
    pub paste: bool,
    pub focus: bool,
    pub mouse: bool,
    pub keyboard: bool,
}

const RAW: u8 = 1;
const ALT_SCREEN: u8 = 2;
const PASTE: u8 = 4;
const FOCUS: u8 = 8;
const MOUSE: u8 = 16;
const KEYBOARD: u8 = 32;

impl Modes {
    /// What the TUI uses: raw input, the alternate screen, bracketed paste and focus events, and mouse reports when `mouse`.
    pub const fn tui(mouse: bool) -> Self {
        Self {
            raw: true,
            alt_screen: true,
            paste: true,
            focus: true,
            mouse,
            keyboard: false,
        }
    }

    /// These modes with the keyboard enhancement flag `on` (the setting `ui.keyboard_enhancement` on the way into the session).
    pub const fn with_keyboard(self, on: bool) -> Self {
        Self {
            keyboard: on,
            ..self
        }
    }

    /// The modes of a session from the environment and the config's `mouse` setting (see [`wants_mouse`]).
    pub fn for_session(env: &dyn Fn(&str) -> Option<String>, setting: Option<MouseMode>) -> Self {
        Self::tui(wants_mouse(env, setting))
    }

    fn bits(self) -> u8 {
        [
            (self.raw, RAW),
            (self.alt_screen, ALT_SCREEN),
            (self.paste, PASTE),
            (self.focus, FOCUS),
            (self.mouse, MOUSE),
            (self.keyboard, KEYBOARD),
        ]
        .into_iter()
        .filter(|(on, _)| *on)
        .fold(0, |acc, (_, bit)| acc | bit)
    }

    fn from_bits(bits: u8) -> Self {
        Self {
            raw: bits & RAW != 0,
            alt_screen: bits & ALT_SCREEN != 0,
            paste: bits & PASTE != 0,
            focus: bits & FOCUS != 0,
            mouse: bits & MOUSE != 0,
            keyboard: bits & KEYBOARD != 0,
        }
    }
}

/// Terminals (`TERM_PROGRAM` values) for which `mouse = auto` turns mouse reports on. A name stays on this list only
/// while a PTY scenario, or the Terminal.app row of the Mac lane, shows that it reports clicks the way the TUI reads them;
/// `Apple_Terminal` and a terminal with another name are off under `auto`. The kitty and xterm families are matched by `TERM` when
/// no program name is set (an ssh session forwards `TERM`, not `TERM_PROGRAM`).
const MOUSE_AUTO_TERMINALS: &[&str] = &["iTerm.app", "ghostty", "WezTerm", "vscode"];

/// A switch variable that is on: `1`, `true`, `yes` or `on`, in any case.
fn switch_on(value: &str) -> bool {
    matches!(
        value.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

/// `mouse = auto`: on for a terminal that is known to report the mouse the way the TUI reads it.
fn auto_terminal(env: &dyn Fn(&str) -> Option<String>) -> bool {
    let program = env("TERM_PROGRAM").unwrap_or_default();
    if MOUSE_AUTO_TERMINALS.contains(&program.as_str()) {
        return true;
    }
    program.is_empty() && env("TERM").is_some_and(|t| t.starts_with("xterm") || t.contains("kitty"))
}

/// `HAMH_NO_MOUSE=1` (or `true`, `yes`, `on`): the mouse stays off for this run of `ham`, whatever the config or `/mouse` says.
pub fn mouse_forced_off(env: &dyn Fn(&str) -> Option<String>) -> bool {
    env("HAMH_NO_MOUSE").is_some_and(|v| switch_on(&v))
}

/// Whether the session asks the terminal for mouse reports.
pub fn wants_mouse(env: &dyn Fn(&str) -> Option<String>, setting: Option<MouseMode>) -> bool {
    if mouse_forced_off(env) {
        return false;
    }
    match setting {
        Some(MouseMode::Off) => false,
        Some(MouseMode::On) | None => true,
        Some(MouseMode::Auto) => auto_terminal(env),
    }
}

/// Whether the session pushes the keyboard enhancement flag: `setting` is `ui.keyboard_enhancement`, and `ask` asks the terminal
/// whether it supports the flags. The terminal is not asked while the setting is off.
/// Support is `Ok(true)` only: `Ok(false)` (the terminal answered the attributes query alone) and an error (no answer within crossterm's
/// 2 s, or the terminal could not be written) mean no push.
pub fn ask_keyboard(setting: bool, ask: impl FnOnce() -> io::Result<bool>) -> bool {
    setting && matches!(ask(), Ok(true))
}

/// Mouse reports as press and release (1000), drag (1002) and SGR coordinates (1006). crossterm's own capture also writes all-motion
/// (1003) and the RXVT encoding (1015), which the TUI has no use for.
const MOUSE_ON: &[u8] = b"\x1b[?1000h\x1b[?1002h\x1b[?1006h";
const MOUSE_OFF: &[u8] = b"\x1b[?1006l\x1b[?1002l\x1b[?1000l";

/// Writes the sequences that turn the mouse reports on or off: the same three modes the session starts with,
/// and the same three turned off, so a terminal left in any of them is repaired.
pub fn write_mouse<W: Write>(w: &mut W, on: bool) -> io::Result<()> {
    w.write_all(if on { MOUSE_ON } else { MOUSE_OFF })
}

/// The one-line hint a session that asks for the mouse starts with: the mouse stops the terminal's own selection, and the key that
/// brings it back is Fn in Terminal.app, Option in iTerm2 and Shift in most other terminals.
pub fn selection_hint(env: &dyn Fn(&str) -> Option<String>) -> String {
    let key = match env("TERM_PROGRAM").as_deref() {
        Some("Apple_Terminal") => "Fn",
        Some("iTerm.app") => "Option",
        _ => "Shift",
    };
    format!("mouse is on: hold {key} to select text with the terminal · /mouse off")
}

/// Pushes flag 1 of the keyboard enhancement flags (disambiguate escape codes): Shift-Enter then arrives as `ESC [ 13 ; 2 u` and Alt-Enter as
/// `ESC [ 13 ; 3 u`. Key releases (flag 2) and every key as an escape code (flag 8) are not asked for.
const KEYBOARD_PUSH: &[u8] = b"\x1b[>1u";
/// Pops the flags [`KEYBOARD_PUSH`] pushed.
const KEYBOARD_POP: &[u8] = b"\x1b[<1u";

/// Writes the sequences that turn on every escape-sequence mode of `m` (raw mode is not a sequence). The keyboard flag is pushed right after
/// the alternate screen is entered: the keyboard protocol keeps one stack of flags for the main screen and one for the alternate screen, so
/// the push and the pop of [`write_restore`] both act on the alternate screen's.
pub fn write_enter<W: Write>(w: &mut W, m: &Modes) -> io::Result<()> {
    if m.alt_screen {
        w.write_all(b"\x1b[?1049h")?;
    }
    if m.keyboard {
        w.write_all(KEYBOARD_PUSH)?;
    }
    if m.paste {
        w.write_all(b"\x1b[?2004h")?;
    }
    if m.focus {
        w.write_all(b"\x1b[?1004h")?;
    }
    if m.mouse {
        w.write_all(MOUSE_ON)?;
    }
    Ok(())
}

/// Every private mode the TUI turns on or that a ham of an earlier version could have left on, turned off: all five mouse modes (the TUI
/// writes 1000, 1002 and 1006; crossterm's own capture also wrote 1003 and 1015), focus reports and bracketed paste. The alternate
/// screen is not in the list: leaving or entering it would move what the person sees, and the session enters it next.
const PRE_RESET: &[u8] =
    b"\x1b[?1015l\x1b[?1006l\x1b[?1003l\x1b[?1002l\x1b[?1000l\x1b[?1004l\x1b[?2004l";

/// The start of a session: the pre-reset, then [`write_enter`]. A ham that was killed with SIGKILL cannot restore the terminal, so the
/// window it ran in may still report the mouse and wrap pastes; the next start repairs that before it asks for its own modes.
pub fn write_start<W: Write>(w: &mut W, m: &Modes) -> io::Result<()> {
    w.write_all(PRE_RESET)?;
    write_enter(w, m)
}

/// Writes the sequences that turn off every mode of `m`, in the reverse order of [`write_enter`], then reset the text style and show
/// the cursor. It stands alone: a panic hook has no memory of what was written.
pub fn write_restore<W: Write>(w: &mut W, m: &Modes) -> io::Result<()> {
    if m.mouse {
        w.write_all(MOUSE_OFF)?;
    }
    if m.focus {
        w.write_all(b"\x1b[?1004l")?;
    }
    if m.paste {
        w.write_all(b"\x1b[?2004l")?;
    }
    if m.keyboard {
        w.write_all(KEYBOARD_POP)?;
    }
    if m.alt_screen {
        w.write_all(b"\x1b[?1049l")?;
    }
    w.write_all(b"\x1b[0m\x1b[?25h")
}

/// The modes that are on now, as bits; the first restore takes them (swaps in 0), so the others find nothing to do.
static ACTIVE: AtomicU8 = AtomicU8::new(0);

/// The session has ended and the terminal is the shell's again; a new session clears it.
static OVER: AtomicBool = AtomicBool::new(false);

/// Whether the session has ended: a piece that still waits for its turn is not written then (`turn.rs`). False before the first session.
pub(super) fn is_over() -> bool {
    OVER.load(Ordering::SeqCst)
}

/// The most panic messages of other threads that are kept for the end of the session; the rest are counted.
const PANICS_KEPT: usize = 20;

/// What panicked on other threads while the app had the terminal, or lent it to a child.
#[derive(Default)]
struct Panics {
    texts: Vec<String>,
    more: usize,
}

/// `Some` from the start of a session until the terminal is given back (issue 1509): such a message on standard error would land inside a
/// frame, or on the screen of a child, so it waits here.
static PANICS: Mutex<Option<Panics>> = Mutex::new(None);

fn panics() -> MutexGuard<'static, Option<Panics>> {
    PANICS.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Keeps the message of a panic for the end of the session. False when no session runs: the caller prints it.
fn keep_panic(info: &std::panic::PanicHookInfo<'_>) -> bool {
    let mut held = panics();
    let Some(held) = held.as_mut() else {
        return false;
    };
    if held.texts.len() == PANICS_KEPT {
        held.more += 1;
        return true;
    }
    let thread = std::thread::current();
    let mut text = format!("thread '{}' {info}", thread.name().unwrap_or("<unnamed>"));
    // Filled only when RUST_BACKTRACE asks for it, as in the message of the standard hook.
    let trace = std::backtrace::Backtrace::capture();
    if trace.status() == std::backtrace::BacktraceStatus::Captured {
        text.push_str(&format!("\nstack backtrace:\n{trace}"));
    }
    held.texts.push(text);
    true
}

/// Prints what panicked on other threads during the session, once the terminal is back.
fn print_panics() {
    let Some(held) = panics().take() else { return };
    let mut err = io::stderr().lock();
    for text in held.texts {
        let _ = writeln!(err, "\n{text}");
    }
    if held.more > 0 {
        let _ = writeln!(err, "\nand {} more panics", held.more);
    }
}

thread_local! {
    /// True on the thread that entered the session. A panic on another thread (a spawned effect) does not end the TUI, so it must not
    /// take the terminal out of the modes the still-running loop draws into.
    static ON_TUI_THREAD: Cell<bool> = const { Cell::new(false) };
}

/// Turns the mouse reports on or off for the running session (`/mouse on|off`). The modes that are on follow, so the restore on a normal exit,
/// Ctrl-C, a signal or a panic writes the right sequences. Without an active session nothing is written. `out` is the terminal in the turn of
/// this piece (`turn::write`), so a child that has the terminal has given it back.
pub(super) fn set_mouse(mut out: &mut dyn Write, on: bool) -> io::Result<()> {
    if ACTIVE.load(Ordering::SeqCst) == 0 {
        return Ok(());
    }
    if on {
        ACTIVE.fetch_or(MOUSE, Ordering::SeqCst);
    }
    write_mouse(&mut out, on)
}

/// The terminal took the whole piece of [`set_mouse`], in the same turn. The reports count as on until then: a `/mouse off` that was given up
/// leaves them to the restore.
pub(super) fn mouse_is(on: bool) {
    if !on {
        ACTIVE.fetch_and(!MOUSE, Ordering::SeqCst);
    }
}

/// Takes the terminal out of every mode that is on. Safe to call from the panic hook, a signal path and `Drop`: only the first call
/// finds modes to undo. The messages of panics on other threads come after it.
fn restore_now() -> io::Result<()> {
    let free = end();
    let restored = restore_modes(free);
    print_panics();
    restored
}

/// The session ends: no piece begins any more, and the one that is being written is finished or given up after a bound (`turn.rs`). Whether the
/// lock of standard output is free now.
pub(super) fn end() -> bool {
    OVER.store(true, Ordering::SeqCst);
    super::turn::end()
}

fn restore_modes(free: bool) -> io::Result<()> {
    let bits = ACTIVE.swap(0, Ordering::SeqCst);
    if bits == 0 {
        return Ok(());
    }
    let modes = Modes::from_bits(bits);
    let mut bytes = Vec::new();
    let written = write_restore(&mut bytes, &modes).and_then(|()| {
        if free {
            super::turn::put_last(&bytes)
        } else {
            Err(io::ErrorKind::TimedOut.into())
        }
    });
    if modes.raw {
        // Raw mode is undone even when the write failed (the terminal may be gone).
        let _ = crossterm::terminal::disable_raw_mode();
    }
    written
}

/// Takes the terminal out of the TUI modes for a child that needs it (an editor): what was on is turned off as [`restore_now`] does, and
/// returned so that [`resume`] can turn it on again. `None` when no session is active.
pub(crate) fn suspend() -> io::Result<Option<Modes>> {
    let bits = ACTIVE.load(Ordering::SeqCst);
    if bits == 0 {
        return Ok(None);
    }
    let modes = Modes::from_bits(bits);
    let (mut off, mut on) = (Vec::new(), Vec::new());
    write_restore(&mut off, &modes)?;
    write_start(&mut on, &modes)?;
    // A terminal that does not take them keeps its modes, and the app keeps the terminal: the child is not started.
    super::turn::put_away(&off, &on)?;
    ACTIVE.store(0, Ordering::SeqCst);
    if modes.raw {
        let _ = crossterm::terminal::disable_raw_mode();
    }
    Ok(Some(modes))
}

/// Turns the modes back on after a child (the modes [`suspend`] returned), as [`TerminalSession::enter`] does.
pub(crate) fn resume(modes: Modes) -> io::Result<()> {
    if modes.raw {
        crossterm::terminal::enable_raw_mode()?;
    }
    ACTIVE.store(modes.bits(), Ordering::SeqCst);
    let mut bytes = Vec::new();
    if let Err(e) = write_start(&mut bytes, &modes).and_then(|()| super::turn::put_back(&bytes)) {
        // The app goes on without the modes: the session is not over. No piece is being written in the loop's turn.
        let _ = restore_modes(true);
        return Err(e);
    }
    Ok(())
}

fn install_panic_hook() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(move |info| {
            // The terminal comes back first, so the message prints on the normal screen and stays readable.
            if ON_TUI_THREAD.with(Cell::get) {
                let _ = restore_now();
            } else if keep_panic(info) {
                // The app goes on drawing: the message is printed when the terminal is back.
                return;
            }
            previous(info);
        }));
    });
}

/// The terminal in TUI modes for as long as the value lives. Dropping it, or calling [`TerminalSession::restore`], takes them all out.
#[derive(Debug)]
pub struct TerminalSession {
    _entered: (),
}

impl TerminalSession {
    /// Turns the modes on. If anything fails, the modes already on are turned off before the error is returned.
    pub fn enter(modes: Modes) -> io::Result<Self> {
        install_panic_hook();
        ON_TUI_THREAD.with(|c| c.set(true));
        if modes.raw {
            crossterm::terminal::enable_raw_mode()?;
        }
        // The question goes out once, before the key reader starts, so crossterm stays the one reader of the terminal.
        let modes = modes.with_keyboard(ask_keyboard(
            modes.keyboard,
            crossterm::terminal::supports_keyboard_enhancement,
        ));
        super::turn::begin();
        OVER.store(false, Ordering::SeqCst);
        *panics() = Some(Panics::default());
        // Recorded before the write: a write that fails half way is undone by the same restore.
        ACTIVE.store(modes.bits(), Ordering::SeqCst);
        let mut out = io::stdout().lock();
        if let Err(e) = write_start(&mut out, &modes).and_then(|()| out.flush()) {
            drop(out);
            let _ = restore_now();
            return Err(e);
        }
        Ok(Self { _entered: () })
    }

    /// Turns the modes off now and reports a write error; the drop that follows finds nothing left to do.
    pub fn restore(self) -> io::Result<()> {
        restore_now()
    }
}

impl Drop for TerminalSession {
    fn drop(&mut self) {
        let _ = restore_now();
    }
}

/// Resolves with the number of the first of SIGTERM (15), SIGINT (2) and SIGHUP (1) that the process receives. Raw mode turns off the
/// terminal's own Ctrl-C signal, so SIGINT here comes from `kill`, not from the keyboard (the keyboard's Ctrl-C is a key event).
#[cfg(unix)]
pub async fn wait_for_signal() -> i32 {
    use tokio::signal::unix::{SignalKind, signal};
    let (Ok(mut term), Ok(mut int), Ok(mut hup)) = (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
        signal(SignalKind::hangup()),
    ) else {
        // No handler could be installed: nothing will ever arrive through this path.
        return std::future::pending().await;
    };
    tokio::select! {
        _ = term.recv() => 15,
        _ = int.recv() => 2,
        _ = hup.recv() => 1,
    }
}

/// No signals are caught on other platforms.
#[cfg(not(unix))]
pub async fn wait_for_signal() -> i32 {
    std::future::pending().await
}

/// SIGCONT, which tokio has no name for. The numbers are those of the targets the client is built for; any other target gets no forwarder.
#[cfg(all(
    target_os = "linux",
    any(target_arch = "x86_64", target_arch = "aarch64")
))]
const SIGCONT: Option<i32> = Some(18);
#[cfg(target_os = "macos")]
const SIGCONT: Option<i32> = Some(19);
#[cfg(not(any(
    all(
        target_os = "linux",
        any(target_arch = "x86_64", target_arch = "aarch64")
    ),
    target_os = "macos"
)))]
const SIGCONT: Option<i32> = None;

/// Sends `FocusGained` on `tx` each time the process is continued after a stop (job control: the shell stopped it, something else drew on the
/// terminal, the shell continued it). The program cannot know what the terminal shows after that, which is what the terminal's own focus
/// report tells it too, so the event loop repaints on either. `None` where the platform has no SIGCONT number here or the signal cannot be
/// watched. Call it inside the runtime. The sender is weak, so this never keeps the key channel open: the loop still ends when the key
/// reader ends, and the task ends with the channel.
pub fn forward_continue(
    tx: tokio::sync::mpsc::WeakUnboundedSender<(crossterm::event::Event, std::time::Instant)>,
) -> Option<tokio::task::JoinHandle<()>> {
    #[cfg(unix)]
    {
        use tokio::signal::unix::{SignalKind, signal};
        let mut cont = signal(SignalKind::from_raw(SIGCONT?)).ok()?;
        Some(tokio::spawn(async move {
            while cont.recv().await.is_some() {
                let Some(strong) = tx.upgrade() else { break };
                if strong
                    .send((
                        crossterm::event::Event::FocusGained,
                        std::time::Instant::now(),
                    ))
                    .is_err()
                {
                    break;
                }
            }
        }))
    }
    #[cfg(not(unix))]
    {
        let _ = (tx, SIGCONT);
        None
    }
}

/// The name of a signal number [`wait_for_signal`] returns.
pub fn signal_name(n: i32) -> &'static str {
    match n {
        1 => "SIGHUP",
        2 => "SIGINT",
        15 => "SIGTERM",
        _ => "a signal",
    }
}
