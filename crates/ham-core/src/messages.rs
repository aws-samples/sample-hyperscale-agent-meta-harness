//! The client side of message control: what `ham` needs to send a message to a running Cline and to show what became of
//! it. The wire types are `harness_protocol::messages`; the calls are `ham::message_routes`. This module is pure: the id the client mints, the
//! confirmation of a held message, the words of a status and of a refusal, and the choice between an answer, a message and a follow-up.
//!
//! The words never say "not delivered" of a message whose delivery is unknown, and they never repeat a control character the server sent.

use crate::sanitize::display_line;
use harness_protocol::api::v1::NeedsInputBrief;
use harness_protocol::messages::{
    ConfirmHeld, MessageMode, MessageState, MessageView, RejectReason, SendMessageRequest,
};

pub use harness_protocol::messages::{
    Admission, MessageResponse, MessagesPage, SendMessageResponse, SendOutcome, validate_send,
};

const ALPHABET: &[u8; 32] = b"0123456789ABCDEFGHJKMNPQRSTVWXYZ";

/// A ULID: 48 bits of `ms` (the time) and 80 bits of `random`, 26 characters of Crockford base 32. A time past 48 bits is cut to 48 bits.
pub fn ulid_from(ms: u64, random: [u8; 10]) -> String {
    let mut v: u128 = u128::from(ms & ((1 << 48) - 1));
    for b in random {
        v = (v << 8) | u128::from(b);
    }
    let mut out = [b'0'; 26];
    for slot in out.iter_mut().rev() {
        *slot = ALPHABET[(v & 31) as usize];
        v >>= 5;
    }
    out.iter().map(|b| char::from(*b)).collect()
}

/// A message as the box sends it: the text goes as typed (no trimming, no wrapping). `message_id` is a ULID the client minted
/// ([`ulid_from`]); it is the idempotency key of the send.
pub fn plain(message_id: String, text: &str, mode: MessageMode) -> SendMessageRequest {
    SendMessageRequest {
        model: None,
        fetch_branch: None,
        check: None,
        message_id,
        text: text.to_string(),
        mode,
        confirms: None,
    }
}

/// Issue 1281: `request` asking the run's next turn to run on `model`, an id or an alias of the model list, sent as its full id. The stage
/// checks the id against the run's routes and its approved list again; an id or alias the list does not know is refused here, before anything
/// is sent.
pub fn with_model(
    mut request: SendMessageRequest,
    model: &str,
) -> Result<SendMessageRequest, String> {
    let models = crate::models::builtin();
    // Issue 518: a switch to `latest` mid-run is not offered yet; the word keeps the refusal of a name the list does not know, and nothing is sent.
    if crate::models::is_latest(model) {
        return Err(crate::models::ModelError::Unknown {
            input: model.to_string(),
            from: crate::models::ModelSource::Given,
            known: models.choices(),
        }
        .to_string());
    }
    let resolved = crate::models::resolve_given(models, model).map_err(|e| e.to_string())?;
    request.model = Some(resolved.model.id.clone());
    Ok(request)
}

/// Issue 1393: `request` bringing `branch` of the run's own repository into the session before its text, held to the start's check of one
/// `--fetch-branch` (`direct::check_fetch_branches`, the one `validate_send` runs on the stage): a name that is no branch, `HEAD` and a branch
/// inside the folder `HEAD` are refused here in its words, before anything is sent.
pub fn with_fetch_branch(
    mut request: SendMessageRequest,
    branch: &str,
) -> Result<SendMessageRequest, String> {
    harness_protocol::direct::check_fetch_branches(&[branch.to_string()])
        .map_err(|e| e.to_string())?;
    request.fetch_branch = Some(branch.to_string());
    Ok(request)
}

