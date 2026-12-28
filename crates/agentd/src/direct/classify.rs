//! The stop classifier. ACP's raw end of the one prompt goes in; the outcome, its frozen label
//! (`DirectOutcome::label`), the telemetry outcome and the specifics come out. It is pure: one unit test per row of the table.
//!
//! The harness records how the engine stopped and says only that. Row 2 is the one row that says the engine reported done, and
//! it does so only when the engine itself ended its turn with a message and left at least one changed file ([`refine`] reads the
//! tree after the end sequence has committed it). Row 15 (`stopped_session_lost`) is set by run-session when no turn-complete
//! arrived, never here.

use crate::acp::{AcpError, Watched};
use crate::direct::engine_stop::{Shape, StopReport};
use harness_protocol::api::internal::FaultHint;
use harness_protocol::common::Usage;
use harness_protocol::direct::{
    DIRECT_TURN, DirectOutcome, HARNESS_STOP_PREFIX, MAX_DIRECT_DETAIL_CHARS, head_chars,
};
use harness_protocol::runtime::TurnOutcome;

/// A prompt the engine answered: its raw stop reason and the usage its response reported, if any.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptDone {
    pub stop_reason: String,
    pub usage: Option<Usage>,
}

/// How the one prompt ended, as the driver saw it.
#[derive(Debug, Default)]
pub struct RawEnd {
    pub watched: Watched<Result<PromptDone, AcpError>>,
    /// agentd wrote `session/cancel` for the prompt (`Activity::cancel_sent`), or the user's cancel was up when it ended (issue 1512).
    pub cancel_sent: bool,
    /// The final message, control characters removed ([`clean_message`]).
    pub message: String,
    /// A failure before the prompt was sent (`initialize`, `session/new`, the model pin, the rules preflight, the startup).
    pub setup_error: Option<String>,
}

/// What the end means: the outcome and its words.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Classified {
    pub outcome: DirectOutcome,
    /// Telemetry only; the machine never branches on it.
    pub turn_outcome: TurnOutcome,
    /// At most 1,000 characters (`MAX_DIRECT_DETAIL_CHARS`), no control character, no secret.
    pub detail: Option<String>,
    pub fault_hint: Option<FaultHint>,
}

/// The text with control characters removed; newlines and tabs stay.
pub fn clean_message(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control() || *c == '\n' || *c == '\t')
        .collect()
}

/// `text` with every one of `secrets` (exact values; those under 8 characters are ignored, they would eat ordinary words)
/// replaced by `<redacted>`. The engine is given session credentials, so a model can print them; none may leave in a
/// message, an error or an event.
///
/// A value is found also with line breaks inside it at any position (`\n`, `\r\n`, raw or as JSON escapes: base64 that a tool wraps at
/// a fixed width) and with the hex digits of a `%XX` in either case ([`harness_core::redact::value_ranges`]); the line breaks around it
/// stay.
///
/// Overlapping matches are replaced as one: a secret that contains another one leaves no tail behind. This builds a matcher
/// per call; a caller that redacts often with the same values keeps one ([`crate::secrets::SecretSet::redact`]).
pub fn redact_known(text: &str, secrets: &[String]) -> String {
    let kept: Vec<String> = secrets
        .iter()
        .filter(|s| s.chars().count() >= 8)
        .cloned()
        .collect();
    replace_ranges(text, harness_core::redact::value_ranges(text, &kept))
}

/// `text` with each of `ranges` (byte ranges on character boundaries, in any order, two can overlap) replaced by `<redacted>`;
/// overlapping ranges are replaced as one.
pub fn replace_ranges(text: &str, mut ranges: Vec<(usize, usize)>) -> String {
    if ranges.is_empty() {
        return text.to_string();
    }
    ranges.sort_unstable();
    let mut out = String::with_capacity(text.len());
    let (mut at, mut open): (usize, Option<(usize, usize)>) = (0, None);
    for (start, end) in ranges {
        match open {
            Some((_, e)) if start < e => open = open.map(|(s, e)| (s, e.max(end))),
            _ => {
                if let Some((s, e)) = open {
                    out.push_str(&text[at..s]);
                    out.push_str("<redacted>");
                    at = e;
                }
                open = Some((start, end));
            }
        }
    }
    if let Some((s, e)) = open {
        out.push_str(&text[at..s]);
        out.push_str("<redacted>");
        at = e;
    }
    out.push_str(&text[at..]);
    out
}

