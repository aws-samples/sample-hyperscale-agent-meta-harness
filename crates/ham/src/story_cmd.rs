//! `ham lifecycle story <file> [--json]`: the story check of `ham_core::story` on one file of this machine. It prints which
//! parts of a story for a run are there (goal, acceptance criteria, test criteria, edge cases and what must not change) and what to add,
//! and exits 0 whatever the story lacks: the check is advice. A file it cannot read (missing, not a regular file, larger than
//! [`MAX_STORY_BYTES`], not UTF-8 text) ends with the usage code 2 and one line on stderr. It reads the one file and nothing else: no
//! config, no credentials, no network and no model, and a start never runs it.

use ham_core::exit::USAGE;
use ham_core::sanitize::sanitize_line;
use std::io::{Read, Write};
use std::path::Path;

/// The largest story the check reads: 1 MiB, far more than a story holds.
pub const MAX_STORY_BYTES: u64 = 1 << 20;

/// The text of the story at `path`, or the reason it cannot be read (the path printed through [`sanitize_line`]).
pub fn read_story(path: &str) -> Result<String, String> {
    let shown = sanitize_line(path);
    let meta = std::fs::metadata(Path::new(path))
        .map_err(|e| format!("the story {shown} cannot be read: {e}"))?;
    if !meta.is_file() {
        return Err(format!("the story {shown} is not a file"));
    }
    let mut bytes = Vec::new();
    std::fs::File::open(path)
        .and_then(|f| f.take(MAX_STORY_BYTES + 1).read_to_end(&mut bytes))
        .map_err(|e| format!("the story {shown} cannot be read: {e}"))?;
    if bytes.len() as u64 > MAX_STORY_BYTES {
        return Err(format!(
            "the story {shown} holds more than {MAX_STORY_BYTES} bytes; the check reads a story of at most that size"
        ));
    }
    String::from_utf8(bytes).map_err(|_| format!("the story {shown} is not UTF-8 text"))
}

/// Runs the check on `file`; returns the exit code: 0 for every story it read, [`USAGE`] for a file it cannot read.
pub fn run(file: &str, json_out: bool, out: &mut dyn Write, err: &mut dyn Write) -> i32 {
    let text = match read_story(file) {
        Ok(t) => t,
        Err(why) => {
            let _ = writeln!(err, "ham: {why}");
            return USAGE;
        }
    };
    let report = ham_core::story::check(&text);
    if json_out {
        let _ = writeln!(out, "{}", report.json());
    } else {
        let _ = write!(out, "{}", report.text());
    }
    0
}