/// Protocol 1.90.0 (issue 1393): what the line of a sent message adds about the branch it brings in, staged off the request
/// path: pending, the session gets it before the text; failed, the text goes without it and the reason; ready, it is staged.
pub fn stage_words(stage: &harness_protocol::messages::MessageFetchStage) -> String {
    use harness_protocol::messages::FetchStageState;
    let b = &stage.branch;
    match stage.state {
        FetchStageState::Pending => {
            format!("branch {b} is being staged; the session gets it as origin/{b} before the text")
        }
        FetchStageState::Ready => format!("branch {b} is staged"),
        FetchStageState::Failed => format!(
            "branch {b} was not staged ({}); the text goes without it",
            stage
                .detail
                .as_deref()
                .map(display_line)
                .unwrap_or_default()
        ),
    }
}

/// Issue 1354: `request` carrying the check result `json` (the content of `ham say --check-result <file>`, the JSON of `CheckResult` in its
/// camelCase form). A member the type does not name is refused, as control-api refuses it, and the shared validator
/// ([`harness_protocol::messages::validate_check`]) runs before anything is sent; the stage checks it again.
pub fn with_check(
    mut request: SendMessageRequest,
    json: &str,
) -> Result<SendMessageRequest, String> {
    let raw: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("the check result is no JSON: {e}"))?;
    let unknown =
        harness_protocol::messages::unknown_check_members(&serde_json::json!({ "check": raw }));
    if !unknown.is_empty() {
        return Err(format!(
            "the check result has members the protocol does not name: {}",
            unknown.join(", ")
        ));
    }
    let check: harness_protocol::messages::CheckResult =
        serde_json::from_value(raw).map_err(|e| format!("the check result cannot be read: {e}"))?;
    harness_protocol::messages::validate_check(&request.text, &check).map_err(|e| e.to_string())?;
    request.check = Some(check);
    Ok(request)
}

/// Why a message cannot be confirmed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ConfirmError {
    NotConfirmable(MessageState),
}

/// A message the user can send again on purpose: one held after a session change, or one that may have reached Cline.
pub fn is_confirmable(m: &MessageView) -> bool {
    matches!(m.state, MessageState::Held | MessageState::DeliveryUnknown)
}

/// A message nobody has claimed.
pub fn is_withdrawable(m: &MessageView) -> bool {
    m.state.can_withdraw()
}

/// The confirmation of `original`: a new message with a new id that repeats its text and mode and names it and the session the user was
/// shown (`shown_epoch`, the current session of the run). The server refuses it when the message is no longer held or the session
/// changed again.
pub fn confirmation(
    new_id: String,
    original: &MessageView,
    shown_epoch: &str,
) -> Result<SendMessageRequest, ConfirmError> {
    if !is_confirmable(original) {
        return Err(ConfirmError::NotConfirmable(original.state));
    }
    Ok(SendMessageRequest {
        model: None,
        fetch_branch: None,
        // Issue 1354: a confirmed copy carries the check result of the message it replaces.
        check: original.check.clone(),
        message_id: new_id,
        text: original.text.clone(),
        mode: original.mode,
        confirms: Some(ConfirmHeld {
            message_id: original.message_id.clone(),
            epoch: shown_epoch.to_string(),
        }),
    })
}

fn rejected_words(engine: Option<&str>, reason: Option<RejectReason>) -> String {
    let say = |t: &str| crate::engines::say_for(engine, t);
    match reason {
        Some(RejectReason::RunSealed) => "not sent: the run was ending",
        Some(RejectReason::RunCancelled) => "not sent: you stopped the run",
        Some(RejectReason::EngineBusy) => return say("not sent: {engine}'s input queue was full"),
        Some(RejectReason::NoMessageControl) => "not sent: this run cannot take messages",
        Some(RejectReason::ContinuationLimit) => {
            "not sent: the run reached its limit of turns after done"
        }
        Some(RejectReason::Limit) => "not sent: the run reached its message limit",
        None => "not sent",
    }
    .to_string()
}

/// Issue 1257: the words of a pending `next` message to a run the stage holds, stored before its first session
/// ([`held_status_line`]; `{engine}` is the engine's name). Issue 1493: one waiting message goes out with the first prompt, a second one
/// after a turn, so the words do not promise the first prompt to each.
pub const FIRST_PROMPT_WORDS: &str = "waiting for the run to start: one waiting message goes out with {engine}'s first prompt, the others after its turns";

