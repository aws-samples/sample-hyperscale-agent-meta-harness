//! The secret values of one run, as a set that grows while the run goes on. It starts with what the invocation carried (the session's
//! secret key and token, the refresh nonce, the package token) and gains every secret key, session token and nonce a `/internal/creds`
//! refresh mints after that ([`crate::creds::CredStore::watch_secrets`] adds them the moment they exist, so there is no window in which
//! the engine could print a value agentd does not know). Nothing is ever removed: the engine is given the current credentials by design,
//! so a model can print a value the invocation never held, and one it printed before a rotation is still a secret afterwards.
//!
//! The set is shared by handle (cheap to clone): the collector, the recorder and the end sequence read it at the moment they redact
//! ([`SecretSet::redact`]), so every reader sees what every refresh so far minted. The pure replacement stays
//! [`crate::direct::classify::redact_known`]; this type only holds the values.
//!
//! Each value is hidden in more than its exact text (issue 1167): a presigned URL carries a session token percent-encoded, and other
//! tools write a token in base64, alone or inside a longer base64 text (a registry login's `auth` is base64 of `AWS:` and the token).
//! [`encoded_forms`] lists the forms that are added with each value; [`SecretSet::hidden`] gives every form to the readers that redact
//! with a list of their own (the digest sources, the transcript writer). Each text is found also with line breaks inside it (base64
//! that a tool wraps at a fixed width) and with the hex digits of a `%XX` in either case ([`harness_core::redact::value_ranges`]).

use crate::s3::base64_encode;
use harness_core::redact::ValueMatcher;
use std::sync::{Arc, Mutex};

/// A value with fewer characters than this gets no encoded forms: [`crate::direct::classify::redact_known`] does not hide its exact text either.
pub const MIN_FORM_CHARS: usize = 8;

/// What a redaction reads: every form the set hides and the matcher built from them, made when a value is added. A reader takes the
/// `Arc` and lets the lock go; no list is copied per redaction.
#[derive(Debug, Default)]
struct Forms {
    hidden: Arc<[String]>,
    matcher: ValueMatcher,
    /// Issue 1183: each hidden form of [`MIN_FORM_CHARS`] or more in its loose view ([`loose_tail`]) with its prefix table, for
    /// [`SecretSet::open_start`].
    starts: Vec<(Vec<u8>, Vec<usize>)>,
    /// The bytes of text [`SecretSet::open_start`] reads from the end: room for the longest form with an escaped `\r\n` (four bytes)
    /// after every byte, as the matcher finds it.
    reach: usize,
}

/// The values a set was given and every form it hides them in.
#[derive(Default)]
struct Held {
    values: Vec<String>,
    forms: Arc<Forms>,
}

/// The growing set of secret values of a run. `Default` is the empty set.
#[derive(Clone, Default)]
pub struct SecretSet(Arc<Mutex<Held>>);

impl std::fmt::Debug for SecretSet {
    /// The count only; a value is never printed.
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("SecretSet")
            .field("values", &self.snapshot().len())
            .finish()
    }
}

impl SecretSet {
    /// A set holding `values` (empty values and repeats left out).
    pub fn new(values: Vec<String>) -> Self {
        let set = Self::default();
        set.add(&values);
        set
    }

    /// Adds `more` to the set, each with its [`encoded_forms`]. An empty value and a value already in the set are skipped; nothing is
    /// removed. The matcher is built again once per call that adds a value (a refresh mints a few values; the build is not per redaction).
    pub fn add(&self, more: &[String]) {
        let mut held = self.0.lock().unwrap_or_else(|p| p.into_inner());
        let mut hidden: Vec<String> = held.forms.hidden.to_vec();
        let before = held.values.len();
        for v in more {
            if !v.is_empty() && !held.values.iter().any(|have| have == v) {
                held.values.push(v.clone());
                for form in std::iter::once(v.clone()).chain(encoded_forms(v)) {
                    if !hidden.contains(&form) {
                        hidden.push(form);
                    }
                }
            }
        }
        if held.values.len() != before {
            let kept: Vec<String> = hidden
                .iter()
                .filter(|s| s.chars().count() >= MIN_FORM_CHARS)
                .cloned()
                .collect();
            let starts: Vec<(Vec<u8>, Vec<usize>)> = kept
                .iter()
                .map(|form| loose_tail(form).0)
                .filter(|loose| !loose.is_empty())
                .map(|loose| {
                    let table = prefix_table(&loose);
                    (loose, table)
                })
                .collect();
            let reach = kept
                .iter()
                .map(String::len)
                .max()
                .unwrap_or(0)
                .saturating_mul(5)
                .saturating_add(16);
            held.forms = Arc::new(Forms {
                matcher: ValueMatcher::new(&kept),
                hidden: hidden.into(),
                starts,
                reach,
            });
        }
    }

