//! Issue 1331: the one reader of a prompt that a start line names as a file (`--prompt-file <path>`) or as standard input (`--prompt -`).
//!
//! Linux caps one argument at 131,072 bytes (`MAX_ARG_STRLEN`), so a script's brief longer than that fails at exec before `ham` starts. The
//! parser reads nothing ([`crate::command::DirectArgs::prompt_from`] records the source); `ham` calls [`fill_invocation`] right after the parse,
//! before the configuration, a credential or the network is read. The limit of the prompt is the limit of a request,
//! [`harness_protocol::direct::MAX_REQUEST_BYTES`], counted as the request counts it ([`harness_protocol::direct::event_body_bytes`] of the
//! prompt as a JSON string), not the size of one argument.
//!
//! The reader is given the file opener and the standard input, so its tests need no terminal and no file system:
//! - a regular file whose size is over the limit is refused before a byte of it is read; standard input and any other file are read to at
//!   most one byte past the limit;
//! - the text is kept as it is but for its final line breaks (`\n` and `\r`), as `ham say <runId> -` keeps a message;
//! - an empty or blank source is refused with the source named (a follow-up never opens the editor for it), and text that is not UTF-8 too;
//! - a prompt that the request cannot carry alone is refused with its size as the request counts it, the limit and the way out (`--attach`).
//!
//! What the start builds around the prompt (the rules, the skills, the continue file) is checked once the request is built, by `ham`'s check
//! before the start is sent.

use crate::command::{Command, DirectArgs, Invocation, PromptFrom};
use harness_protocol::direct::{MAX_REQUEST_BYTES, bound_words, event_body_bytes};
use std::fmt;
use std::io::Read;
use std::path::Path;

/// An opened prompt file: its size when it is a regular file (judged before it is read), and the bytes.
pub struct Opened {
    /// The size of a regular file; `None` for a pipe, a device or anything else whose size is not known before it is read.
    pub regular_len: Option<u64>,
    pub reader: Box<dyn Read>,
}

impl fmt::Debug for Opened {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Opened")
            .field("regular_len", &self.regular_len)
            .finish_non_exhaustive()
    }
}

/// Why a prompt source gives no prompt; the text is one sentence that names the source. `ham` shows it as a usage error (exit 2).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PromptError(pub String);

impl fmt::Display for PromptError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}

impl std::error::Error for PromptError {}

/// What to do with a prompt that does not fit.
const WAY_OUT: &str = "keep the prompt short and send the long text as a file with --attach <file>, which ham uploads when it does not fit in the request";

/// Opens `path` on this machine: a folder is refused, a regular file reports its size.
pub fn open_file(path: &Path) -> std::io::Result<Opened> {
    let file = std::fs::File::open(path)?;
    let meta = file.metadata()?;
    if meta.is_dir() {
        return Err(std::io::Error::other("it is a folder, not a file"));
    }
    Ok(Opened {
        regular_len: meta.is_file().then_some(meta.len()),
        reader: Box::new(file),
    })
}

/// Reads the prompt of a start, a `--check` start or a follow-up whose line names a file or standard input into
/// [`DirectArgs::prompt`], and clears the source; every other command, and a prompt given as text, is left as it is.
pub fn fill_invocation(
    inv: &mut Invocation,
    open: &mut dyn FnMut(&Path) -> std::io::Result<Opened>,
    stdin: &mut dyn FnMut() -> Box<dyn Read>,
) -> Result<(), PromptError> {
    let args: &mut DirectArgs = match &mut inv.command {
        Command::StartDirect(d) | Command::CheckStart(d) | Command::Continue(d, _) => d,
        _ => return Ok(()),
    };
    let Some(from) = args.prompt_from.take() else {
        return Ok(());
    };
    args.prompt = read_prompt(&from, open, stdin)?;
    Ok(())
}

/// The prompt that `from` names: `open` opens a file, `stdin` gives standard input. See the module text for what is refused.
pub fn read_prompt(
    from: &PromptFrom,
    open: &mut dyn FnMut(&Path) -> std::io::Result<Opened>,
    stdin: &mut dyn FnMut() -> Box<dyn Read>,
) -> Result<String, PromptError> {
    let source = from.words();
    let reader = match from {
        PromptFrom::File(path) => {
            let opened = open(Path::new(path))
                .map_err(|e| PromptError(format!("{source}: cannot read it: {e}")))?;
            if let Some(len) = opened.regular_len
                && len > MAX_REQUEST_BYTES as u64
            {
                return Err(PromptError(format!(
                    "{source} is {} bytes; the limit of a request is {}, so it cannot be sent as the prompt: {WAY_OUT}",
                    crate::tables::group_digits(len),
                    bound_words()
                )));
            }
            opened.reader
        }
        PromptFrom::Stdin => stdin(),
    };
    let mut bytes = Vec::new();
    reader
        .take(MAX_REQUEST_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|e| PromptError(format!("{source}: cannot read it: {e}")))?;
    if bytes.len() > MAX_REQUEST_BYTES {
        return Err(PromptError(format!(
            "{source} holds more than {}, the limit of a request, so it cannot be sent as the prompt: {WAY_OUT}",
            bound_words()
        )));
    }
    let text = String::from_utf8(bytes).map_err(|e| {
        PromptError(format!(
            "{source} is not UTF-8 text (the byte at offset {} is not); save it as UTF-8",
            e.utf8_error().valid_up_to()
        ))
    })?;
    let text = text.trim_end_matches(['\n', '\r']).to_string();
    if text.trim().is_empty() {
        return Err(PromptError(format!(
            "{source} is empty or blank: the prompt is its text, so write the prompt there"
        )));
    }
    // The prompt as the request counts it: one JSON string, in which a quote, a backslash and a line break count twice.
    let counted = event_body_bytes(&serde_json::to_vec(&text).unwrap_or_default());
    if counted > MAX_REQUEST_BYTES {
        return Err(PromptError(format!(
            "the prompt from {source} is {} bytes as the request counts it ({} bytes of text); the limit of a request is {}. Quotes, backslashes and line breaks count twice: {WAY_OUT}",
            crate::tables::group_digits(counted as u64),
            crate::tables::group_digits(text.len() as u64),
            bound_words()
        )));
    }
    Ok(text)
}
