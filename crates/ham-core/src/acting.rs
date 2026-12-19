//! Issue 1396: the role that acted on a run when it is not the run's owner, as `ham watch` shows it. A stage may name controller roles
//! (`CONTROLLER_PRINCIPALS`) that use every run route on any run of the stage; what such a role does on another owner's run is recorded
//! under it, in the optional `actingPrincipalArn` of protocol 1.90.0: on a message it sent ([`message_line`]), on the record of a cancel
//! it made (`CancelRecorded`, [`crate::cancel_note::CancelNote::acting_line`]) and on a run it started from the owner's run
//! ([`started_line`]). Each is told in one plain line, from [`line`], where the record is shown. A record of the run owner's action carries
//! no member and shows nothing new.

use crate::sanitize::sanitize_line;
use harness_protocol::api::v1::RunSummary;
use harness_protocol::messages::MessageView;

/// What the role did.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Acted<'a> {
    /// It cancelled the run.
    Cancel,
    /// It sent the message of this id.
    Message(&'a str),
    /// It started the run from another owner's run (a follow-up, a resume or a retry).
    Start,
}

/// The one line for `what` done by `who` (the acting principal's ARN as the service recorded it): `cancelled by the role <arn>`,
/// `message <id> sent by the role <arn>` or `started by the role <arn>`. The values are shown as one plain line.
pub fn line(what: Acted<'_>, who: &str) -> String {
    let who = sanitize_line(who);
    match what {
        Acted::Cancel => format!("cancelled by the role {who}"),
        Acted::Message(id) => format!("message {} sent by the role {who}", sanitize_line(id)),
        Acted::Start => format!("started by the role {who}"),
    }
}

/// The line of a message a controller sent; `None` for a message of the run's owner, which names no sender.
pub fn message_line(m: &MessageView) -> Option<String> {
    let who = m.acting_principal_arn.as_deref()?;
    Some(line(Acted::Message(&m.message_id), who))
}

/// The line of a run a controller started from another owner's run; `None` for a run its owner started.
pub fn started_line(s: &RunSummary) -> Option<String> {
    let who = s.acting_principal_arn.as_deref()?;
    Some(line(Acted::Start, who))
}
