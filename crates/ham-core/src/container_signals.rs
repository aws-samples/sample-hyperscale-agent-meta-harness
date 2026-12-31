//! The container signals: the list that decides whether a repository keeps its session on the microVM.
//!
//! The Instances machine has no Linux capabilities, so the container helper of the worker (`newuidmap`) fails there and a repository whose
//! checks start containers (Testcontainers, docker compose) cannot run them. The microVM can. The machine of a run is chosen once, when its
//! session starts, so the repository decides it from what the repo-gateway finds in the staged files:
//!
//! - `auto` keeps a repository with a signal on the microVM, whatever the stage's own policy says;
//! - an explicit `instances` request for such a repository ends the run before any machine starts, with [`instances_refusal`];
//! - a repository with no signal keeps the choice it had before, which for Rust work is an Instances machine.
//!
//! A signal is one line of text, `<files>`, `<files> contains <text>` or `<files> runs <command>`. `<files>` is a comma-separated list of
//! patterns. A pattern with no
//! slash names a file at any depth (`pom.xml` is `pom.xml` and `services/api/pom.xml`); a pattern with a slash, or one that starts with `./`,
//! is read from the root of the repository (`.ham/test-command`, `./pom.xml`, `deploy/**/*.yml`). `*` stands for characters inside one folder
//! name, `?` for one such character, `**/` for any number of folders. `contains <text>` asks for the text in the file, with no regard to the
//! case of ASCII letters. `runs <command>` reads each line of the file as a line of a test command file is read (a blank line and a `#`
//! comment are passed over, a leading `setup:` is taken off) and asks for the command as one word of the line, as written: the words are
//! split at spaces and at `;`, `&`, `|`, `(`, `)`, `<`, `>` and the backquote, with quote marks taken off their ends, and a word that is an
//! absolute path counts by its last part (`/usr/bin/docker`). A word of a file name (`tests/test_dockerfile.py`) is no command. A signal with
//! neither is a file name alone. A signal that reads files reports the first line that matched, redacted and cut ([`MAX_LINE_CHARS`]).
//!
//! The list is the start option `--container-signals` of one run, else the user's setting `run.container_signals`; it rides in the request as
//! `compute.containerSignals`. Absent means
//! [`DEFAULT_SIGNALS`]. The entry `default` stands for the default list inside a longer one, so a list that adds one line keeps the later
//! improvements of the defaults; an empty list turns every signal off. The setting is one line of entries separated by `;` ([`parse_setting`]).
//!
//! The grammar, the defaults and the matcher live here and not in the wire crate: the wire carries only the list of lines. Nothing here reads
//! a file or the network; [`find_in`] takes the paths of the repository and a function that reads the files it asks for, and the pieces it is made of
//! ([`Signal::candidates`], [`Signal::text`], [`holds`]) are public for a caller that reads asynchronously.

use serde::{Deserialize, Serialize};

/// The signals in force when the user's list is absent. A signal is a line of the grammar above, in its normal form.
///
/// The first six lines are the dependency of a Testcontainers library in the build files of Java and Kotlin (Maven, Gradle, version
/// catalogs, sbt), Go, Python, Node, .NET and Rust. The seventh adds Ruby, PHP and Elixir. The eighth is a compose file by name, and the last two
/// are the project's own test command when a line of it runs `docker` or `docker-compose`. Lock files are not signals: their entries are
/// often transitive.
pub const DEFAULT_SIGNALS: [&str; 10] = [
    "pom.xml, *.gradle, *.gradle.kts, *.versions.toml, build.sbt contains testcontainers",
    "go.mod contains testcontainers",
    "requirements*.txt, requirements*.in, constraints*.txt, pyproject.toml, setup.py, setup.cfg, Pipfile, environment.yml contains testcontainers",
    "package.json contains testcontainers",
    "*.csproj, *.fsproj, *.vbproj, Directory.Packages.props, Directory.Build.props, packages.config, paket.dependencies contains testcontainers",
    "Cargo.toml contains testcontainers",
    "Gemfile, composer.json, mix.exs contains testcontainers",
    "docker-compose.yml, docker-compose.yaml, docker-compose.*.yml, docker-compose.*.yaml, compose.yml, compose.yaml, compose.*.yml, compose.*.yaml",
    ".ham/test-command runs docker",
    ".ham/test-command runs docker-compose",
];

