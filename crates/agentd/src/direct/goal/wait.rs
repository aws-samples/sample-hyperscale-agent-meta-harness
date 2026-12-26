//! Whether a round only waited (issue 1508): a run that waits for an outside job and looks at it once in a round is no circle. This is a list of
//! words and no reader of shell: a command with a sign that could hide another one (a substitution, an escape, a comment, a here document, a quote
//! inside another) is work, and so is a piece between two separators that is no listed wait or look. A variable and a quoted text that begins with
//! a dash can be an option, so they stand only behind a look that no option turns into work. Work counts as it always did.

use regex::{Captures, Regex};
use std::sync::LazyLock;
use std::time::{Duration, Instant};

/// The shortest time a command of a waiting round really took.
pub const WAITED_MIN: Duration = Duration::from_secs(10);

/// Stands for a word that can be an option: a variable, or a quoted text that begins with a dash.
const OPTION: char = '\u{1}';

/// The rows of [`waits_for`] with what takes the place of a match.
static WORDS: LazyLock<Vec<(Regex, &str)>> = LazyLock::new(|| {
    let looks = [
        r"|done|fi|(?:[A-Za-z]+_)*(?:ID|id)=[\w:./-]+|for \w+ in(?: [\w.{}]+)*|sort(?: -[a-nq-z]+)?|uniq(?: -c)?|rg(?: -[a-zA-Z]+\d*| [\w/][\w./]*)+",
        r"curl(?: -[sSfkLiI]+| (?:-m|--max-time) \d+| -w Q| -o /dev/null| Q| https?://\S+)+",
        r"git (?:fetch|status|log)(?: -q| -s| -\d+| --oneline| --short| [a-z][\w./]*)*",
        r"(?:test|\[|sleep|wait|break|exit|true|false)(?: [^\x01]*)?",
        r"(?:(?:cd|cat|tail|head|ls|stat|wc|grep|jq|cut|tr|ps|pgrep|kill -0|echo|date)",
        r"gh (?:run|pr|workflow) (?:watch|view|list|checks|status)|docker (?:compose (?:ps|logs)|ps|logs|inspect|wait)",
        r"aws(?: --(?:region|profile|output)[ =]\S+| --no-cli-pager)* \w[\w-]* (?:wait|(?:describe|list|get|batch-get)-\S+)",
        r"kubectl(?: (?:-n|--namespace|--context)[ =]\S+)* (?:get|logs|describe|wait|rollout status))(?: .*)?",
    ];
    let looks = format!("^(?:{})$", looks.join("|")).replace(r"\S", r"[^\s\x01]");
    [
        // Texts that are known whole and start nothing: the wait of the lifecycle rules, a look compared with a word, a sleep in Python, a list of
        // numbers, a broken line, and output that is dropped or joined.
        (r"\$\{HAMH_WAIT_S:-\d+\} sh -c 'read p <[\w./-]+; until test -s [\w./-]+ \|\| ! read _ _ s _ </proc/\$p/stat \|\| test \$s = Z; do sleep 1; done 2>/dev/null; test -s [\w./-]+ \|\| echo JOB-GONE'", "9 wait"),
        (r#"\[ "\$\((?:gh (?:run|pr) view|kubectl get|docker inspect|cat|tail) (?:[^"'`()$\\;&|<>\n]|\$[A-Za-z_]\w*)*\)" "#, "[ 1 "),
        (r#"python3? -c "import time; ?time\.sleep\((\d+)\)""#, "sleep $1"),
        (r"\$\(seq [\d ]+\)|\\\n[ \t]|\d?>&\d([\s;|)]|$)|[\d&]?> ?/dev/null([\s;|)]|$)", " $1$2"),
        (r"\$(?:[A-Za-z_]\w*|\{[A-Za-z_]\w*\})", "\u{1}"),
        // A quoted text that hides nothing: no other quote in it, so quotes pair from left to right; what stands before a command; the looks; and
        // the waits for something else than the time.
        (r#"'([^"'$`\\#<\n]*)'|"([^"'$`\\#<\n]*)""#, ""),
        (r"^(?:(?:do|then|else|if|while|until|!)(?: |$)|timeout (?:-[^\s\x01]+ )*[^\s\x01]+(?: |$))*", ""),
        (&looks, ""),
        (r"^(?:wait|tail (?:.* )?(?:-[fF]|--follow)|kubectl (?:.* )?logs (?:.* )?-f|(?:aws|docker|gh|kubectl) (?:.* )?(?:wait|watch|rollout status|--watch|--follow))(?: |$)", ""),
    ]
    .into_iter()
    .filter_map(|(p, with)| Some((Regex::new(p).ok()?, with)))
    .collect()
});

/// What the harness says of a look, the narrow names first: these words of the code, and never a word of a command line. A name fits a command that
/// begins with its first word and holds the others.
const NAMES: &str = "gh run watch|gh run view|gh pr checks|gh|kubectl rollout status|kubectl logs|kubectl get|kubectl wait|kubectl|\
    aws ... wait|aws|docker logs|docker wait|docker|curl|tail|head|cat|grep|rg|jq|ls|ps|pgrep|git|make";

/// The first program of `command` that [`NAMES`] holds (`sleep` is not in it), or `a command`.
pub fn program(command: &str) -> &'static str {
    let named = |piece: &str| {
        let [.., before, _, _] = &WORDS[..] else {
            return None;
        };
        let piece = before.0.replace(piece.trim(), "");
        let words = piece.split_whitespace().skip_while(|w| w.contains('='));
        let words: Vec<_> = words.collect();
        NAMES.split('|').find(|name| {
            let mut parts = name.split(' ').filter(|w| *w != "...");
            parts.next() == words.first().copied() && parts.all(|w| words.contains(&w))
        })
    };
    let mut pieces = command.split([';', '|', '&', '(', ')', '\n']);
    pieces.find_map(named).unwrap_or("a command")
}

/// How long `command` waits: no time for one that only looks, no bound for a wait for something else than the time; `None`: it does more.
pub fn waits_for(command: &str) -> Option<Duration> {
    let [known @ .., quoted, before, look, wait] = &WORDS[..] else {
        return None;
    };
    let mut text = command.to_string();
    for (row, with) in known {
        text = row.replace_all(&text, *with).into_owned();
    }
    let word = |c: &Captures<'_>| {
        let inside = c.get(1).or(c.get(2)).map_or("", |m| m.as_str());
        let option = inside.starts_with(['-', OPTION]);
        if option { OPTION } else { 'Q' }.to_string()
    };
    let text = quoted.0.replace_all(&text, word).replace("&&", ";");
    // What is left of these signs can hide a command, start one in the background or write a file.
    if text.contains(['&', '<', '>', '(', ')', '"', '\'', '$', '`', '\\', '#']) {
        return None;
    }
    let (mut waits, mut looped) = (Duration::ZERO, false);
    for piece in text.split([';', '|', '\n']) {
        let piece = piece.split_whitespace().collect::<Vec<_>>().join(" ");
        let begins = ["for ", "while ", "until "]
            .iter()
            .any(|w| piece.starts_with(w));
        looped = (looped || begins) && piece != "done";
        let piece = before.0.replace(&piece, "");
        if !look.0.is_match(&piece) {
            return None;
        }
        let time = piece.strip_prefix("sleep ").unwrap_or("0");
        let unit = if time.ends_with('m') { 60 } else { 1 };
        let number = time.trim_end_matches(['s', 'm']).parse::<u32>();
        let mut seconds = number.map_or(0, |n| u64::from(n) * unit);
        // Nobody knows how often a loop sleeps.
        if wait.0.is_match(&piece) || (looped && seconds > 0) {
            seconds = u64::MAX;
        }
        waits = waits.saturating_add(Duration::from_secs(seconds));
    }
    Some(waits)
}

/// The calls of one round.
#[derive(Debug, Default)]
pub struct Round {
    /// A call did more than wait or look.
    pub work: bool,
    /// The program of the last command.
    pub look: Option<&'static str>,
    /// When the last call ended.
    ended: Option<Instant>,
    /// When the first wait began, the longest one, all of them, and the time of every call.
    began: Option<Instant>,
    longest: Duration,
    waited: Duration,
    all: Duration,
}

impl Round {
    /// The call of `command`, told at `began`, ended `now`; `None`: a tool that is known neither to run a command nor to read. Calls told together
    /// run one after the other, so the time of a call begins at the end of the one before.
    pub fn call_ended(&mut self, command: Option<&str>, began: Option<Instant>, now: Instant) {
        let began = self.ended.replace(now).max(began).unwrap_or(now);
        let named = command.filter(|c| !c.is_empty()).map(program);
        self.look = named.or(self.look);
        let took = now.saturating_duration_since(began);
        self.all += took;
        let waits = command.and_then(waits_for);
        self.work |= waits.is_none();
        let waited = took.min(waits.unwrap_or_default());
        if !waited.is_zero() {
            self.began.get_or_insert(began);
            self.longest = self.longest.max(waited);
            self.waited += waited;
        }
    }

    /// When the wait of a round that only waited began; `None` for any other round.
    pub fn waited_since(&self) -> Option<Instant> {
        let mostly = self.longest >= WAITED_MIN && self.waited * 2 > self.all;
        self.began.filter(|_| mostly && !self.work)
    }
}