    /// The forms and matcher as they are now (the lock is held only to clone the `Arc`).
    fn forms(&self) -> Arc<Forms> {
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .forms
            .clone()
    }

    /// The values the set was given so far, in the order they were added (their encoded forms are in [`SecretSet::hidden`]).
    pub fn snapshot(&self) -> Vec<String> {
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values
            .clone()
    }

    /// Every text the set hides now: each value and its [`encoded_forms`], as a list of its own. A reader that redacts with a list of
    /// its own takes this when the set grows or a digest is made; [`SecretSet::redact`] and [`SecretSet::redact_json`] copy no list.
    pub fn hidden(&self) -> Vec<String> {
        self.forms().hidden.to_vec()
    }

    /// How many values the set was given so far (it grows whenever [`SecretSet::hidden`] does).
    pub fn len(&self) -> usize {
        self.0
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .values
            .len()
    }

    /// True when the set holds no value.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// `value` with every string in it (members, elements, keys left alone) passed through [`SecretSet::redact`]; one matcher for the
    /// whole value.
    pub fn redact_json(&self, value: &serde_json::Value) -> serde_json::Value {
        use serde_json::Value;
        let forms = self.forms();
        fn walk(v: &Value, m: &ValueMatcher) -> Value {
            match v {
                Value::String(s) => Value::String(redact_with(s, m)),
                Value::Array(a) => Value::Array(a.iter().map(|x| walk(x, m)).collect()),
                Value::Object(o) => {
                    Value::Object(o.iter().map(|(k, x)| (k.clone(), walk(x, m))).collect())
                }
                other => other.clone(),
            }
        }
        walk(value, &forms.matcher)
    }

    /// `text` with every text the set hides now (each value and its [`encoded_forms`]) replaced by `<redacted>`, as [`crate::direct::classify::redact_known`]
    /// does (a text under 8 characters is ignored, it would eat ordinary words), in one pass over the text with the set's matcher.
    ///
    /// Cost: no list is copied and the text is read in one pass for every form at once; the matcher is built when a value is added, not
    /// per redaction. Measured with `cargo test --release -p agentd --test all i1167_redaction_cost:: -- --nocapture` on a 16-processor build
    /// machine: one redaction of 4 KiB with 100 values (828 forms) takes 29 to 33 µs, 1.7 to 1.9 times one value (before: 1,414 µs
    /// with 728 forms, 61 times one value, each form a pass of its own). The bound that the test holds: at most 8 times one value, and
    /// under 5 ms in a release build (50 ms in a debug build). A microVM of 2 vCPUs is slower per processor; the factor does not
    /// depend on the machine.
    pub fn redact(&self, text: &str) -> String {
        redact_with(text, &self.forms().matcher)
    }