/// `text` with every AWS key ID (`ASIA` or `AKIA` followed by 12 or more capitals and digits) replaced by `<redacted>`. Newlines and
/// the length of everything else stay as they are.
pub fn redact_key_ids(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while !rest.is_empty() {
        let key = ["ASIA", "AKIA"].iter().filter_map(|p| rest.find(p)).min();
        match key {
            Some(i) => {
                let tail = &rest[i..];
                let len = tail
                    .bytes()
                    .take_while(|b| b.is_ascii_uppercase() || b.is_ascii_digit())
                    .count();
                if len >= 16 {
                    out.push_str(&rest[..i]);
                    out.push_str("<redacted>");
                    rest = &tail[len..];
                } else {
                    out.push_str(&rest[..i + 4]);
                    rest = &tail[4..];
                }
            }
            None => {
                out.push_str(rest);
                break;
            }
        }
    }
    out
}

/// A detail line: on one line, control characters replaced by spaces, key IDs redacted, at most 1,000 characters (`MAX_DIRECT_DETAIL_CHARS`;
/// a longer text is cut there with no mark).
pub fn scrub_detail(text: &str) -> String {
    let one_line: String = text
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let out = redact_key_ids(&one_line);
    head_chars(out.trim(), MAX_DIRECT_DETAIL_CHARS).to_string()
}

/// What agentd says of an upload that failed (issue 1514): the store's own words can hold any value, so every form of a secret is hidden before
/// [`scrub_detail`] cuts the text; a cut in front of the hiding leaves a part of a value that no form matches.
pub fn upload_detail(text: &str) -> String {
    scrub_detail(&harness_core::refusal::redact(text))
}

/// The raw ACP stop reason, for a prompt the engine answered.
pub fn stop_reason(raw: &RawEnd) -> Option<String> {
    match &raw.watched {
        Watched::Done(Ok(done)) => Some(done.stop_reason.clone()),
        Watched::Done(Err(AcpError::CancelCameFirst { stop_reason, .. })) => stop_reason.clone(),
        _ => None,
    }
}

/// Issue 1512: whether the prompt ended in a failure (an error, a closed pipe, a silence), not in an answer, a time limit, a failed setup or
/// one of the ends that are the user's cancel already.
pub fn ended_in_failure(raw: &RawEnd) -> bool {
    raw.setup_error.is_none()
        && match &raw.watched {
            Watched::Stalled { .. } => true,
            Watched::Done(Err(e)) => !matches!(
                e,
                AcpError::CancelIgnored
                    | AcpError::CancelWithNoPromptOpen
                    | AcpError::CancelAnsweredAtWork
                    | AcpError::CancelCameFirst { .. }
                    | AcpError::ModelMismatch { .. }
            ),
            _ => false,
        }
}

