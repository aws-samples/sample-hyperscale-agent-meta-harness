//! The engine's earlier messages in EVIDENCE.md (issue 1344). `plan-delivery` reads them from the run's stored conversation into the
//! plan's record (`earlierMessages` of `evidence/direct.json`: `messages` oldest first, `cut`, `read` `whole`, `partial` or `failed`), and
//! the packager quotes them in a section of their own after the engine's last message, so a last message that points back ("the table in
//! my previous message") can be checked where the user reads it. A record without the member, or with one of another shape, adds nothing.

use serde::Deserialize;

/// `earlierMessages` of the plan's record, as the packager reads it.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct EarlierMessages {
    /// The engine's messages before its last one, oldest first, as the record holds them.
    pub messages: Vec<String>,
    /// How many older messages did not fit in the record and were left out.
    pub cut: u64,
    /// `whole`, `partial` or `failed`: whether the stored conversation was read whole.
    pub read: Read,
}

/// How much of the stored conversation `plan-delivery` read.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Read {
    #[default]
    Whole,
    Partial,
    Failed,
}

impl EarlierMessages {
    /// The member of the record `v`; `None` when it is absent or of another shape.
    pub fn of_record(v: &serde_json::Value) -> Option<EarlierMessages> {
        serde_json::from_value(v.get("earlierMessages")?.clone()).ok()
    }

    /// The lines of the section for an engine named `name` in run `run_id`, from its heading on, each without its newline; `quote` quotes
    /// one message as EVIDENCE.md quotes the last message.
    pub fn lines(&self, name: &str, run_id: &str, quote: impl Fn(&str) -> String) -> Vec<String> {
        let mut out = vec![
            format!("## {name}'s earlier messages"),
            String::new(),
            format!(
                "These are the messages {name} wrote before its last message, oldest first, as the service read them from the run's \
                 stored conversation when it planned the delivery; {name}'s session can write that record. The messages quoted above are \
                 not repeated here."
            ),
            String::new(),
        ];
        let note = match (self.read, self.cut) {
            (Read::Whole, 0) => None,
            (Read::Whole, n) => Some(format!(
                "{n} older {} did not fit here and {} left out; the chat that `ham watch {run_id}` opens in a terminal holds the whole conversation.",
                if n == 1 { "message" } else { "messages" },
                if n == 1 { "is" } else { "are" },
            )),
            (Read::Partial, n) => Some(format!(
                "Part of the stored conversation could not be read, so messages can be missing here{}; the chat that `ham watch {run_id}` \
                 opens in a terminal holds what is stored.",
                if n == 0 {
                    String::new()
                } else {
                    format!(
                        ", and {n} older {} did not fit",
                        if n == 1 { "message" } else { "messages" }
                    )
                },
            )),
            (Read::Failed, _) => Some(format!(
                "The stored conversation could not be read, so no earlier message is quoted; the chat that `ham watch {run_id}` opens in a \
                 terminal holds what is stored."
            )),
        };
        if let Some(n) = note {
            out.push(n);
            out.push(String::new());
        }
        for m in self.messages.iter().filter(|m| !m.trim().is_empty()) {
            out.push(quote(m));
            out.push(String::new());
        }
        out
    }
}