/// The word that stands for [`DEFAULT_SIGNALS`] inside a list.
pub const DEFAULT_WORD: &str = "default";

/// The word of the setting that means an empty list.
pub const NONE_WORD: &str = "none";

/// Issue 637: the word the service writes before and behind the entries of an `auto` run. Between the two an entry counts only where the
/// repository holds a Cargo.toml, and the closing word matches the Cargo.toml itself, so the first match of the list says whether the work is
/// Rust and, when it is, whether it uses containers: what a signal between the two found starts with the word. A gateway of an earlier release reads it as a file name that nothing has.
pub const RUST_WORD: &str = "rust-repository";

/// How many files whose content is asked for are read in one call of the `read` function of [`find_in`]. This bounds the memory of one read, not the
/// decision: every candidate file is read.
pub const READ_BATCH: usize = 32;

const CONTAINS: &str = " contains ";
const RUNS: &str = " runs ";
const CARGO_TOML: &str = "Cargo.toml";

/// The most characters of the line a found signal names: the bound of a command that the reason of a test-report step carries
/// ([`MAX_SETUP_REASON_COMMAND_CHARS`](harness_protocol::test_report::MAX_SETUP_REASON_COMMAND_CHARS)). A longer line ends with `…`.
pub const MAX_LINE_CHARS: usize = harness_protocol::test_report::MAX_SETUP_REASON_COMMAND_CHARS;

/// One signal: the file patterns and, when set, what a line of the file must hold.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Signal {
    patterns: Vec<Pattern>,
    content: Option<Content>,
    /// The signal counts only in a repository with a Cargo.toml ([`RUST_WORD`]).
    rust_only: bool,
}

/// What a line of a file must hold: a text (`contains`) or a command word (`runs`).
#[derive(Clone, Debug, PartialEq, Eq)]
enum Content {
    Contains(String),
    Runs(String),
    /// Nothing: the signal is [`RUST_WORD`], a Cargo.toml by its name.
    Rust,
}

#[derive(Clone, Debug, PartialEq, Eq)]
struct Pattern {
    /// The pattern as written, in its normal form (a leading `./` is kept).
    text: String,
    /// True for a pattern read from the root of the repository.
    rooted: bool,
    /// The glob; for a rooted pattern with a leading `./`, the part after it.
    glob: String,
}

impl Signal {
    /// The signal in its normal form: the patterns joined by `, `, then ` contains <text>` or ` runs <command>`.
    pub fn line(&self) -> String {
        let files: Vec<&str> = self.patterns.iter().map(|p| p.text.as_str()).collect();
        match &self.content {
            Some(Content::Contains(text)) => format!("{} contains {text}", files.join(", ")),
            Some(Content::Runs(command)) => format!("{} runs {command}", files.join(", ")),
            Some(Content::Rust) => RUST_WORD.to_string(),
            None => files.join(", "),
        }
    }

    /// The text or the command a file is read for; `None` for a signal that matches by file name alone, which reads no file.
    pub fn text(&self) -> Option<&str> {
        match &self.content {
            Some(Content::Contains(text) | Content::Runs(text)) => Some(text.as_str()),
            Some(Content::Rust) | None => None,
        }
    }

    /// The first line of `body` this signal matches, as a message shows it ([`shown_line`]); `None` when no line matches and for a signal
    /// that matches by file name alone.
    pub fn line_in(&self, body: &[u8]) -> Option<String> {
        let content = self.content.as_ref()?;
        body.split(|b| *b == b'\n').find_map(|raw| {
            let hit = match content {
                Content::Contains(text) => holds(raw, text),
                Content::Runs(command) => runs(&String::from_utf8_lossy(raw), command),
                Content::Rust => false,
            };
            hit.then(|| shown_line(&String::from_utf8_lossy(raw)))
        })
    }

    /// What this signal found at `path` by its name.
    pub fn found(&self, path: &str) -> Found {
        Found {
            signal: match self.rust_only {
                true => format!("{RUST_WORD} {}", self.line()),
                false => self.line(),
            },
            path: path.to_string(),
            line: None,
        }
    }