/// Issue 1257: whether `m` was stored before any session of the run took it: the control plane names no session for it (`epoch` absent,
/// session number 0).
pub fn before_first_session(m: &MessageView) -> bool {
    m.epoch.is_none() && m.epoch_no == 0
}

/// Issue 1507: whether `m` waits between two sessions of the run: it is pending, it belongs to no session, and the run has had one.
pub fn waits_for_next_session(m: &MessageView) -> bool {
    m.state == MessageState::Pending && m.epoch.is_none() && m.epoch_no > 0
}

/// Issue 1375: `m` as it is told. Once the session has ended and the next one has not started (`between`, `RunView::between_sessions`) a
/// waiting message waits for that next one, also while the control plane still holds it for the session before.
pub fn as_told(m: &MessageView, between: bool) -> std::borrow::Cow<'_, MessageView> {
    if !between || m.state != MessageState::Pending {
        return std::borrow::Cow::Borrowed(m);
    }
    std::borrow::Cow::Owned(MessageView {
        epoch: None,
        epoch_no: m.epoch_no.max(1),
        ..m.clone()
    })
}

/// Issue 1507: whether `m` waits as a `next` message and was sent as `now`: the service keeps that wish in its `detail`
/// (`message_ledger::ledger::INTERRUPT_WISH`) until a session takes it.
pub fn wants_interrupt(m: &MessageView) -> bool {
    let wish = |d: &str| d.starts_with("sent to interrupt");
    m.state == MessageState::Pending && m.detail.as_deref().is_some_and(wish)
}

/// Issue 1257: [`status_line_for`] for a run the stage holds (an active run with a start condition: `--after`, `--start-at` or the
/// stage's update). A pending `next` message that no session has taken goes out with the run's first prompt, and the words say so
/// ([`FIRST_PROMPT_WORDS`]); every other message keeps the words of [`status_line_for`]. The caller knows the run is held from the run's
/// summary (`startWhen`, `updateWaitSince`); a message with no session on a run that has started keeps the words of a turn end.
pub fn held_status_line(engine: Option<&str>, m: &MessageView, current_epoch_no: u32) -> String {
    if m.state == MessageState::Pending && m.mode == MessageMode::Next && before_first_session(m) {
        return crate::engines::say_for(engine, FIRST_PROMPT_WORDS);
    }
    status_line_for(engine, m, current_epoch_no)
}

/// What the pending row says of a message. `current_epoch_no` is the number of the run's current session (`MessagesPage::epoch_no`), for
/// the words of a held message. The words name the default engine; a run on another engine goes through [`status_line_for`].
pub fn status_line(m: &MessageView, current_epoch_no: u32) -> String {
    status_line_for(None, m, current_epoch_no)
}

/// [`status_line`] for a run on the engine `engine` names (an id of `crate::engines`; `None` and an id this build lacks name the default engine).
pub fn status_line_for(engine: Option<&str>, m: &MessageView, current_epoch_no: u32) -> String {
    let say = |t: &str| crate::engines::say_for(engine, t);
    match m.state {
        MessageState::Pending if waits_for_next_session(m) => match &m.detail {
            Some(wish) if wants_interrupt(m) => {
                format!("waiting for the run's next session; {}", display_line(wish))
            }
            _ => "waiting for the run's next session".into(),
        },
        MessageState::Pending if m.mode == MessageMode::Now || wants_interrupt(m) => {
            say("waiting to interrupt {engine}")
        }
        MessageState::Pending => say("waiting for {engine} to finish its turn"),
        MessageState::Held => format!(
            "held: written to session {}, now session {}; confirm to send it to the new session",
            m.epoch_no, current_epoch_no
        ),
        MessageState::Dispatching => say("{engine} is taking it now"),
        MessageState::Delivered => match (m.delivered_turn, &m.check) {
            (Some(t), _) => format!("delivered in turn {t}"),
            // Issue 1354: a check result the run took as one (a pass, or a result for another head) went to no engine turn.
            (None, Some(c)) => format!(
                "taken as the check result of round {}",
                display_line(&c.round_id)
            ),
            (None, None) => "delivered".into(),
        },
        MessageState::Withdrawn => "withdrawn".into(),
        MessageState::Superseded => "replaced by a confirmed copy".into(),
        MessageState::Rejected => rejected_words(engine, m.reason),
        MessageState::Failed => match m.detail.as_deref().map(display_line) {
            Some(d) if !d.trim().is_empty() => format!("could not be sent: {d}"),
            _ => "could not be sent".into(),
        },
        MessageState::DeliveryUnknown => say(
            "may have reached {engine} (the worker was lost before it said); confirm to send it again",
        ),
    }
}