    /// Issue 1183: where the end of `text` could start a text the set hides. The longest tail of `text` that is the start (not the
    /// whole) of the value or of one of its [`encoded_forms`], as the set's matcher reads both: without line breaks (`\n`, `\r`, raw or
    /// as the JSON escapes) and with the hex digits after each `%` in upper case; a `\` at the very end, which may begin such an escape,
    /// goes with the tail, and counts with it only when it is the next byte of a form's start (the `\` of a `\/` form, issue 1218).
    /// Returns the byte offset in `text` where that tail starts and how many bytes of the form it holds (line
    /// breaks not counted; at least as many as its characters); `None` when no tail of `text` starts a form. Read `text` after [`SecretSet::redact`]: a form that stands
    /// whole in it is hidden already. Streamed text is held back from that offset on until the next piece shows whether the form goes
    /// on (`crate::direct::collector`, the progress line of the message).
    ///
    /// Cost: one pass per form over at most the last [`Forms::reach`] bytes of `text`, with prefix tables made when a value is added.
    pub fn open_start(&self, text: &str) -> Option<(usize, usize)> {
        let forms = self.forms();
        if forms.starts.is_empty() || text.is_empty() {
            return None;
        }
        let mut from = text.len().saturating_sub(forms.reach);
        while !text.is_char_boundary(from) {
            from -= 1;
        }
        let tail = &text[from..];
        let (view, at) = loose_tail(tail);
        let longest = |view: &[u8]| {
            forms
                .starts
                .iter()
                .map(|(form, table)| longest_open_prefix(view, form, table))
                .max()
                .unwrap_or(0)
        };
        let whole = longest(&view);
        // A `\` at the very end may begin the JSON escape of a line break: it is read with the next piece, held with the tail and not
        // counted. Issue 1218: when it is the next byte of a form's start (the `\` of a `\/` form), it counts with that start.
        if tail.ends_with('\\') && view.last() == Some(&b'\\') {
            let cut = view.len() - 1;
            let open = longest(&view[..cut]);
            if open >= whole {
                return (open > 0).then(|| (from + at[cut - open], open));
            }
        }
        (whole > 0).then(|| (from + at[view.len() - whole], whole))
    }
}

/// `text` without its line breaks (the bytes `\r` and `\n`, and the two-character JSON escapes `\r` and `\n`) and with each hex digit
/// that follows a `%` (one or two of them) in upper case, and for each byte of that view its offset in `text`: the view the set's
/// matcher searches ([`harness_core::redact::value_ranges`]), where a `%` with one digit at the end of a piece is read as the start of
/// its escape.
fn loose_tail(text: &str) -> (Vec<u8>, Vec<usize>) {
    let raw = text.as_bytes();
    let mut bytes: Vec<u8> = Vec::with_capacity(raw.len());
    let mut at: Vec<usize> = Vec::with_capacity(raw.len());
    let mut i = 0;
    while i < raw.len() {
        match raw[i] {
            b'\r' | b'\n' => i += 1,
            b'\\' if matches!(raw.get(i + 1), Some(b'r' | b'n')) => i += 2,
            b => {
                bytes.push(b);
                at.push(i);
                i += 1;
            }
        }
    }
    for i in 0..bytes.len() {
        if bytes[i] == b'%' {
            for d in bytes.iter_mut().skip(i + 1).take(2) {
                if !d.is_ascii_hexdigit() {
                    break;
                }
                *d = d.to_ascii_uppercase();
            }
        }
    }
    (bytes, at)
}

/// The prefix table of `p` (Knuth, Morris and Pratt): for each length `i + 1` the length of the longest proper prefix of `p[..=i]` that
/// is also its suffix.
fn prefix_table(p: &[u8]) -> Vec<usize> {
    let mut table = vec![0usize; p.len()];
    let mut k = 0;
    for i in 1..p.len() {
        while k > 0 && p[i] != p[k] {
            k = table[k - 1];
        }
        if p[i] == p[k] {
            k += 1;
        }
        table[i] = k;
    }
    table
}

/// The length of the longest proper prefix of `form` (shorter than the whole) that `text` ends with.
fn longest_open_prefix(text: &[u8], form: &[u8], table: &[usize]) -> usize {
    let mut k = 0;
    for &c in text {
        while k > 0 && form[k] != c {
            k = table[k - 1];
        }
        if form[k] == c {
            k += 1;
        }
        if k == form.len() {
            k = table[k - 1];
        }
    }
    k
}

/// `text` with every range `m` finds replaced by `<redacted>`, overlapping ranges as one.
fn redact_with(text: &str, m: &ValueMatcher) -> String {
    crate::direct::classify::replace_ranges(text, m.ranges(text))
}