/// Issue 1512: the user's cancel was up when the prompt ended ([`crate::acp::Activity::cancel_came_first`]), so the cancel is the cause of the
/// end, whatever the engine answered: the end becomes [`AcpError::CancelCameFirst`] with the engine's answer in its words. Only the order
/// decides, never the text of an error. A turn the engine ended itself with a message keeps its end (its work was done), as does an end that
/// is the user's cancel already. A setup that the engine failed after the cancel reads the same way.
pub fn user_cancel_first(raw: &mut RawEnd) {
    let mut error = None;
    let (answer, stop_reason) = match &raw.watched {
        _ if raw.setup_error.is_some() => (raw.setup_error.take().unwrap_or_default(), None),
        Watched::Done(Ok(d)) if d.stop_reason == "cancelled" => {
            raw.cancel_sent = true;
            return;
        }
        Watched::Done(Ok(d)) if d.stop_reason == "end_turn" => {
            if !raw.message.trim().is_empty() {
                return;
            }
            (
                "stop reason \"end_turn\" without a message".to_string(),
                Some(d.stop_reason.clone()),
            )
        }
        Watched::Done(Ok(d)) => (
            format!("stop reason {:?}", d.stop_reason),
            Some(d.stop_reason.clone()),
        ),
        Watched::TimedOut => ("the run reached its time limit".to_string(), None),
        Watched::Stalled { silent } => {
            (format!("no engine output for {} s", silent.as_secs()), None)
        }
        Watched::Done(Err(e)) if ended_in_failure(raw) => {
            error = Some(Box::new(e.clone()));
            (e.to_string(), None)
        }
        Watched::Done(Err(_)) => return,
    };
    raw.watched = Watched::Done(Err(AcpError::CancelCameFirst {
        answer,
        stop_reason,
        error,
    }));
    raw.cancel_sent = true;
}

/// Issue 1512: `detail`, then `note` (it begins in lower case and has no full stop), cut so that the note stays whole. Issue 906: a sentence end
/// is never followed by a semicolon, so the note is a sentence of its own there.
pub fn with_note(detail: &str, note: &str) -> String {
    if !detail.ends_with(['.', '!', '?']) {
        return crate::direct::failover::detail_with_note(detail, note);
    }
    let (first, rest) = note.split_at(note.chars().next().map_or(0, char::len_utf8));
    let note = format!("{}{rest}.", first.to_uppercase());
    let room = MAX_DIRECT_DETAIL_CHARS.saturating_sub(note.chars().count() + 1);
    format!("{} {note}", head_chars(detail, room).trim_end())
}

/// Issue 1512: the failure `words`, or the engine's own stop, came first and the user's cancel followed. An end that is the user's stop (the
/// cancel ended the wait for another try) names the failure it followed; an end that is the failure's keeps its own words, with what the
/// try's own detail says after them (the engine's idle limit), and says that the cancel followed. `None` passes everything through. Pure.
pub fn with_cancel_followed(classified: Classified, words: Option<&str>) -> Classified {
    let Some(words) = words else {
        return classified;
    };
    let own = classified
        .detail
        .as_deref()
        .map(|d| if words.starts_with(d) { words } else { d });
    let what = match classified.outcome {
        DirectOutcome::StoppedProviderError
        | DirectOutcome::StoppedEngineDied
        | DirectOutcome::StoppedSetupFailed
        | DirectOutcome::StoppedSilence
        | DirectOutcome::StoppedOther
        | DirectOutcome::StoppedByUser => "failure",
        _ => "stop",
    };
    let detail = match own {
        _ if classified.outcome == DirectOutcome::StoppedByUser => {
            format!("the user's cancel followed this {what}: {words}")
        }
        own => with_note(
            own.unwrap_or_default(),
            &format!("the user's cancel followed this {what}"),
        ),
    };
    Classified {
        detail: Some(scrub_detail(&detail)),
        ..classified
    }
}

/// Issue 1512: how the detail of a run says that its time limit came between two tries. A later session of the run reads it back
/// ([`waited_for_a_try`]).
const WAITED_FOR_A_TRY: &str =
    "the time limit came before the next try was sent; the try before it failed:";

/// Issue 1512: the time limit ended the stage while the next try after the failure `words` had not been sent. Every other end passes through.
/// Pure.
pub fn with_waiting(classified: Classified, words: Option<&str>) -> Classified {
    match words {
        Some(words) if classified.outcome == DirectOutcome::StoppedTimeout => Classified {
            detail: Some(scrub_detail(&format!("{WAITED_FOR_A_TRY} {words}"))),
            ..classified
        },
        _ => classified,
    }
}