/// Issue 1233: the words after those of a waiting `next` message while the run's turn retries after a provider failure (`try`, `of`: the
/// run view's `RouteStatus::retry`). The message goes out with the next try of that chain (the worker adds it to the resume prompt).
pub fn retry_chain_words(attempt: u32, of: u32) -> String {
    format!(
        "; the turn retries after a provider failure (try {attempt} of {of}), and the message goes out with the next try"
    )
}

/// Issue 1233: [`status_line_for`], and for a pending `next` message while the run view shows a retry (`retry`, the run view's
/// `RouteStatus::retry`) the same words followed by [`retry_chain_words`]. With no retry, and in every other state or mode, the words are
/// [`status_line_for`]'s, byte for byte.
pub fn status_line_during_retry(
    engine: Option<&str>,
    m: &MessageView,
    current_epoch_no: u32,
    retry: Option<(u32, u32)>,
) -> String {
    status_line_during_retry_for(engine, m, current_epoch_no, retry, false)
}

/// Issue 1281: the words after those of a waiting `next` message that names a model while the run's turn retries after a provider failure.
/// Such a message never rides the next try (agentd keeps it off the resume, whose model is the retry's): it goes out when the turn ends, as
/// a turn of its own on the model it asks for.
pub fn retry_chain_words_for_model(attempt: u32, of: u32) -> String {
    format!(
        "; the turn retries after a provider failure (try {attempt} of {of}), and the message waits for the turn to end, then goes out as a turn of its own on the model it asks for"
    )
}

/// [`status_line_during_retry`] for a message that names a model (`asks_model`, `ham say --model`): during a retry its words end with
/// [`retry_chain_words_for_model`] in place of [`retry_chain_words`]. With `asks_model` false the words are [`status_line_during_retry`]'s.
pub fn status_line_during_retry_for(
    engine: Option<&str>,
    m: &MessageView,
    current_epoch_no: u32,
    retry: Option<(u32, u32)>,
    asks_model: bool,
) -> String {
    let words = status_line_for(engine, m, current_epoch_no);
    match retry {
        Some((attempt, of))
            if m.state == MessageState::Pending
                && m.mode == MessageMode::Next
                && !wants_interrupt(m)
                && !waits_for_next_session(m) =>
        {
            if asks_model {
                format!("{words}{}", retry_chain_words_for_model(attempt, of))
            } else {
                format!("{words}{}", retry_chain_words(attempt, of))
            }
        }
        _ => words,
    }
}

/// Issue 1325: the three words a user sees for a message (`ham watch`, `ham runs --json`): it waits, it reached the engine, or it never went
/// out. The control plane's own state decides ([`shown_of`]); a message whose delivery is unknown is none of the three and keeps its own
/// words ("may have reached {engine}").
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Shown {
    /// `pending`, `held` or `dispatching`: the control plane holds the message and it has not gone out yet.
    Accepted,
    /// `delivered`: agentd sent the prompt to the engine (`deliveredTurn` names the turn).
    Delivered,
    /// `failed`, `rejected`, `withdrawn` or `superseded`, or a delivered message the run's end named as never reached by the engine.
    NeverSent,
    /// `delivery-unknown`: it may have reached the engine; or `delivered` with an end note that says nothing counted whether the engine
    /// reached it ([`EndNote::read_unknown`]).
    Unknown,
}

