//! Issue 1331: the one reader of a prompt that comes from a file (`--prompt-file <path>`) or from standard input (`--prompt -`). It is given
//! the file opener and the standard input, so no test needs a terminal. It keeps the text as it is but for the final line breaks (as
//! `ham say <runId> -` does), refuses an empty, a blank or a non-UTF-8 source with the source named, refuses a regular file over the limit of a
//! request before it reads a byte, reads standard input to at most one byte past the limit, and refuses a prompt that the request cannot carry,
//! counted as the request counts it, with its size, the limit and the way out (`--attach`).
#![allow(clippy::unwrap_used)]

use ham_core::command::{Command, PromptFrom, parse};
use ham_core::prompt_source::{Opened, fill_invocation, open_file, read_prompt};
use harness_protocol::direct::MAX_REQUEST_BYTES;
use std::io::{Cursor, Read};
use std::path::Path;

/// A 200,000-byte text: lines with quotes, backslashes, a tab and a character outside ASCII, then two final line breaks.
fn brief() -> (String, String) {
    let mut body = String::from("Brief é: \"quoted\" and a\\path\tand a tab\n");
    let mut n = 0;
    while body.len() < 199_900 {
        body.push_str(&format!(
            "Line {n}: keep the \"tests\" green; C:\\work is a path.\n"
        ));
        n += 1;
    }
    body.push_str(&"x".repeat(199_997 - body.len()));
    let file = format!("{body}\r\n\n");
    assert_eq!(file.len(), 200_000);
    (file, body)
}

fn from_text(text: &str) -> impl FnMut(&Path) -> std::io::Result<Opened> + '_ {
    move |_| {
        Ok(Opened {
            regular_len: Some(text.len() as u64),
            reader: Box::new(Cursor::new(text.as_bytes().to_vec())),
        })
    }
}

fn no_stdin() -> Box<dyn Read> {
    panic!("standard input is not read for a file")
}

/// The session's scratch folder (`TMPDIR`), else the system's.
fn scratch() -> std::path::PathBuf {
    std::env::var_os("TMPDIR").map_or_else(std::env::temp_dir, std::path::PathBuf::from)
}

fn file(p: &str) -> PromptFrom {
    PromptFrom::File(p.to_string())
}

#[test]
fn i1331_a_200000_byte_file_is_kept_whole_but_for_its_final_line_breaks() {
    let (text, want) = brief();
    let got = read_prompt(&file("brief.md"), &mut from_text(&text), &mut no_stdin).unwrap();
    assert_eq!(got.len(), 199_997);
    assert_eq!(got, want);
}

#[test]
fn i1331_a_200000_byte_standard_input_is_kept_whole_but_for_its_final_line_breaks() {
    let (text, want) = brief();
    let mut stdin = || -> Box<dyn Read> { Box::new(Cursor::new(text.clone().into_bytes())) };
    let mut no_file = |_: &Path| -> std::io::Result<Opened> { panic!("no file is opened") };
    let got = read_prompt(&PromptFrom::Stdin, &mut no_file, &mut stdin).unwrap();
    assert_eq!(got, want);
}