/// The other forms in which `value` is hidden besides its exact text, without repeats and without the exact text itself; none for a
/// value under [`MIN_FORM_CHARS`] characters.
///
/// - Percent-encoded: every byte outside the unreserved characters of RFC 3986 (letters, digits, `-._~`) as `%XX`, with upper-case hex
///   (what `aws-sigv4` writes into a presigned URL) and with lower-case hex; the match takes the digits in either case, mixed in one
///   value too. A value with no such byte has no percent form.
/// - Base64 of its UTF-8 bytes in the standard and the URL-safe alphabet, each with and without padding.
/// - The part of its base64 that is the same wherever it starts in a longer base64 text: for a start at byte 0, 1 or 2 of a group of
///   three bytes, the characters of the groups that hold only the value's bytes, in both alphabets. At each end, the group of up to 4
///   characters that mixes in the bytes around the value stays shown.
/// - The value and each form above that holds a `/`, with every `/` written `\/` (a JSON writer that escapes the slash).
///
/// Every form, like the exact text, is matched also with line breaks at any position inside it ([`crate::direct::classify::redact_known`]).
///
/// Not covered: a value encoded twice, or encoded by a tool that keeps other characters (a `/` left as it is), or in another
/// encoding (hex, base32), or split by other characters than line breaks, or JSON-escaped in another way (`\u002f`).
pub fn encoded_forms(value: &str) -> Vec<String> {
    if value.chars().count() < MIN_FORM_CHARS {
        return Vec::new();
    }
    let bytes = value.as_bytes();
    let mut forms: Vec<String> = Vec::new();
    let mut push = |form: String| {
        if form != value && !forms.contains(&form) {
            forms.push(form);
        }
    };
    let upper = percent_encode(bytes);
    push(lower_hex(&upper));
    push(upper);
    let standard = base64_encode(bytes);
    let url_safe = to_url_safe(&standard);
    for padded in [standard, url_safe] {
        push(padded.trim_end_matches('=').to_string());
        push(padded);
    }
    for lead in 0..3usize {
        let mut shifted = vec![0u8; lead];
        shifted.extend_from_slice(bytes);
        let encoded = base64_encode(&shifted);
        // The first group mixes in the bytes before the value unless it starts a group; a group the value does not fill is left out.
        let start = if lead == 0 { 0 } else { 4 };
        let end = 4 * (shifted.len() / 3);
        if end > start {
            let middle = encoded[start..end].to_string();
            push(to_url_safe(&middle));
            push(middle);
        }
    }
    // A JSON writer that escapes `/` (PHP's `json_encode` by default, some Java and Go encoders) writes `\/`: the value and every form
    // that holds a `/` are hidden in that form too.
    let mut escaped: Vec<String> = std::iter::once(value.to_string())
        .chain(forms.iter().cloned())
        .filter(|f| f.contains('/'))
        .map(|f| f.replace('/', "\\/"))
        .collect();
    escaped.retain(|f| !forms.contains(f));
    forms.extend(escaped);
    forms
}

