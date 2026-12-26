//! Whose turn it is to write to the terminal (issue 1509). While the app runs, one writer at a time writes one whole thing: a frame (the clear
//! and the draw that follows), a piece (the clipboard sequence of `/copy`, a notification, the bell, the mouse modes of `/mouse`), or a child
//! that has the terminal (an editor, git). Nothing lands inside a frame, and a piece is never cut.
//!
//! * **The lock.** A frame and a piece each hold the lock of standard output from their first byte to their last. One cursor move of a frame is
//!   several writes, and standard output by itself is locked for one write only. The thread that holds the lock can take it again, so what
//!   ratatui, crossterm and the session write inside a frame passes.
//! * **The turn.** In front of the lock stands [`TURN`], first come, first served. A terminal can take a large copy slowly; the loop then sees that
//!   it is not its turn, puts the frame off and goes on with the keys ([`Place`]). The pieces queue among themselves first ([`PIECES`]), so at
//!   most one of them stands before the loop: a frame waits for the piece that is being written and for none of those behind it.
//! * **The order.** The queue of the pieces, the turn, then the lock, and the lock is never held over an `await`. Inside a frame nothing waits for a thread that
//!   writes: a draw takes only the short locks of the run map and of the backend's version, whose holders write nothing.
//!
//! * **The end.** A terminal may never read again, so nothing at the end waits without a bound ([`end`]): from the end of the session on no piece
//!   begins, and the one that has begun gets [`PARK_WAIT`] to finish and is then given up. For that a piece is written without blocking, through
//!   an open of the terminal of its own ([`own_terminal`]). A frame is written the same way: it stops at a terminal that takes nothing, the loop
//!   keeps its turn, and the rest comes when the terminal takes bytes again ([`Screen`]).
//!
//! `session.rs` writes the terminal modes under the lock: at the start before any other writer runs, around a child inside the loop's turn,
//! at the end after [`end`]. The end and the panic hook take no turn: the thread that panicked may hold it, and after [`end`] nobody writes.

use super::reader::PARK_WAIT;
use rustix::fs::{Mode, OFlags};
use rustix::termios::{QueueSelector, tcflush, tcgetsid};
use std::fs::File;
use std::future::Future;
use std::io::{self, ErrorKind, StdoutLock, Write};
use std::pin::Pin;
use std::sync::PoisonError;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Waker};
use std::time::{Duration, Instant};
use tokio::sync::{Mutex, MutexGuard};

static TURN: Mutex<()> = Mutex::const_new(());
static PIECES: Mutex<()> = Mutex::const_new(());

/// A piece holds the lock of standard output. It is set before its writer asks whether the session has ended, and [`end`] looks at it after the
/// session was marked as ended: so either the writer sees the end, or [`end`] sees the writer.
static WRITING: AtomicBool = AtomicBool::new(false);
/// The piece that is being written has had its time after the end of the session.
static GIVE_UP: AtomicBool = AtomicBool::new(false);

/// The pauses between two tries while the terminal takes nothing: short after it took something, longer while it does not. The first one is far
/// below a millisecond, because a terminal with a small buffer (macOS) is full many times in one frame.
const NAP: Duration = Duration::from_micros(100);
const NAP_MAX: Duration = Duration::from_millis(16);
/// CAN ends a control sequence that is not complete, without what it asks for. BEL would put half a text on the clipboard.
const CANCEL: &[u8] = b"\x18";

/// What ratatui draws to: the terminal until the session ends, and nothing from then on. The `Terminal` shows the cursor again when it is
/// dropped, which by then is the shell's. A frame of which the terminal takes nothing for [`PARK_WAIT`] stops there ([`is_behind`]), so that the
/// loop hears the person's keys. What is left of it comes before the next one, and the loop keeps its turn until then ([`Place::keep`]).
#[derive(Default)]
pub(super) struct Screen {
    bytes: Vec<u8>,
    /// Opened at the first frame.
    terminal: Option<Option<File>>,
}

impl Write for Screen {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.bytes.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        let bytes = std::mem::take(&mut self.bytes);
        if super::session::is_over() {
            return Ok(());
        }
        let mut owed = owed();
        owed.extend_from_slice(&bytes);
        // One frame flushes several times: once it stopped, the rest of it waits for the next one.
        if STOPPED.load(Ordering::SeqCst) {
            return Ok(());
        }
        let terminal = self.terminal.get_or_insert_with(own_terminal).as_mut();
        let taken = put(&mut io::stdout().lock(), terminal, &owed, &stuck)?;
        owed.drain(..taken);
        STOPPED.store(!owed.is_empty(), Ordering::SeqCst);
        Ok(())
    }
}