/// Issue 1512: whether a session ended on its time limit between two tries of the prompt, from the detail [`with_waiting`] made. The sentences
/// of the summary can stand before it, so it is looked for anywhere; no other text joins the detail of a time limit.
pub fn waited_for_a_try(outcome: DirectOutcome, detail: Option<&str>) -> bool {
    outcome == DirectOutcome::StoppedTimeout && detail.is_some_and(|d| d.contains(WAITED_FOR_A_TRY))
}

fn classified(
    outcome: DirectOutcome,
    turn_outcome: TurnOutcome,
    detail: Option<String>,
    fault_hint: Option<FaultHint>,
) -> Classified {
    Classified {
        outcome,
        turn_outcome,
        detail: detail.map(|d| scrub_detail(&d)).filter(|d| !d.is_empty()),
        fault_hint,
    }
}

/// What the end sequence measured about the delivered tree. It is the one fact [`refine`] reads besides the classified end.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TreeFacts {
    /// How many files differ between the base commit and the delivered head (what `git.filesChanged` records); `None` when the
    /// harness could not measure it (no base, no worktree, the commit or the diff failed). Unknown is never read as zero.
    pub files_changed: Option<u32>,
}

/// Row 16: a stop the engine called done (row 2) is `stopped_no_changes` when the delivered tree equals the base. ACP has no
/// completion call and a give-up ends its turn exactly like a finished task, so the harness does not read the message. It counts
/// files, and a done claim is one it makes only for a run that left a trace. Every other outcome, and a tree the
/// harness could not measure, passes through unchanged. Pure.
pub fn refine(classified: Classified, tree: TreeFacts) -> Classified {
    if classified.outcome == DirectOutcome::ReportedDone && tree.files_changed == Some(0) {
        return Classified {
            outcome: DirectOutcome::StoppedNoChanges,
            ..classified
        };
    }
    classified
}

/// A provider-error end whose stage found the session disk full is the harness's own stop, and it says so. The prompt ended on
/// error -32603 and the harness measured the disk afterwards (`StageFacts::disk_full`): the checkout mount holds 1 GiB and reports no use,
/// so a full mount looks like a provider fault. The outcome is row 14 (`stopped_other`) with the detail of a stop by the harness, so the run's
/// label says that the harness ended the run and names the disk (`DirectOutcome::label_for`); the telemetry outcome is `failed` and there is no
/// fault hint (no provider is at fault). Every other end, and a provider error with no disk cause, passes through. This is the one place
/// that maps the cause: the stage classifier and the end sequence both call it. Pure.
pub fn with_disk(
    classified: Classified,
    disk: Option<&crate::direct::disk::DiskFull>,
) -> Classified {
    match disk {
        Some(cause) if classified.outcome == DirectOutcome::StoppedProviderError => {
            self::classified(
                DirectOutcome::StoppedOther,
                TurnOutcome::Failed,
                Some(cause.detail()),
                None,
            )
        }
        _ => classified,
    }
}

/// Every other end, and a provider error with no such note, passes through. The stage classifier and the end sequence both call it.
/// Pure.
pub fn with_off_list(classified: Classified, note: Option<&str>) -> Classified {
    match note {
        Some(note) if classified.outcome == DirectOutcome::StoppedProviderError => {
            let detail = crate::direct::failover::detail_with_note(
                classified.detail.as_deref().unwrap_or_default(),
                note,
            );
            Classified {
                detail: Some(scrub_detail(&detail)),
                ..classified
            }
        }
        _ => classified,
    }
}

/// Issue 1397: the room a content-filter stop's detail leaves for the sentences the summary puts before it (`Ran on <model> after <n>
/// switches.`, the sentence of the lowered effort, the outage sentence and one sentence of a wait for the user; together at most 295
/// characters for a model id of up to 80), so that `summary.json`'s detail, cut at [`MAX_DIRECT_DETAIL_CHARS`], keeps the whole
/// sentence of [`continue_hint`].
pub const CONTINUE_HINT_LEAD_ROOM: usize = 300;