/// `bytes` with every byte outside RFC 3986's unreserved characters written `%XX` (upper-case hex).
pub(crate) fn percent_encode(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 3);
    for &b in bytes {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'.' | b'_' | b'~') {
            out.push(char::from(b));
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// A percent-encoded text with lower-case hex: only the two digits after each `%` change.
fn lower_hex(encoded: &str) -> String {
    let mut out = String::with_capacity(encoded.len());
    let mut digits = 0;
    for c in encoded.chars() {
        if c == '%' {
            digits = 2;
            out.push(c);
        } else if digits > 0 {
            digits -= 1;
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// Standard base64 text in the URL-safe alphabet (RFC 4648 section 5): `+` is `-` and `/` is `_`.
fn to_url_safe(standard: &str) -> String {
    standard.replace('+', "-").replace('/', "_")
}

#[cfg(test)]
mod tests {
    use super::SecretSet;

    #[test]
    fn a_set_grows_skips_repeats_and_empties_and_prints_only_its_count() {
        let set = SecretSet::new(vec!["first-secret-value".into(), String::new()]);
        assert_eq!(set.snapshot(), ["first-secret-value"]);
        set.add(&["first-secret-value".into(), "second-secret-value".into()]);
        set.add(&[]);
        assert_eq!(
            set.snapshot(),
            ["first-secret-value", "second-secret-value"]
        );
        let shared = set.clone();
        shared.add(&["third-secret-value".into()]);
        assert_eq!(set.snapshot().len(), 3, "a clone is the same set");
        assert_eq!(
            set.redact("first-secret-value and third-secret-value, short"),
            "<redacted> and <redacted>, short"
        );
        assert_eq!(format!("{set:?}"), "SecretSet { values: 3 }");
    }

    #[test]
    fn a_value_is_hidden_in_its_encoded_forms_and_a_short_one_gets_none() {
        use super::encoded_forms;
        // Made here from two words, so the test holds no secret-shaped literal; `+`, `/` and `=` are the marks a URL encodes.
        let value = format!("{}+{}/={}", "stand", "in", "value");
        let forms = encoded_forms(&value);
        assert!(
            forms.contains(&"stand%2Bin%2F%3Dvalue".to_string()),
            "{forms:?}"
        );
        assert!(
            forms.contains(&"stand%2bin%2f%3dvalue".to_string()),
            "{forms:?}"
        );
        let standard = crate::s3::base64_encode(value.as_bytes());
        assert!(forms.contains(&standard), "{forms:?}");
        assert!(
            !forms.contains(&value),
            "the exact text is not a form of its own"
        );
        let mut unique = forms.clone();
        unique.sort();
        unique.dedup();
        assert_eq!(unique.len(), forms.len(), "no form twice: {forms:?}");
        assert!(encoded_forms("short+/").is_empty());
        let set = SecretSet::new(vec![value.clone(), "short+/".into()]);
        assert_eq!(set.len(), 2, "the count is of the values given");
        assert_eq!(set.hidden().len(), 1 + forms.len() + 1);
        assert_eq!(set.redact(&format!("a {standard} b")), "a <redacted> b");
    }

    #[test]
    fn i1183_open_start_finds_the_start_of_a_value_or_a_form_at_the_end_of_a_text() {
        // Made here from ordinary words, so the test holds no secret-shaped literal.
        let value = format!("{}+{}/{}", "orchard", "river", "stone");
        let set = SecretSet::new(vec![value.clone()]);
        assert_eq!(set.open_start("nothing of it here"), None);
        assert_eq!(set.open_start(""), None);
        let text = format!("see {}", &value[..9]);
        assert_eq!(set.open_start(&text), Some((4, 9)));
        // A line break inside the start is read as the matcher reads it: left out (9 bytes of the form, `orchard+r`).
        assert_eq!(set.open_start("see orch\nard+r"), Some((4, 9)));
        // The percent form with lower-case hex, and a `%` whose digits have not all arrived.
        assert_eq!(set.open_start("u=orchard%2briv"), Some((2, 13)));
        assert_eq!(set.open_start("u=orchard%2"), Some((2, 9)));
        // The base64 form.
        let b64 = crate::s3::base64_encode(value.as_bytes());
        assert_eq!(set.open_start(&format!("auth {}", &b64[..6])), Some((5, 6)));
        // A whole value is no start (the redaction hides it); a text that went past it starts nothing.
        assert_eq!(set.open_start(&format!("x {value}")), None);
        assert_eq!(set.open_start(&format!("x {value}!")), None);
        // A `\` at the end, which may begin an escaped line break, goes with the start.
        assert_eq!(set.open_start("see orchard\\"), Some((4, 7)));
        assert_eq!(SecretSet::default().open_start("orchard"), None);
    }

    #[test]
    fn i1218_open_start_counts_a_trailing_backslash_only_when_it_goes_on_a_start() {
        // Made here from ordinary words; the value holds a `/`, so its `\/` form has a `\` as its 4th byte.
        let value = format!("{}/{}+{}", "orc", "hard", "river");
        let set = SecretSet::new(vec![value]);
        // `orc\` is the start of the `\/` form: the `\` counts with it (4 bytes from offset 4).
        assert_eq!(set.open_start("see orc\\"), Some((4, 4)));
        // A `\` that goes on no start is held with the start before it and not counted: `orc/h` of the value, 5 bytes from offset 4.
        assert_eq!(set.open_start("see orc/h\\"), Some((4, 5)));
        // A text whose end starts no form, a `\` or not, has no open start.
        assert_eq!(set.open_start("see orchard\\"), None);
        assert_eq!(set.open_start("C:\\"), None);
        assert_eq!(set.open_start("\\"), None);
        // A value that begins with four `\`: the text `x` and five `\` ends in that start with and without its last `\` (4 bytes
        // either way); the tail is held from the earlier one, so no `\` of the start is shown.
        let lead = SecretSet::new(vec![format!("{}{}", "\\".repeat(4), "abcdef12")]);
        assert_eq!(
            lead.open_start(&format!("x{}", "\\".repeat(5))),
            Some((1, 4))
        );
    }
}