/// What the terminal has not taken of the last frame, or of the modes around a child: a sequence can be cut there. Only the thread of the loop
/// uses it.
static OWED: std::sync::Mutex<Vec<u8>> = std::sync::Mutex::new(Vec::new());
/// The frame that is being drawn stopped at a terminal that takes nothing.
static STOPPED: AtomicBool = AtomicBool::new(false);

fn owed() -> std::sync::MutexGuard<'static, Vec<u8>> {
    OWED.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether the terminal did not take the whole frame that was drawn last: the person has not seen it.
pub(super) fn is_behind() -> bool {
    STOPPED.swap(false, Ordering::SeqCst)
}

/// Gives the terminal what it takes now of the rest of the last frame, without waiting. True when it has the whole frame.
pub(super) fn catch_up() -> io::Result<bool> {
    let mut owed = owed();
    let taken = put(
        &mut io::stdout().lock(),
        own_terminal().as_mut(),
        &owed,
        &|last| last.elapsed() >= NAP,
    )?;
    owed.drain(..taken);
    Ok(owed.is_empty())
}

/// When the app was asked to end, by a key or a signal.
static ENDING: std::sync::Mutex<Option<Instant>> = std::sync::Mutex::new(None);

/// The app was asked to end [`PARK_WAIT`] ago.
fn ending_is_late(_: Instant) -> bool {
    let ending = *ENDING.lock().unwrap_or_else(PoisonError::into_inner);
    ending.is_some_and(|at| at.elapsed() >= PARK_WAIT)
}

/// The terminal has taken nothing since `last`, [`PARK_WAIT`] ago, or the end is late.
fn stuck(last: Instant) -> bool {
    last.elapsed() >= PARK_WAIT || ending_is_late(last)
}

/// Writes `off`, the modes given back for a child, in the loop's turn. When the terminal is stuck the child is not started (`TimedOut`) and `on`,
/// the same modes taken again, comes before the next frame, because a part of `off` can have been taken.
pub(super) fn put_away(off: &[u8], on: &[u8]) -> io::Result<()> {
    put_modes(off, &stuck).inspect_err(|_| *owed() = [CANCEL, on].concat())
}

/// Writes `on`, the modes taken again after a child. The app needs them, so only its end gives them up.
pub(super) fn put_back(on: &[u8]) -> io::Result<()> {
    put_modes(on, &ending_is_late)
}

fn put_modes(modes: &[u8], give_up: &dyn Fn(Instant) -> bool) -> io::Result<()> {
    let bytes = behind_a_cut(modes);
    let taken = put(
        &mut io::stdout().lock(),
        own_terminal().as_mut(),
        &bytes,
        give_up,
    )?;
    if taken < bytes.len() {
        *owed() = bytes[taken..].to_vec();
        return Err(not_in_time());
    }
    Ok(())
}

/// `bytes`, behind a CAN when the terminal holds a frame that was cut. The rest of that frame goes: a clear comes before the next one.
fn behind_a_cut(bytes: &[u8]) -> Vec<u8> {
    let cut = !std::mem::take(&mut *owed()).is_empty();
    let cancel = if cut { CANCEL } else { &[] };
    [cancel, bytes].concat()
}

fn not_in_time() -> io::Error {
    io::Error::new(ErrorKind::TimedOut, "the terminal did not take it in time")
}

/// The app is to end: from now on a frame has [`PARK_WAIT`] as a whole.
pub(super) fn ending() {
    ENDING
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .get_or_insert_with(Instant::now);
}

/// The right to write to the terminal, until it is dropped.
pub(super) type Turn = MutexGuard<'static, ()>;

/// The turn of a piece, and its place at the head of the pieces.
struct Piece {
    // Dropped in this order: the loop, if it waits, has the turn before the next piece asks for it.
    _turn: Turn,
    _head: MutexGuard<'static, ()>,
}

/// The turn after every piece that was asked for before.
async fn after_the_pieces() -> Piece {
    let head = PIECES.lock().await;
    Piece {
        _turn: TURN.lock().await,
        _head: head,
    }
}

/// The turn and the lock of standard output for one whole frame.
pub(super) struct Frame {
    // Dropped in this order: the lock, then the turn.
    _out: StdoutLock<'static>,
    _turn: Turn,
}