impl Shown {
    /// The word of the JSON member `shown`.
    pub fn word(self) -> &'static str {
        match self {
            Shown::Accepted => "accepted",
            Shown::Delivered => "delivered",
            Shown::NeverSent => "never-sent",
            Shown::Unknown => "may-have-reached",
        }
    }
}

/// Issue 1325: what the run said at its end about a message it delivered and the engine may not have reached (the notice
/// `message-not-read`; the control plane still holds the message delivered): the run's sentence, and whether nothing counted the engine's
/// runs for it (`read: unknown`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct EndNote<'a> {
    pub text: &'a str,
    /// The run could not count whether the engine reached the message: it may have been read.
    pub read_unknown: bool,
}

/// Issue 1325: the word of a message's stored state ([`Shown`]); `not_reached` is the run's end note about it ([`EndNote`]): a delivered
/// message the run says the engine never reached shows never sent, and one it could not count shows that it may have been read. Review of
/// issue 1325: the record itself says so too. A delivered message whose record holds a `detail` was marked by the run's end (the outcome
/// `not-read`, protocol 1.87.0) and shows never sent with that sentence when no end note is at hand ([`record_note`]), so `ham runs --json`,
/// which reads no events, and `ham watch` agree.
pub fn shown_of(m: &MessageView, not_reached: Option<EndNote<'_>>) -> Shown {
    let not_reached = not_reached.or_else(|| record_note(m));
    match m.state {
        MessageState::Pending | MessageState::Held | MessageState::Dispatching => Shown::Accepted,
        MessageState::Delivered if not_reached.is_some_and(|n| n.read_unknown) => Shown::Unknown,
        MessageState::Delivered if not_reached.is_some() => Shown::NeverSent,
        MessageState::Delivered => Shown::Delivered,
        MessageState::Failed
        | MessageState::Rejected
        | MessageState::Withdrawn
        | MessageState::Superseded => Shown::NeverSent,
        MessageState::DeliveryUnknown => Shown::Unknown,
    }
}

/// Review of issue 1325: the end note the record of a delivered message holds: the run's sentence that the engine never reached it, which
/// agentd's close stored with the outcome `not-read` (`MessageView::detail` of a `delivered` message). `None` for every other message.
pub fn record_note(m: &MessageView) -> Option<EndNote<'_>> {
    if m.state != MessageState::Delivered {
        return None;
    }
    m.detail
        .as_deref()
        .filter(|d| !d.trim().is_empty())
        .map(|text| EndNote {
            text,
            read_unknown: false,
        })
}

/// Issue 1325: why a message never went out, in the client's words: the run's sentence for a message the engine never reached (or may not
/// have reached), from the end note or the record ([`record_note`]), else the words of [`status_line_for`] without their leading
/// `not sent: ` or `could not be sent: `. `None` for a message that is not [`Shown::NeverSent`] and has no end note. Review of issue
/// 1325: the member `why` therefore also holds the run's note for a message shown `may-have-reached` (delivered, and nothing counted
/// whether the engine reached it); only `shown` says whether a message went out, and `why` says why it did not, or may not have, reached
/// the engine.
pub fn never_sent_why(
    engine: Option<&str>,
    m: &MessageView,
    not_reached: Option<EndNote<'_>>,
) -> Option<String> {
    let not_reached = not_reached.or_else(|| record_note(m));
    if m.state == MessageState::Delivered
        && let Some(n) = not_reached
    {
        // The run's own sentence: why the engine never reached it, or why that is not known.
        return Some(display_line(n.text));
    }
    if shown_of(m, not_reached) != Shown::NeverSent {
        return None;
    }
    let words = status_line_for(engine, m, 0);
    let why = words
        .strip_prefix("not sent: ")
        .or_else(|| words.strip_prefix("could not be sent: "))
        .unwrap_or(&words);
    Some(match why {
        "not sent" | "could not be sent" => "it was not sent".to_string(),
        w => w.to_string(),
    })
}