    /// What this signal found at `path` on `line` (the form [`Signal::line_in`] gives).
    pub fn found_on(&self, path: &str, line: String) -> Found {
        Found {
            line: Some(line),
            ..self.found(path)
        }
    }

    /// The files of `sorted` (see [`sorted_paths`]) that this signal names, in the same order; none for a signal that counts only in a Rust
    /// repository when `sorted` holds no Cargo.toml.
    pub fn candidates<'a>(&self, sorted: &[&'a str]) -> Vec<&'a str> {
        if self.rust_only
            && !sorted
                .iter()
                .any(|p| p.rsplit('/').next() == Some(CARGO_TOML))
        {
            return Vec::new();
        }
        sorted
            .iter()
            .copied()
            .filter(|p| self.matches_path(p))
            .collect()
    }

    /// True when `path` (relative to the root of the repository, `/` between folders) is a file this signal names.
    pub fn matches_path(&self, path: &str) -> bool {
        let name = path.rsplit('/').next().unwrap_or(path);
        self.patterns.iter().any(|p| {
            if p.rooted {
                glob_match(&p.glob, path)
            } else {
                glob_match(&p.glob, name)
            }
        })
    }
}

/// Reads one signal.
pub fn parse_signal(line: &str) -> Result<Signal, String> {
    let bad = |why: &str| format!("signal {line:?}: {why}");
    let text = line.trim();
    if text.is_empty() {
        return Err(bad("is empty"));
    }
    if text.chars().any(char::is_control) {
        return Err(bad("has a control character"));
    }
    if [DEFAULT_WORD, RUST_WORD].contains(&text) || text.eq_ignore_ascii_case(NONE_WORD) {
        return Err(bad(&format!(
            "{text} is a word of the setting, not a signal; write file names"
        )));
    }
    // The first of the two words splits the line: ` runs ` inside the text of `contains` is part of the text.
    let first = [(CONTAINS, true), (RUNS, false)]
        .into_iter()
        .filter_map(|(word, is_contains)| text.find(word).map(|at| (at, word, is_contains)))
        .min_by_key(|(at, _, _)| *at);
    let (files, content) = match first {
        Some((at, word, true)) => {
            let found = text[at + word.len()..].trim();
            if found.is_empty() {
                return Err(bad("says contains but gives no text"));
            }
            (
                text[..at].trim(),
                Some(Content::Contains(found.to_string())),
            )
        }
        Some((at, word, _)) => {
            let command = text[at + word.len()..].trim();
            if command.is_empty() {
                return Err(bad("says runs but gives no command"));
            }
            if command.chars().any(char::is_whitespace) {
                return Err(bad(&format!(
                    "the command {command:?} has a space; `runs` takes one command word, as `runs docker`"
                )));
            }
            (text[..at].trim(), Some(Content::Runs(command.to_string())))
        }
        None => (text, None),
    };
    let mut patterns = Vec::new();
    for raw in files.split(',') {
        let raw = raw.trim();
        if raw.is_empty() {
            return Err(bad("has an empty file name between commas"));
        }
        if raw.chars().any(char::is_whitespace) {
            return Err(bad(&format!(
                "the file name {raw:?} has a space; write `<files> contains <text>` or `<files> runs <command>`, with the files separated by commas"
            )));
        }
        let (rooted, glob) = match raw.strip_prefix("./") {
            Some(rest) if !rest.is_empty() => (true, rest),
            Some(_) => return Err(bad("has `./` with no file name")),
            None => (raw.contains('/'), raw),
        };
        if glob.starts_with('/') {
            return Err(bad(
                "a file name does not start with /; start from the root with a folder name or `./`",
            ));
        }
        patterns.push(Pattern {
            text: raw.to_string(),
            rooted,
            glob: glob.to_string(),
        });
    }
    Ok(Signal {
        patterns,
        content,
        rust_only: false,
    })
}

/// Checks the entries of a list as they ride in the request: each is the word `default` or a signal. The control-api calls this at the start
/// of a run; the `Err` text names the entry.
pub fn check_list(entries: &[String]) -> Result<(), String> {
    for entry in entries {
        if entry == DEFAULT_WORD {
            continue;
        }
        parse_signal(entry)?;
    }
    Ok(())
}

