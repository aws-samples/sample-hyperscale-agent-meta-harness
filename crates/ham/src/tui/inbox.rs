//! The events the reader sent and the loop has not handled (issue 1509), and what counts among them while a question waits for its frame.
//!
//! A question is anything a key can confirm: the preview of a command or of a hotkey, the offer to retry a run, the change of tags, the question of
//! `f`, the warning about unsent text and the like ([`App::questions`]). A key read before its frame was on the screen was typed for the screen before it, so it answers nothing.

use super::{App, Effect, on_event};
use crossterm::event::{
    Event, KeyCode, KeyEvent, KeyEventKind, KeyModifiers, MouseEvent, MouseEventKind,
};
use std::collections::VecDeque;
use std::time::Instant;
use tokio::sync::mpsc::UnboundedReceiver;
use tokio::sync::mpsc::error::TryRecvError;

type Read = (Event, Instant);

/// The channel of the reader, and in front of it what was taken out while a child waited for the terminal.
pub(super) struct Inbox {
    kept: VecDeque<Read>,
    reader: UnboundedReceiver<Read>,
}

impl Inbox {
    pub(super) fn new(reader: UnboundedReceiver<Read>) -> Self {
        Self {
            kept: VecDeque::new(),
            reader,
        }
    }

    pub(super) fn is_empty(&self) -> bool {
        self.kept.is_empty() && self.reader.is_empty()
    }

    /// The next event; `None` when the reader has ended. Dropped before it is ready, it loses nothing.
    pub(super) async fn recv(&mut self) -> Option<Read> {
        match self.kept.pop_front() {
            Some(first) => Some(first),
            None => self.reader.recv().await,
        }
    }

    /// Puts back what [`Inbox::recv`] or [`Inbox::try_recv`] gave last: it is the next one again.
    pub(super) fn unread(&mut self, first: Read) {
        self.kept.push_front(first);
    }

    pub(super) fn try_recv(&mut self) -> Result<Read, TryRecvError> {
        match self.kept.pop_front() {
            Some(first) => Ok(first),
            None => self.reader.try_recv(),
        }
    }

    /// Ends when the person gives up what waits for the terminal: with Esc or Ctrl-C, or because the reader ended. What was typed or pasted
    /// before that key is dropped with it. Dropped before that (the terminal is free), every event is still there, in its order.
    pub(super) async fn given_up(&mut self) {
        loop {
            if let Some(at) = self.kept.iter().position(|(e, _)| withdraws(e)) {
                let behind = self.kept.split_off(at + 1);
                self.kept
                    .retain(|(e, _)| !matches!(e, Event::Key(_) | Event::Paste(_)));
                self.kept.extend(behind);
                return;
            }
            match self.reader.recv().await {
                Some(read) => self.kept.push_back(read),
                None => return,
            }
        }
    }
}

/// Which questions the person has seen.
#[derive(Default)]
pub(super) struct Seen {
    /// The questions of the last frame that reached the screen ([`App::questions`]).
    drawn: u16,
    /// A question is open that is not on the screen yet.
    unseen: bool,
    /// When the last new question came on the screen.
    at: Option<Instant>,
}

impl Seen {
    /// Whether a question is open that no frame has shown: it was asked since the last one, or the person came back to where it waits.
    pub(super) fn lacks(&mut self, app: &mut App) -> bool {
        let asked = app.take_flush();
        let open = app.questions();
        self.unseen = open != 0 && (self.unseen || asked || open & !self.drawn != 0);
        self.unseen
    }

    /// A frame reached the screen at `at`.
    pub(super) fn drew(&mut self, app: &mut App, at: Instant) {
        if self.lacks(app) {
            app.question_drawn_at(at);
            self.at = Some(at);
            self.unseen = false;
        }
        self.drawn = app.questions();
    }

    /// Whether `event`, read at `at`, was read before an open question was on the screen: the loop can get to it after the frame. A letter that
    /// was read while the frame was written and can only be text is not early: the box keeps it. Neither is what edits the text of a follow-up,
    /// whose panel is written again while the person types (issue 1519).
    pub(super) fn is_early(&mut self, app: &mut App, event: &Event, at: Instant) -> bool {
        let unseen = self.lacks(app);
        if app.edits_beside_follow_up(event) {
            return false;
        }
        if unseen {
            return true;
        }
        app.questions() != 0
            && self.at.is_some_and(|drawn| at < drawn)
            && !matches!(event, Event::Key(key) if app.only_moves_or_types(key))
    }
}

/// Esc and Ctrl-C: neither can confirm a question, both take one away.
pub(super) fn only_withdraws(key: &KeyEvent) -> bool {
    key.code == KeyCode::Esc
        || (key.code == KeyCode::Char('c') && key.modifiers.contains(KeyModifiers::CONTROL))
}

fn withdraws(event: &Event) -> bool {
    matches!(event, Event::Key(key) if key.kind != KeyEventKind::Release && only_withdraws(key))
}

/// A key press or a paste settles a key that is held (`App::held_key_followed_at`): it is handled first, and may ask the question that this
/// event must not answer.
pub(super) fn settle_held(app: &mut App, event: &Event, at: Instant) -> Vec<Effect> {
    match event {
        Event::Key(key) if key.kind != KeyEventKind::Release => app.held_key_followed_at(at),
        Event::Paste(_) => app.held_key_followed_at(at),
        _ => vec![],
    }
}

/// [`on_event`] for an event read before the question that is open was on the screen. Esc and Ctrl-C act, a button that comes up ends its
/// drag, and a resize and the window going or coming back count. A paste is refused with a word. Every other key and every other move of the
/// mouse is dropped.
pub(super) fn before_drawn(app: &mut App, event: Event, at: Instant) -> Vec<Effect> {
    let counts = withdraws(&event)
        || matches!(
            event,
            Event::Resize(..)
                | Event::FocusGained
                | Event::FocusLost
                | Event::Mouse(MouseEvent {
                    kind: MouseEventKind::Up(_),
                    ..
                })
        );
    if counts {
        return on_event(app, event, at).0;
    }
    match event {
        Event::Key(key) => app.key_before_drawn(&key, at),
        Event::Paste(text) => app.paste_before_drawn(&text, at),
        _ => {}
    }
    vec![]
}