/// Issue 1325: what `ham watch` and `ham runs --json` say of a message after its id: `accepted: <the words of the wait>`, `delivered in turn
/// <n>`, `never sent: <why>`, or the words of a delivery that is unknown. `current_epoch_no` is the run's current session
/// (`MessagesPage::epoch_no`), for the words of a held message.
pub fn shown_line(
    engine: Option<&str>,
    m: &MessageView,
    current_epoch_no: u32,
    not_reached: Option<EndNote<'_>>,
) -> String {
    with_stage(m, shown_line_of(engine, m, current_epoch_no, not_reached))
}

/// Protocol 1.90.0 (issue 1393): `line`, then what became of the branch the message brings in, when it brings one in and the stage has a
/// result (ready, or failed with the reason): `; branch <b> was staged`, `; branch <b> was not staged (<why>)`. A stage that is still
/// pending adds nothing here (the words of [`stage_words`] say it where they are wanted); a message with no branch is `line` unchanged.
pub fn with_stage(m: &MessageView, line: String) -> String {
    use harness_protocol::messages::FetchStageState;
    match &m.fetch_stage {
        Some(s) if s.state == FetchStageState::Ready => {
            format!("{line}; branch {} was staged", display_line(&s.branch))
        }
        Some(s) if s.state == FetchStageState::Failed => format!(
            "{line}; branch {} was not staged ({})",
            display_line(&s.branch),
            s.detail.as_deref().map(display_line).unwrap_or_default()
        ),
        _ => line,
    }
}

fn shown_line_of(
    engine: Option<&str>,
    m: &MessageView,
    current_epoch_no: u32,
    not_reached: Option<EndNote<'_>>,
) -> String {
    match shown_of(m, not_reached) {
        Shown::Accepted => format!("accepted: {}", status_line_for(engine, m, current_epoch_no)),
        Shown::NeverSent => format!(
            "never sent: {}",
            never_sent_why(engine, m, not_reached).unwrap_or_default()
        ),
        Shown::Unknown if m.state == MessageState::Delivered => format!(
            "{}, and {}",
            status_line_for(engine, m, current_epoch_no),
            never_sent_why(engine, m, not_reached).unwrap_or_default()
        ),
        Shown::Delivered | Shown::Unknown => status_line_for(engine, m, current_epoch_no),
    }
}

/// Issue 1325: one message as `ham watch --json` (`run.messages`) and `ham runs --json` (`runs[].messages`) carry it: the id, the mode, the
/// control plane's state, the word a user sees (`shown`), the turn of a delivery, the stored reason of a rejection (`reason`), the client's
/// words of why it never went out (`why`; for a `may-have-reached` message the run's note that it may not have been read,
/// [`never_sent_why`]) and the whole line ([`shown_line`], `status`). No text of the message: the JSON is read by scripts and logs, and the
/// text is the user's own.
pub fn shown_json(
    engine: Option<&str>,
    m: &MessageView,
    current_epoch_no: u32,
    not_reached: Option<EndNote<'_>>,
) -> serde_json::Value {
    let mut v = serde_json::json!({
        "messageId": display_line(&m.message_id),
        "mode": m.mode.word(),
        "state": m.state,
        "shown": shown_of(m, not_reached).word(),
    });
    if let Some(o) = v.as_object_mut() {
        if let Some(t) = m.delivered_turn {
            o.insert("deliveredTurn".into(), serde_json::json!(t));
        }
        if let Some(r) = m.reason {
            o.insert("reason".into(), serde_json::json!(r));
        }
        if let Some(w) = never_sent_why(engine, m, not_reached) {
            o.insert("why".into(), serde_json::json!(w));
        }
        o.insert(
            "status".into(),
            serde_json::json!(shown_line(engine, m, current_epoch_no, not_reached)),
        );
        // Protocol 1.90.0 (issue 1393): the stage of the branch the message brings in, as the control plane holds it.
        if let Some(s) = &m.fetch_stage {
            o.insert("fetchStage".into(), serde_json::json!(s));
        }
    }
    v
}