/// The signals a list stands for: `None` is [`DEFAULT_SIGNALS`], `default` inside a list is the defaults, [`RUST_WORD`] is said there, any other
/// entry is a signal.
pub fn resolve(list: Option<&[String]>) -> Result<Vec<Signal>, String> {
    let defaults = || DEFAULT_SIGNALS.iter().map(|l| parse_signal(l));
    let Some(list) = list else {
        return defaults().collect();
    };
    let mut out = Vec::new();
    let mut rust_only = false;
    for entry in list {
        if entry == RUST_WORD {
            if rust_only {
                out.push(Signal {
                    content: Some(Content::Rust),
                    ..parse_signal(CARGO_TOML)?
                });
            }
            rust_only = !rust_only;
        } else if entry == DEFAULT_WORD {
            for s in defaults() {
                out.push(Signal { rust_only, ..s? });
            }
        } else {
            out.push(Signal {
                rust_only,
                ..parse_signal(entry)?
            });
        }
    }
    Ok(out)
}

/// Reads the text of the setting `run.container_signals`: entries separated by `;`, each a signal or the word `default`, or the one word `none`
/// for an empty list. The entries come back in their normal form, ready for the request.
pub fn parse_setting(text: &str) -> Result<Vec<String>, String> {
    let text = text.trim();
    if text.eq_ignore_ascii_case(NONE_WORD) {
        return Ok(Vec::new());
    }
    let mut entries = Vec::new();
    for raw in text.split(';') {
        let raw = raw.trim();
        if raw.is_empty() {
            continue;
        }
        if raw.eq_ignore_ascii_case(DEFAULT_WORD) {
            entries.push(DEFAULT_WORD.to_string());
        } else {
            entries.push(parse_signal(raw)?.line());
        }
    }
    if entries.is_empty() {
        return Err(format!(
            "takes signals separated by semicolons, the word {DEFAULT_WORD} for the default list, or the word {NONE_WORD} for no signals"
        ));
    }
    Ok(entries)
}

/// The text of the setting for a list: the entries joined by `; `, and `none` for an empty list.
pub fn setting_text(list: &[String]) -> String {
    if list.is_empty() {
        NONE_WORD.to_string()
    } else {
        list.join("; ")
    }
}

/// What a signal found: the signal in its normal form, the first path it matched and, for a signal that reads files, the first line of that
/// file that matched, redacted and cut ([`shown_line`]). `line` is left out of the JSON when absent, so an answer of a repo-gateway that
/// predates it reads as before.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Found {
    pub signal: String,
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub line: Option<String>,
}

impl Found {
    /// The signal behind [`RUST_WORD`] (empty for the word alone) when the find says that the work is Rust; `None` for any other signal, a user's
    /// own whose file name begins with the word included.
    pub fn in_rust(&self) -> Option<&str> {
        let rest = self.signal.strip_prefix(RUST_WORD)?;
        if rest.is_empty() {
            return Some(rest);
        }
        rest.strip_prefix(' ').filter(|s| parse_signal(s).is_ok())
    }
}

/// The answer of the repo-gateway about one staged repository, as `containerCheck` in its output. Its presence says the check ran; `found` is the
/// first signal that matched, or absent.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Check {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub found: Option<Found>,
}

/// The paths of a repository in the order the signals look at them: sorted, each once.
pub fn sorted_paths(paths: &[String]) -> Vec<&str> {
    let mut sorted: Vec<&str> = paths.iter().map(String::as_str).collect();
    sorted.sort_unstable();
    sorted.dedup();
    sorted
}

/// The function that reads files for [`find_in`]: given paths, it returns one body for each, in the same order.
pub type ReadFiles<'a, E> = dyn FnMut(&[&str]) -> Result<Vec<Vec<u8>>, E> + 'a;