/// Issue 1397: the sentence that names the command which goes on from the run's code on another model. `ham continue` with no prompt opens an
/// editor only in a terminal, so the command carries a prompt; agentd does not read the model catalog, so the alias is a placeholder.
pub fn continue_hint(run_id: &str) -> String {
    format!(
        "To go on from this run's code on another model: ham continue {run_id} --model <alias> '<prompt>'; ham models lists the aliases."
    )
}

/// Issue 1397: a provider-error stop at a content filter with no model left to move the session to
/// ([`crate::direct::engine_stop::StageFacts::content_filter_stop`]) names the command that goes on from the run's code on another model
/// ([`continue_hint`]) after its own words. `off_list` is the note of [`with_off_list`] that the same stop may carry (issue 1281); it stays
/// whole between the provider's words and the sentence. Only the provider's words are cut, so that the whole detail holds at most
/// [`MAX_DIRECT_DETAIL_CHARS`] less [`CONTINUE_HINT_LEAD_ROOM`] characters. Every other end, and a provider error that is no such stop, passes
/// through. The end sequence calls it after [`with_off_list`]. Pure.
pub fn with_continue_hint(
    classified: Classified,
    off_list: Option<&str>,
    content_filter_stop: bool,
    run_id: &str,
) -> Classified {
    if !content_filter_stop || classified.outcome != DirectOutcome::StoppedProviderError {
        return classified;
    }
    let max = MAX_DIRECT_DETAIL_CHARS.saturating_sub(CONTINUE_HINT_LEAD_ROOM);
    let said = scrub_detail(classified.detail.as_deref().unwrap_or_default());
    // The provider's words without the note `with_off_list` put after them, so that the note is not cut with them.
    let note = off_list
        .map(scrub_detail)
        .and_then(|n| Some((said.strip_suffix(n.as_str())?.to_string(), n)));
    let hint = continue_hint(run_id);
    let (said, tail) = match note {
        // A note longer than the room left (an approved list of many long ids) is cut at its end; the sentence stays whole.
        Some((head, n)) => (
            head.trim_end_matches([';', ' ']).to_string(),
            format!(
                "{} {hint}",
                head_chars(&n, max.saturating_sub(hint.chars().count() + 1)).trim_end()
            ),
        ),
        None => (said, hint),
    };
    let room = max.saturating_sub(tail.chars().count() + 2);
    let head = head_chars(&said, room).trim_end();
    let detail = match head {
        "" => tail,
        h if h.ends_with(['.', '!', '?']) => format!("{h} {tail}"),
        h => format!("{h}; {tail}"),
    };
    Classified {
        detail: Some(scrub_detail(&detail)),
        ..classified
    }
}

/// Row 8, read with the facts of the attempt: a prompt the engine ended `cancelled` with no cancel from agentd is its own brake,
/// so the fault hint carries the shape of [`StopReport`] (`loop-guard`, `mistake-limit` or `unexplained`),
/// no transport, and the detail names what the last calls looked like. Every other outcome passes through unchanged. Pure.
pub fn refine_engine_stop(classified: Classified, report: &StopReport) -> Classified {
    if classified.outcome != DirectOutcome::StoppedEngineCancelled {
        return classified;
    }
    Classified {
        detail: Some(scrub_detail(&engine_stop_detail(Some(&report.describe())))),
        fault_hint: Some(engine_stop_hint(report.shape)),
        ..classified
    }
}

/// The detail of row 8: what the harness saw, never a cause it did not see.
fn engine_stop_detail(shape: Option<&str>) -> String {
    match shape {
        Some(s) => format!(
            "the engine ended the prompt cancelled with no cancel request ({s}); agentd did not change the model because of it"
        ),
        None => "the engine ended the prompt cancelled with no cancel request; agentd did not change the model because of it".into(),
    }
}