/// The event loop's place among the writers.
#[derive(Default)]
pub(super) struct Place {
    queued: Option<Pin<Box<dyn Future<Output = Turn> + Send>>>,
    mine: Option<Turn>,
}

impl Place {
    /// The terminal for one frame, or `None` while another writer has it: the loop then stands in the queue, and [`Place::wait`] ends when its
    /// turn comes.
    pub(super) fn frame(&mut self) -> Option<Frame> {
        let turn = match self.mine.take() {
            Some(turn) => turn,
            None => self.ask()?,
        };
        Some(Frame {
            _out: io::stdout().lock(),
            _turn: turn,
        })
    }

    /// Whether it is the loop's turn now; the loop then keeps it until it draws or gives it to a child. Else the loop stands in the queue, as
    /// after [`Place::frame`].
    pub(super) fn is_mine(&mut self) -> bool {
        if self.mine.is_none() {
            self.mine = self.ask();
        }
        self.mine.is_some()
    }

    /// Keeps the turn behind a frame that the terminal has not taken whole ([`is_behind`]): nothing may come between its two parts.
    pub(super) fn keep(&mut self, frame: Frame) {
        let Frame {
            _out: out,
            _turn: turn,
        } = frame;
        drop(out);
        self.mine = Some(turn);
    }

    /// The child has ended or could not start: the loop keeps the turn for the frame that follows. A terminal that did not take the hand-over
    /// is owed something, and a piece would come into the middle of it while the loop waits for that piece.
    pub(super) fn after_a_child(&mut self, turn: Turn) {
        self.mine = Some(turn);
    }

    fn ask(&mut self) -> Option<Turn> {
        if self.queued.is_none() {
            if let Ok(turn) = TURN.try_lock() {
                return Some(turn);
            }
            self.queued = Some(Box::pin(TURN.lock()));
        }
        // The first poll takes the place in the queue; `wait` polls again with the waker of the loop.
        let polled = self
            .queued
            .as_mut()?
            .as_mut()
            .poll(&mut Context::from_waker(Waker::noop()));
        match polled {
            Poll::Ready(turn) => {
                self.queued = None;
                Some(turn)
            }
            Poll::Pending => None,
        }
    }

    /// Ends when it is the loop's turn. Dropped before that (another branch of the loop's `select!` was first), it keeps the place.
    pub(super) async fn wait(&mut self) {
        if let Some(queued) = &mut self.queued {
            self.mine = Some(queued.await);
            self.queued = None;
        }
    }

    /// The turn itself, for a child that gets the terminal. A place that was asked for already is the one used.
    pub(super) async fn take(&mut self) -> Turn {
        self.wait().await;
        match self.mine.take() {
            Some(turn) => turn,
            None => TURN.lock().await,
        }
    }
}

/// Writes one piece in a turn of its own, under the lock. It runs on a blocking thread, so a slow terminal holds up no other effect. After the
/// end of the session no piece begins: the terminal is the shell's again.
pub(super) async fn write<F>(piece: F) -> io::Result<()>
where
    F: FnOnce(&mut dyn Write) -> io::Result<()> + Send + 'static,
{
    write_then(piece, || {}).await
}

/// [`write`], and `done` in the same turn once the terminal has taken the whole piece.
pub(super) async fn write_then<F, D>(piece: F, done: D) -> io::Result<()>
where
    F: FnOnce(&mut dyn Write) -> io::Result<()> + Send + 'static,
    D: FnOnce() + Send + 'static,
{
    let turn = after_the_pieces().await;
    tokio::task::spawn_blocking(move || {
        let _turn = turn;
        let mut out = io::stdout().lock();
        let _writing = Writing::begin();
        if super::session::is_over() {
            return Err(io::Error::other("the terminal app has ended"));
        }
        let mut bytes = Vec::new();
        piece(&mut bytes)?;
        let given_up = |_: Instant| GIVE_UP.load(Ordering::SeqCst);
        let mut terminal = own_terminal();
        if put(&mut out, terminal.as_mut(), &bytes, &given_up)? < bytes.len() {
            throw_away(terminal.as_mut());
            return Err(not_in_time());
        }
        done();
        Ok(())
    })
    .await
    .map_err(io::Error::other)?
}

/// [`WRITING`] while it lives, also when the writer panics.
struct Writing;

impl Writing {
    fn begin() -> Self {
        WRITING.store(true, Ordering::SeqCst);
        Self
    }
}