/// The first signal of `signals` that matches the repository whose files are `paths`, or `None`. The signals are taken in their order and, inside
/// one signal, the paths in sorted order, so the same repository and list always give the same answer. A signal with a `contains` text asks `read`
/// for the bytes of the candidate files, [`READ_BATCH`] at a time; a failure of `read` is the answer, never "nothing found". A caller that reads
/// asynchronously (the repo-gateway) runs the same loop with [`Signal::candidates`], [`Signal::text`] and [`Signal::line_in`].
pub fn find_in<E>(
    signals: &[Signal],
    paths: &[String],
    read: &mut ReadFiles<'_, E>,
) -> Result<Option<Found>, E> {
    let sorted = sorted_paths(paths);
    for signal in signals {
        let candidates = signal.candidates(&sorted);
        if signal.text().is_none() {
            if let Some(first) = candidates.first() {
                return Ok(Some(signal.found(first)));
            }
            continue;
        }
        for batch in candidates.chunks(READ_BATCH) {
            let bodies = read(batch)?;
            for (path, body) in batch.iter().zip(&bodies) {
                if let Some(line) = signal.line_in(body) {
                    return Ok(Some(signal.found_on(path, line)));
                }
            }
        }
    }
    Ok(None)
}

/// True when `body` has `needle`, comparing ASCII letters without regard to case. An empty needle is never held.
pub fn holds(body: &[u8], needle: &str) -> bool {
    let needle = needle.as_bytes();
    !needle.is_empty()
        && body
            .windows(needle.len())
            .any(|w| w.eq_ignore_ascii_case(needle))
}

/// The one-line reason an explicit `instances` request is refused for a repository with a signal. It names the signal, the path and, when the
/// signal read the file, the line that matched, then the ways to change the choice, the shortest first: a list without signals for this run
/// alone (`--container-signals none`, issue 1165), another machine for this run, or the setting. The fixed words are about 250 characters, so
/// the message of a typical find stays under 400.
pub fn instances_refusal(found: &Found) -> String {
    let line = match &found.line {
        Some(line) => format!(" on the line `{}`", shown_line(line)),
        None => String::new(),
    };
    format!(
        "this run asked for the Instances machine, but {} matches the container signal \"{}\"{line}, and that machine cannot run containers. If the checks need none, start it with --container-signals {NONE_WORD}; else use --compute microvm or auto, or change run.container_signals",
        found.path, found.signal
    )
}

/// Issue 1197: the notice `ham` prints on stderr, once, when a start asks for the Instances machine (`--compute instances` or
/// `run.compute = "instances"`): what such a session cannot run, so a brief can send those checks elsewhere first. The engine there runs as
/// the user nobody in a user namespace with no uid map, so it cannot make another user namespace, and its Landlock domain refuses mounts:
/// bubblewrap is installed in both kinds of session but cannot start there. One line, built here once so the command line and the terminal app say the same words.
pub const INSTANCES_START_NOTICE: &str = "this run asks for the Instances machine: its session has no Docker, no user switch and no user namespace for a sandbox such as bubblewrap, so checks that need them are NOT RUN lines; use --compute microvm for Docker or a user switch";

/// Issue 1286: the notice `ham` prints on stderr, once, when a start asks for the microVM (`--compute microvm` or `run.compute =
/// "microvm"`) and a line of its `--test-command` file runs `cargo` ([`microvm_cargo_line`]): a Rust build may not fit on the microVM's
/// session storage, which holds the checkout and its build output, and a session whose disk fills can end without the record of the
/// files it saved at its end. `line` is the found line as [`shown_line`] gives it. The start is not refused and the request is not changed.
pub fn microvm_cargo_notice(line: &str) -> String {
    format!(
        "this run asks for the microVM and its test command runs cargo (`{line}`): {}; use --compute instances for a larger disk",
        crate::rust_machine::WARNING
    )
}

/// Issue 1286: the first line of a test command file that runs `cargo`, read by the rule of a `runs cargo` signal ([`Signal::line_in`]: a
/// blank line and a comment passed over, `setup:` taken off, an absolute path counted by its last part, a file name no command), as
/// [`shown_line`] gives it. `None` when no line runs it.
pub fn microvm_cargo_line(test_command: &str) -> Option<String> {
    parse_signal(".ham/test-command runs cargo")
        .ok()?
        .line_in(test_command.as_bytes())
}

/// The one-line reason an explicit `instances` request is refused when the stage did not report the check of the repository.
pub fn not_checked_refusal() -> String {
    "this run asked for the Instances machine, but the stage did not check the repository for container use, so the machine cannot be chosen. Start the run again; if this repeats, start it with --compute microvm".to_string()
}