#[test]
fn i1331_the_real_opener_reads_a_file_from_disk() {
    let dir = scratch().join(format!("i1331-reader-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("brief.md");
    let (text, want) = brief();
    std::fs::write(&path, &text).unwrap();
    let from = file(&path.display().to_string());
    assert_eq!(
        read_prompt(&from, &mut open_file, &mut no_stdin).unwrap(),
        want
    );
    // A folder is refused with its path.
    let e = read_prompt(
        &file(&dir.display().to_string()),
        &mut open_file,
        &mut no_stdin,
    )
    .unwrap_err()
    .to_string();
    assert!(
        e.contains(&dir.display().to_string()) && e.contains("folder"),
        "{e}"
    );
    // A path that names nothing is refused with its path.
    let gone = dir.join("missing.md").display().to_string();
    let e = read_prompt(&file(&gone), &mut open_file, &mut no_stdin)
        .unwrap_err()
        .to_string();
    assert!(e.contains(&gone), "{e}");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn i1331_an_empty_or_blank_source_is_refused_with_the_source_named() {
    for text in ["", "\n", "\r\n\n", "   \t \n  \n"] {
        let e = read_prompt(&file("notes/brief.md"), &mut from_text(text), &mut no_stdin)
            .unwrap_err()
            .to_string();
        assert!(e.contains("--prompt-file notes/brief.md"), "{text:?}: {e}");
        assert!(e.contains("empty") || e.contains("blank"), "{text:?}: {e}");
        let mut stdin = || -> Box<dyn Read> { Box::new(Cursor::new(text.as_bytes().to_vec())) };
        let mut no_file = |_: &Path| -> std::io::Result<Opened> { panic!("no file") };
        let e = read_prompt(&PromptFrom::Stdin, &mut no_file, &mut stdin)
            .unwrap_err()
            .to_string();
        assert!(e.contains("standard input (--prompt -)"), "{text:?}: {e}");
    }
}

#[test]
fn i1331_text_that_is_not_utf8_is_refused_with_the_path_named() {
    let bytes = b"fix the \xff\xfe parser\n".to_vec();
    let mut open = |_: &Path| -> std::io::Result<Opened> {
        Ok(Opened {
            regular_len: Some(bytes.len() as u64),
            reader: Box::new(Cursor::new(bytes.clone())),
        })
    };
    let e = read_prompt(&file("brief.bin"), &mut open, &mut no_stdin)
        .unwrap_err()
        .to_string();
    assert!(e.contains("brief.bin") && e.contains("UTF-8"), "{e}");
    let mut stdin = || -> Box<dyn Read> { Box::new(Cursor::new(bytes.clone())) };
    let mut no_file = |_: &Path| -> std::io::Result<Opened> { panic!("no file") };
    let e = read_prompt(&PromptFrom::Stdin, &mut no_file, &mut stdin)
        .unwrap_err()
        .to_string();
    assert!(e.contains("standard input") && e.contains("UTF-8"), "{e}");
}

/// A reader that fails the test when a byte is asked of it.
struct Untouched;

impl Read for Untouched {
    fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
        panic!("a file over the limit is refused before it is read")
    }
}

#[test]
fn i1331_a_regular_file_over_the_limit_is_refused_before_it_is_read() {
    let mut open = |_: &Path| -> std::io::Result<Opened> {
        Ok(Opened {
            regular_len: Some(MAX_REQUEST_BYTES as u64 + 1),
            reader: Box::new(Untouched),
        })
    };
    let e = read_prompt(&file("huge.md"), &mut open, &mut no_stdin)
        .unwrap_err()
        .to_string();
    assert!(e.contains("huge.md"), "{e}");
    assert!(e.contains("6,225,921 bytes"), "the size: {e}");
    assert!(e.contains("6,225,920 bytes"), "the limit: {e}");
    assert!(e.contains("--attach"), "the way out: {e}");
}

#[test]
fn i1331_a_sparse_file_on_disk_over_the_limit_is_refused_without_reading_it() {
    let dir = scratch().join(format!("i1331-sparse-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("sparse.md");
    // A file of 1 GiB that holds no data block: reading it would take seconds and a gigabyte of memory.
    std::fs::File::create(&path)
        .unwrap()
        .set_len(1 << 30)
        .unwrap();
    let started = std::time::Instant::now();
    let e = read_prompt(
        &file(&path.display().to_string()),
        &mut open_file,
        &mut no_stdin,
    )
    .unwrap_err()
    .to_string();
    assert!(
        started.elapsed() < std::time::Duration::from_secs(2),
        "{:?}",
        started.elapsed()
    );
    assert!(e.contains("1,073,741,824 bytes"), "{e}");
    assert!(e.contains("6,225,920 bytes"), "{e}");
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Standard input that never ends, counting what was read.
struct Endless {
    read: std::rc::Rc<std::cell::Cell<usize>>,
}

impl Read for Endless {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        buf.fill(b'a');
        self.read.set(self.read.get() + buf.len());
        Ok(buf.len())
    }
}

#[test]
fn i1331_standard_input_is_read_to_at_most_one_byte_past_the_limit() {
    let count = std::rc::Rc::new(std::cell::Cell::new(0));
    let seen = std::rc::Rc::clone(&count);
    let mut stdin = move || -> Box<dyn Read> {
        Box::new(Endless {
            read: std::rc::Rc::clone(&seen),
        })
    };
    let mut no_file = |_: &Path| -> std::io::Result<Opened> { panic!("no file") };
    let e = read_prompt(&PromptFrom::Stdin, &mut no_file, &mut stdin)
        .unwrap_err()
        .to_string();
    assert!(
        count.get() <= MAX_REQUEST_BYTES + 1 + 64 * 1024,
        "read {} bytes",
        count.get()
    );
    assert!(e.contains("standard input"), "{e}");
    assert!(e.contains("more than 6,225,920 bytes"), "{e}");
    assert!(e.contains("--attach"), "{e}");
}

#[test]
fn i1331_a_prompt_the_request_cannot_carry_is_refused_with_its_size_as_the_request_counts_it() {
    // Under the limit in bytes, over it as the request counts it: a quote is `\"` in the JSON body and each of those two characters is
    // escaped again in the proxy event, so it counts four bytes, and the two quotes around the string four more: 4 * n + 4.
    let text = "\"".repeat(MAX_REQUEST_BYTES / 4);
    assert!(text.len() < MAX_REQUEST_BYTES);
    let e = read_prompt(&file("quotes.md"), &mut from_text(&text), &mut no_stdin)
        .unwrap_err()
        .to_string();
    assert!(e.contains("quotes.md"), "{e}");
    assert!(
        e.contains("6,225,924 bytes as the request counts it"),
        "{e}"
    );
    assert!(e.contains("6,225,920 bytes"), "{e}");
    assert!(e.contains("count twice"), "{e}");
    assert!(e.contains("--attach"), "{e}");
    // The largest prompt that fits alone is read.
    // The largest prompt that fits alone is read: its bytes and the two quotes around it, which count two bytes each.
    let fits = "a".repeat(MAX_REQUEST_BYTES - 4);
    let got = read_prompt(&file("fits.md"), &mut from_text(&fits), &mut no_stdin).unwrap();
    assert_eq!(got.len(), MAX_REQUEST_BYTES - 4);
    let over = "a".repeat(MAX_REQUEST_BYTES - 3);
    let e = read_prompt(&file("over.md"), &mut from_text(&over), &mut no_stdin)
        .unwrap_err()
        .to_string();
    assert!(
        e.contains("6,225,921 bytes as the request counts it"),
        "{e}"
    );
}

#[test]
fn i1331_fill_puts_the_text_in_the_prompt_and_leaves_a_text_prompt_alone() {
    let (text, want) = brief();
    for words in [
        vec!["--prompt-file", "b.md", "--s3-only", "--direct"],
        vec!["--prompt-file", "b.md", "--s3-only", "--direct", "--check"],
        vec![
            "continue",
            "01ARZ3NDEKTSV4RRFFQ69G5FAV",
            "--prompt-file",
            "b.md",
        ],
    ] {
        let mut inv = parse(&words).unwrap();
        fill_invocation(&mut inv, &mut from_text(&text), &mut no_stdin).unwrap();
        let d = match &inv.command {
            Command::StartDirect(d) | Command::CheckStart(d) | Command::Continue(d, _) => d,
            other => panic!("{other:?}"),
        };
        assert_eq!(d.prompt, want, "{words:?}");
    }
    // A prompt given as text, and a command that is no start, read nothing.
    let mut untouched = |_: &Path| -> std::io::Result<Opened> { panic!("nothing is opened") };
    for words in [vec!["fix it", "--s3-only", "--direct"], vec!["runs"]] {
        let mut inv = parse(&words).unwrap();
        let before = inv.clone();
        fill_invocation(&mut inv, &mut untouched, &mut no_stdin).unwrap();
        assert_eq!(inv, before, "{words:?}");
    }
}