impl Drop for Writing {
    fn drop(&mut self) {
        WRITING.store(false, Ordering::SeqCst);
    }
}

/// A new session: its pieces are written to their end.
pub(super) fn begin() {
    GIVE_UP.store(false, Ordering::SeqCst);
    STOPPED.store(false, Ordering::SeqCst);
    owed().clear();
    *ENDING.lock().unwrap_or_else(PoisonError::into_inner) = None;
}

/// Called once the session is marked as ended: waits until no piece is being written, at most [`PARK_WAIT`], gives the piece up then and waits as
/// long again. False when it still holds the lock of standard output, which only a terminal that is not this process's own can cause: whoever
/// takes the lock then waits with it.
pub(super) fn end() -> bool {
    // The session is ended once by its own end and once more by what is dropped after it: only the first one waits.
    if GIVE_UP.load(Ordering::SeqCst) {
        return !WRITING.load(Ordering::SeqCst);
    }
    if written_within(PARK_WAIT) {
        return true;
    }
    GIVE_UP.store(true, Ordering::SeqCst);
    written_within(PARK_WAIT)
}

fn written_within(limit: Duration) -> bool {
    let began = Instant::now();
    while WRITING.load(Ordering::SeqCst) {
        if began.elapsed() >= limit {
            return false;
        }
        std::thread::sleep(NAP);
    }
    true
}

/// Writes `bytes`, the modes given back, at the end of the session. What a terminal that takes nothing for [`PARK_WAIT`] holds unread is thrown
/// away, so that there is room for them.
pub(super) fn put_last(bytes: &[u8]) -> io::Result<()> {
    let mut out = io::stdout().lock();
    let late = || {
        let began = Instant::now();
        move |_: Instant| began.elapsed() >= PARK_WAIT
    };
    let mut terminal = own_terminal();
    let first = behind_a_cut(bytes);
    if put(&mut out, terminal.as_mut(), &first, &late())? == first.len() {
        return Ok(());
    }
    throw_away(terminal.as_mut());
    if put(&mut out, terminal.as_mut(), bytes, &late())? == bytes.len() {
        return Ok(());
    }
    Err(not_in_time())
}

/// The end only: what the terminal has not taken is thrown away, and the sequence that was cut is cancelled.
fn throw_away(terminal: Option<&mut File>) {
    if let Some(terminal) = terminal {
        let _ = tcflush(&*terminal, QueueSelector::OFlush);
        let _ = terminal.write_all(CANCEL);
    }
}

/// Writes `bytes`, flushes and returns how many of them the terminal took. On this process's own terminal (`terminal`, [`own_terminal`]) it stops
/// when `give_up`, asked with the instant at which the terminal last took something, says so. Anywhere else it writes them all and takes as
/// long as that takes.
fn put(
    out: &mut StdoutLock<'_>,
    terminal: Option<&mut File>,
    bytes: &[u8],
    give_up: &dyn Fn(Instant) -> bool,
) -> io::Result<usize> {
    out.flush()?;
    let Some(terminal) = terminal else {
        out.write_all(bytes)?;
        out.flush()?;
        return Ok(bytes.len());
    };
    let mut rest = bytes;
    let mut nap = NAP;
    let mut last = Instant::now();
    while !rest.is_empty() {
        if give_up(last) {
            break;
        }
        match terminal.write(rest) {
            Ok(0) => return Err(ErrorKind::WriteZero.into()),
            Ok(n) => {
                rest = &rest[n..];
                nap = NAP;
                last = Instant::now();
            }
            Err(e) if e.kind() == ErrorKind::WouldBlock => {
                std::thread::sleep(nap);
                nap = (nap * 2).min(NAP_MAX);
            }
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => return Err(e),
        }
    }
    Ok(bytes.len() - rest.len())
}

/// The terminal that is standard output, opened once more so that a write to it never blocks: the setting belongs to this open alone, and the
/// shell and the frames keep theirs. `None` when standard output is not the controlling terminal of this process.
fn own_terminal() -> Option<File> {
    let session = tcgetsid(io::stdout()).ok()?;
    if session != rustix::process::getsid(None).ok()? {
        return None;
    }
    let flags = OFlags::WRONLY | OFlags::NONBLOCK | OFlags::NOCTTY | OFlags::CLOEXEC;
    let terminal = rustix::fs::open(crate::tty::TTY, flags, Mode::empty()).ok()?;
    Some(File::from(terminal))
}