/// The note for the log when `auto` keeps a repository on the microVM because of a signal. It names the signal and the path, never the line:
/// repository content stays out of the log.
pub fn auto_note(found: &Found) -> String {
    format!(
        "The session runs on the microVM: {} matches the container signal \"{}\"",
        found.path,
        found.in_rust().unwrap_or(&found.signal)
    )
}

/// True when `line`, read as a line of a test command file ([`test_command_line`](harness_protocol::test_report::test_command_line)), has
/// `command` as one of its words: split at whitespace and at `;`, `&`, `|`, `(`, `)`, `<`, `>` and the backquote, quote marks taken off the
/// ends; a word that is an absolute path counts by its last part. A blank line and a `#` comment run nothing.
fn runs(line: &str, command: &str) -> bool {
    let Some((_, cmd)) = harness_protocol::test_report::test_command_line(line) else {
        return false;
    };
    cmd.split(|c: char| {
        c.is_whitespace() || matches!(c, ';' | '&' | '|' | '(' | ')' | '<' | '>' | '`')
    })
    .map(|w| w.trim_matches(|c| c == '\'' || c == '"'))
    .any(|w| w == command || (w.starts_with('/') && w.rsplit('/').next() == Some(command)))
}

/// A line of a file as a message shows it: without the spaces around it, tokens hidden ([`redact_tokens`](crate::redact::redact_tokens)),
/// a control character as a space and a backquote as an apostrophe (the message quotes the line in backquotes), cut to [`MAX_LINE_CHARS`]
/// characters with `…` after a cut. Taking the result again gives it back unchanged.
pub fn shown_line(raw: &str) -> String {
    let mapped: String = crate::redact::redact_tokens(raw)
        .chars()
        .map(|c| match c {
            '`' => '\'',
            c if c.is_control() => ' ',
            c => c,
        })
        .collect();
    let text = mapped.trim();
    if text.chars().count() <= MAX_LINE_CHARS {
        return text.to_string();
    }
    let mut out: String = text.chars().take(MAX_LINE_CHARS).collect();
    out.push('…');
    out
}

// ---- file name patterns -------------------------------------------------------------------------------------------------------------------

enum Tok {
    Lit(char),
    One,
    Star,
    Deep,
    DeepSlash,
}

/// True when the glob matches the whole of `text`. `*` and `?` stay inside one folder name, `**` crosses folders, and `**/` is any number of folders
/// (none included).
fn glob_match(glob: &str, text: &str) -> bool {
    let g: Vec<char> = glob.chars().collect();
    let mut toks = Vec::new();
    let mut i = 0;
    while i < g.len() {
        match g[i] {
            '*' if g.get(i + 1) == Some(&'*') => {
                while g.get(i) == Some(&'*') {
                    i += 1;
                }
                if g.get(i) == Some(&'/') {
                    i += 1;
                    toks.push(Tok::DeepSlash);
                } else {
                    toks.push(Tok::Deep);
                }
            }
            '*' => {
                toks.push(Tok::Star);
                i += 1;
            }
            '?' => {
                toks.push(Tok::One);
                i += 1;
            }
            c => {
                toks.push(Tok::Lit(c));
                i += 1;
            }
        }
    }
    let t: Vec<char> = text.chars().collect();
    let n = t.len();
    let mut cur = vec![false; n + 1];
    cur[0] = true;
    for tok in toks {
        let mut next = vec![false; n + 1];
        match tok {
            Tok::Lit(c) => {
                for j in 0..n {
                    if cur[j] && t[j] == c {
                        next[j + 1] = true;
                    }
                }
            }
            Tok::One => {
                for j in 0..n {
                    if cur[j] && t[j] != '/' {
                        next[j + 1] = true;
                    }
                }
            }
            Tok::Star => {
                for j in 0..=n {
                    next[j] = cur[j] || (j > 0 && next[j - 1] && t[j - 1] != '/');
                }
            }
            Tok::Deep => {
                for j in 0..=n {
                    next[j] = cur[j] || (j > 0 && next[j - 1]);
                }
            }
            Tok::DeepSlash => {
                let mut seen = false;
                for j in 0..=n {
                    if j > 0 && t[j - 1] == '/' && seen {
                        next[j] = true;
                    }
                    if cur[j] {
                        next[j] = true;
                        seen = true;
                    }
                }
            }
        }
        cur = next;
    }
    cur[n]
}