/// The hint of row 8: the shape word of `engine_stop` and no transport fault (a cut model stream never ends `cancelled`).
fn engine_stop_hint(shape: Shape) -> FaultHint {
    FaultHint {
        code: Some(shape.word().into()),
        ..FaultHint::default()
    }
}

/// A stop a module of the seam asked for (`TurnVote::Stop`, `crate::direct::hooks`): the run ends here as a "stopped" row, with
/// the module's words as the detail (one scrubbed line, at most 1,000 characters). It uses row 14 (`stopped_other`): the harness records
/// that it ended the run and why, and says nothing about the work. Pure.
pub fn stopped_by_module(detail: &str) -> Classified {
    classified(
        DirectOutcome::StoppedOther,
        TurnOutcome::Completed,
        Some(detail.to_string()),
        None,
    )
}

/// agentd could not write `summary.json` for a run the engine ended with a message.
/// The harness owns the end state of the run, and a done it could not record is not one it can claim: the run ends on row 14
/// (`stopped_other`) with the harness's own stop sentence, and `DirectOutcome::label_for` reads "<engine> stopped: the harness ended the
/// run (agentd could not write summary.json: <why>)". The telemetry outcome is `failed`. No new outcome and no new label text. Pure.
pub fn summary_not_written(why: &str) -> Classified {
    classified(
        DirectOutcome::StoppedOther,
        TurnOutcome::Failed,
        Some(format!(
            "{HARNESS_STOP_PREFIX} agentd could not write summary.json: {}. The end of the run is not recorded; what the engine did is in the repository.",
            scrub_detail(why).trim_end_matches('.')
        )),
        None,
    )
}

/// agentd could not commit or bundle the checkout of a run the engine ended with a message, because the repository in it is no longer the one
/// the run started with. The engine owns the checkout for
/// the whole run, and a program its settings name would start in agentd's own `git add`, so agentd runs no git there. The harness owns the end
/// state of the run, and a done it cannot deliver is not one it claims: the run ends on row 14 (`stopped_other`) with the harness's own stop
/// sentence, as [`summary_not_written`] does. The telemetry outcome is `failed`. No new outcome and no new label text. Pure.
pub fn repository_not_trusted(why: &str) -> Classified {
    classified(
        DirectOutcome::StoppedOther,
        TurnOutcome::Failed,
        Some(format!(
            "{HARNESS_STOP_PREFIX} agentd did not commit or bundle the checkout: {}. What the engine did is in the checkout and in the last snapshot, if one was taken.",
            scrub_detail(why).trim_end_matches('.')
        )),
        None,
    )
}

/// What a run the engine ended with a message ends as when agentd did not put the git settings back, or found the checkout changed
/// before its commit, and so ran no git in it. `run` is the run's id, for a command the words name.
pub fn no_git(why: &crate::direct::git_settings::NotPutBack, run: &str) -> Classified {
    use crate::direct::git_settings::{NotPutBack, reason};
    match why {
        NotPutBack::Refused { file, secs, .. } => settings_write_refused(file, *secs, run),
        NotPutBack::NoAnswer { secs, .. } => settings_write_unanswered(*secs, run),
        NotPutBack::Other(e) => repository_not_trusted(&reason(e)),
    }
}

/// Issue 921: a try of agentd's own write of the git settings had not answered when the bound of the repeat ran out (`secs` seconds,
/// `git_settings::put_back`), so agentd ran no git in the checkout of a run the engine ended with a message. As
/// [`settings_write_refused`], with the words of a storage that did not answer: row 14 (`stopped_other`), and `DirectOutcome::label_for`
/// reads "<engine> stopped: the harness ended the run (the session's storage did not answer the write of the git settings for <secs>
/// s; agentd did not commit or bundle the checkout)". Nothing says that the repository changed. Pure.
pub fn settings_write_unanswered(secs: u64, run: &str) -> Classified {
    classified(
        DirectOutcome::StoppedOther,
        TurnOutcome::Failed,
        Some(format!(
            "{HARNESS_STOP_PREFIX} the session's storage did not answer the write of the git settings for {secs} s; agentd did not commit or bundle the checkout. What the engine did is in the checkout and in the newest copy, if one was saved: ham pull {run} --snapshot downloads it."
        )),
        None,
    )
}