/// How the box takes a refusal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Refusal {
    /// What the box shows.
    pub text: String,
    /// The text goes back into the box: nothing was stored, and the user may edit it.
    pub restore_text: bool,
    /// The server answered: the send is settled. `false` for an answer that is not one (a gateway error, no answer): the message id is
    /// kept, the row stays as "sending", and the send is reconciled by reading the message with that id; the text is not restored as a
    /// fresh message.
    pub definitive: bool,
}

/// The words of an HTTP answer to a send (`status` 0 stands for no answer at all). `message` is the server's own text, used for the codes
/// this client has no name for.
pub fn explain_refusal(status: u16, code: &str, message: &str) -> Refusal {
    explain_refusal_for(None, status, code, message)
}

/// [`explain_refusal`] for a run on the engine `engine` names (`None` and an id this build lacks name the default engine).
pub fn explain_refusal_for(
    engine: Option<&str>,
    status: u16,
    code: &str,
    message: &str,
) -> Refusal {
    let say = |t: &str| crate::engines::say_for(engine, t);
    let definitive = |text: &str| Refusal {
        text: text.to_string(),
        restore_text: true,
        definitive: true,
    };
    if status == 0 || status >= 500 {
        return Refusal {
            text: "sending; no answer yet, the message is checked again by its id".into(),
            restore_text: false,
            definitive: false,
        };
    }
    match code {
        "no-message-control" => definitive(&say(
            "{engine} is not waiting for an answer; /cancel stops the run and keeps the work",
        )),
        "question-open" => definitive(&say(
            "{engine} is waiting for your answer to a question; answer it (Enter sends the text as the answer)",
        )),
        "run-finished" | "no-live-session" => definitive(
            "the run is finished; Enter prepares a follow-up run from its delivered result",
        ),
        // Issue 1507: the service says that the run makes its test report.
        "run-sealed" if message == crate::session_end::TEST_REPORT_WORDS => {
            definitive(crate::session_end::TEST_REPORT_WORDS)
        }
        // Issues 1507 and 1510: or why the run is closed to messages after a start that could not reach the message ledger.
        "run-sealed"
            if [
                crate::session_end::NOT_OPENED_WORDS,
                crate::session_end::CLOSED_LATER_WORDS,
                crate::session_end::CLOSED_NOW_WORDS,
            ]
            .contains(&message) =>
        {
            definitive(message)
        }
        "run-sealed" => definitive(
            "the run is ending and takes no more messages; its work is delivered when the run ends, and a follow-up run can start from that result then",
        ),
        "too-many-pending" => definitive(&format!(
            "{} {}",
            harness_protocol::messages::MAX_OUTSTANDING_MESSAGES,
            say(
                "messages are waiting for {engine} already; wait for one to be delivered or withdraw one"
            )
        )),
        "rate-limited" => definitive("too many messages in the last minute; wait a moment"),
        "run-limit" => {
            definitive("this run has taken all the messages it can; start a follow-up run")
        }
        "epoch-changed" | "not-held" | "confirm-mismatch" => definitive(
            "the session changed again while you were looking; read the messages and confirm again",
        ),
        "not-found" if status == 404 => definitive("that run or message is no longer there"),
        _ => definitive(&display_line(message)),
    }
}

/// Where Enter goes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SendRoute {
    /// A question waits: the text is its answer (`POST /v1/runs/{runId}/input`, `continue_with_prompt`).
    Answer { request_id: String },
    /// Cline is working: the text is a message (`POST /v1/runs/{runId}/messages`).
    Message,
    /// The run is finished: the text prepares a follow-up run.
    FollowUp,
}

/// The route Enter takes for a run that is `active` (not complete or cleared) with `open_question` (the run list row's `needsInput`).
pub fn route_for(active: bool, open_question: Option<&NeedsInputBrief>) -> SendRoute {
    match (active, open_question) {
        (false, _) => SendRoute::FollowUp,
        (true, Some(q)) => SendRoute::Answer {
            request_id: q.request_id.clone(),
        },
        (true, None) => SendRoute::Message,
    }
}