/// The session's storage refused agentd's own write of a git settings file (`file`: `.git/config` or `.git/info/attributes`)
/// with errno 28 at every try for `secs` seconds (`git_settings::put_back`), so agentd ran no git in the checkout of a run the engine
/// ended with a message. The storage refused a write. Nothing says that the repository changed, and these words
/// do not say it. The run ends on row 14 (`stopped_other`) with the harness's own stop sentence, as [`repository_not_trusted`] does,
/// and `DirectOutcome::label_for` reads "<engine> stopped: the harness ended the run (the session's storage refused the write of
/// <file> for <secs> s; agentd did not commit or bundle the checkout)". The detail names the command that downloads the newest copy
/// of `run`. The telemetry outcome is `failed`. No new outcome and no new label text. Pure.
pub fn settings_write_refused(file: &str, secs: u64, run: &str) -> Classified {
    classified(
        DirectOutcome::StoppedOther,
        TurnOutcome::Failed,
        Some(format!(
            "{HARNESS_STOP_PREFIX} the session's storage refused the write of {file} for {secs} s; agentd did not commit or bundle the checkout. Each try was answered with no space left on device. What the engine did is in the checkout and in the newest copy, if one was saved: ham pull {run} --snapshot downloads it."
        )),
        None,
    )
}

/// The one sentence of a conflict on an end-of-run object: `the object <object> already existed before agentd wrote it`. `object` is
/// the key below `runs/<run>/agents/direct/` (`turns/1/bundle`, `turns/1/summary.json`, `turns/1/test-report.json`).
pub fn upload_conflict_text(object: &str) -> String {
    format!("the object {object} already existed before agentd wrote it")
}

/// An object the end sequence writes once (`If-None-Match: *`) was already in the bucket when agentd came to write it (S3's 412, and
/// for a retry after a lost answer the HEAD showed that it is not agentd's own bytes). What a reader finds under that key is not
/// agentd's record until agentd has written its own object over it, which the end sequence does after it recorded the conflict. The run
/// ends on row 14 (`stopped_other`) with the harness's own stop sentence, and `DirectOutcome::label_for` reads "<engine> stopped: the
/// harness ended the run (the object <object> already existed before agentd wrote it)". The telemetry outcome is `failed`. No new
/// outcome and no new label text. Pure.
pub fn upload_conflict(object: &str) -> Classified {
    classified(
        DirectOutcome::StoppedOther,
        TurnOutcome::Failed,
        Some(format!(
            "{HARNESS_STOP_PREFIX} {}. This process did not write it.",
            upload_conflict_text(object)
        )),
        None,
    )
}

/// The sentence a final error carries when agentd's own object could not be written over the foreign one at an end-of-run key:
/// `agentd's own object could not be written over it: <why>`. `why` is scrubbed.
pub fn not_replaced_text(why: &str) -> String {
    format!(
        "agentd's own object could not be written over it: {}",
        upload_detail(why)
    )
}

/// The `turn.progress` event of a conflict (kind `upload-conflict`): the object and one plain sentence, never the body of either
/// object. It is posted before agentd writes its own object over the foreign one.
pub fn upload_conflict_payload(object: &str) -> serde_json::Value {
    serde_json::json!({
        "turn": DIRECT_TURN,
        "kind": "upload-conflict",
        "object": object,
        "text": format!(
            "The object {object} already existed in the run's bucket before agentd wrote it. agentd records this and then writes its own object over it; the bucket keeps the earlier one as an earlier version."
        ),
    })
}

/// The one rule that turns a raw end into an outcome. Pure.
pub fn classify(raw: &RawEnd) -> Classified {
    use DirectOutcome as O;
    use TurnOutcome as T;
    // Row 1: nothing was asked of the model.
    if let Some(e) = &raw.setup_error {
        return classified(O::StoppedSetupFailed, T::Failed, Some(e.clone()), None);
    }
    match &raw.watched {
        Watched::Done(Err(e @ AcpError::ModelMismatch { .. })) => {
            classified(O::StoppedSetupFailed, T::Failed, Some(e.to_string()), None)
        }
        // Row 9: the user's cancel the harness wrote, and the prompt it was written to never answered within the grace; or the driver
        // ended the run for that cancel itself where nothing waited for an answer (issue 1026); or the prompt ended another way after the
        // user's cancel (issue 1512). The detail says which.
        Watched::Done(Err(
            e @ (AcpError::CancelIgnored
            | AcpError::CancelWithNoPromptOpen
            | AcpError::CancelAnsweredAtWork
            | AcpError::CancelCameFirst { .. }),
        )) => classified(O::StoppedByUser, T::Cancelled, Some(e.to_string()), None),
        // Row 10: a JSON-RPC error answering the prompt, after the engine's own retries, or the stop with which an engine says that the
        // provider's content filter blocked the response (issue 1151, `AcpError::EngineBlocked`).
        Watched::Done(Err(e @ (AcpError::Rpc { .. } | AcpError::EngineBlocked { .. }))) => {
            classified(
                O::StoppedProviderError,
                T::Failed,
                Some(e.to_string()),
                e.fault_hint(),
            )
        }
        // Row 11: the process closed its output or broke the protocol.
        Watched::Done(Err(e)) => classified(
            O::StoppedEngineDied,
            T::Failed,
            Some(e.to_string()),
            e.fault_hint(),
        ),
        // Row 12: no output for the silence limit.
        Watched::Stalled { silent } => {
            let secs = u32::try_from(silent.as_secs()).unwrap_or(u32::MAX);
            classified(
                O::StoppedSilence,
                T::Failed,
                Some(format!("provider stall: no engine output for {secs} s")),
                Some(FaultHint {
                    code: Some("stall".into()),
                    silent_s: Some(secs),
                    ..FaultHint::default()
                }),
            )
        }
        // Row 13: the deadline.
        Watched::TimedOut => classified(O::StoppedTimeout, T::TimedOut, None, None),
        Watched::Done(Ok(done)) => match done.stop_reason.as_str() {
            // Rows 2 and 3.
            "end_turn" if raw.message.trim().is_empty() => {
                classified(O::StoppedNoMessage, T::Completed, None, None)
            }
            "end_turn" => classified(O::ReportedDone, T::Completed, None, None),
            // Rows 4 to 6.
            "max_tokens" => classified(O::StoppedMaxTokens, T::Completed, None, None),
            "max_turn_requests" => classified(O::StoppedMaxRequests, T::Completed, None, None),
            "refusal" => classified(O::StoppedRefusal, T::Completed, None, None),
            // Row 7: the harness asked for the cancel.
            "cancelled" if raw.cancel_sent => {
                classified(O::StoppedByUser, T::Cancelled, None, None)
            }
            // Row 8: nobody asked. On the pinned engine it is the engine's own brake (the loop guard after five identical calls in a
            // row, the mistake limit after six failed calls in a row) and never a cut model stream: a transport fault is not
            // claimed, and the shape is named only when the facts of the attempt are known ([`refine_engine_stop`]). It moves no
            // route and no model.
            "cancelled" => classified(
                O::StoppedEngineCancelled,
                T::Failed,
                Some(engine_stop_detail(None)),
                Some(engine_stop_hint(Shape::Unexplained)),
            ),
            // Row 14.
            other => classified(
                O::StoppedOther,
                T::Completed,
                Some(format!("stop reason {other:?}")),
                None,
            ),
        },
    }
}
