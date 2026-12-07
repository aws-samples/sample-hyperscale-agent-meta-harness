//! Issue 1167: the run's secret set hides the encoded forms of every value it holds, not only the exact text. A presigned URL carries
//! the session token percent-encoded, and other tools write a token in base64, alone or inside a longer base64 text (a registry login's
//! `auth` is base64 of `AWS:` and the token). The stand-in token is built at run time from the clock and the process id; no
//! secret-shaped literal is in this file. The expected forms come from code that is not agentd's: `aws-sigv4` presigns the URL and the
//! workspace's `base64` crate encodes.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_transcript_support;

use agentd::acp::Dir;
use agentd::direct::transcript::settings::Settings;
use agentd::direct::transcript::store::ChunkStore;
use agentd::direct::transcript::writer::{Writer, WriterConfig};
use agentd::secrets::SecretSet;
use aws_credential_types::Credentials;
use aws_sigv4::http_request::{
    SignableBody, SignableRequest, SignatureLocation, SigningSettings, sign,
};
use aws_sigv4::sign::v4;
use base64::Engine as _;
use base64::engine::general_purpose::{STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD};
use direct_transcript_support::{MemStore, RUN, ULID_A, all_records};
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// A stand-in session token made now: base64 of 96 bytes hashed from the clock and the process id, with `+`, `/` and `=` in it for
/// certain (an STS session token is base64 text, and those three marks are the ones a URL encodes).
fn stand_in(label: &str) -> String {
    let seed = format!(
        "{label} {:?} {}",
        SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .unwrap(),
        std::process::id()
    );
    let mut bytes = Vec::new();
    let mut block = Sha256::digest(seed.as_bytes()).to_vec();
    while bytes.len() < 96 {
        bytes.extend_from_slice(&block);
        block = Sha256::digest(&block).to_vec();
    }
    let body = STANDARD_NO_PAD.encode(&bytes);
    format!("{}+/{}=", &body[..60], &body[60..])
}

/// A URL for a GET of an object, presigned with the stand-in credentials (the signature and the session token in the query).
fn presigned_url(secret: &str, token: &str) -> String {
    let identity = Credentials::new(
        common::canary_key_id(),
        secret.to_string(),
        Some(token.to_string()),
        None,
        "issue-1167",
    )
    .into();
    let mut settings = SigningSettings::default();
    settings.signature_location = SignatureLocation::QueryParams;
    settings.expires_in = Some(Duration::from_secs(900));
    let params = v4::SigningParams::builder()
        .identity(&identity)
        .region("us-east-1")
        .name("s3")
        .time(SystemTime::now())
        .settings(settings)
        .build()
        .unwrap()
        .into();
    let url = "https://example-bucket.s3.us-east-1.amazonaws.com/runs/r1/work.zip";
    let request = SignableRequest::new(
        "GET",
        url,
        std::iter::empty(),
        SignableBody::UnsignedPayload,
    )
    .unwrap();
    let (instructions, _signature) = sign(request, &params).unwrap().into_parts();
    let mut carrier = http::Request::builder().uri(url).body(()).unwrap();
    instructions.apply_to_request_http1x(&mut carrier);
    carrier.uri().to_string()
}

/// `text` with the hex digits of every `%XX` in lower case (another encoder's form of the same URL).
fn lower_hex(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut left = 0;
    for c in text.chars() {
        if c == '%' {
            left = 2;
            out.push(c);
        } else if left > 0 {
            left -= 1;
            out.push(c.to_ascii_lowercase());
        } else {
            out.push(c);
        }
    }
    out
}

/// The longest run of base64 characters (either alphabet) in `text`.
fn longest_base64_run(text: &str) -> usize {
    text.split(|c: char| !(c.is_ascii_alphanumeric() || "+/-_".contains(c)))
        .map(str::len)
        .max()
        .unwrap_or(0)
}

#[test]
fn i1167_redaction_hides_the_percent_encoded_token_of_a_presigned_url() {
    let secret = stand_in("secret");
    let token = stand_in("token");
    let url = presigned_url(&secret, &token);
    // TRIGGER PRESENT: the URL carries the token, and only in its percent-encoded form.
    assert!(url.contains("X-Amz-Security-Token="), "{url}");
    assert!(!url.contains(&token), "the URL holds the raw token: {url}");
    let set = SecretSet::new(vec![secret, token.clone()]);
    for text in [url.clone(), lower_hex(&url)] {
        let line = format!("curl -o work.zip '{text}'");
        let out = set.redact(&line);
        let carried = out
            .split("X-Amz-Security-Token=")
            .nth(1)
            .unwrap()
            .split('&')
            .next()
            .unwrap();
        assert!(
            carried.starts_with("<redacted>") && longest_base64_run(carried) < 9,
            "the encoded token is shown: {out}"
        );
        assert!(
            out.contains("X-Amz-Expires=900"),
            "the rest of the URL stays: {out}"
        );
    }
}

#[test]
fn i1167_redaction_hides_the_base64_forms_of_a_token() {
    let token = stand_in("token");
    let set = SecretSet::new(vec![token.clone()]);
    for engine in [STANDARD, STANDARD_NO_PAD, URL_SAFE, URL_SAFE_NO_PAD] {
        let encoded = engine.encode(&token);
        let out = set.redact(&format!("the header was {encoded} then"));
        assert_eq!(out, "the header was <redacted> then", "{encoded}");
    }
    // Inside a longer base64 text the token starts at any of the three places of a group of three bytes: a registry login's `auth`
    // (`AWS:` and the token) puts it at the second. What stays shown is at most the groups that mix in other bytes.
    for prefix in ["AWS:", "AW:", "A:"] {
        for engine in [STANDARD, URL_SAFE_NO_PAD] {
            let encoded = engine.encode(format!("{prefix}{token}"));
            let out = set.redact(&format!("{{\"auth\": \"{encoded}\"}}"));
            assert!(
                out.contains("<redacted>") && longest_base64_run(&out) < 9,
                "{prefix}: the token's base64 is shown: {out}"
            );
        }
    }
}

#[test]
fn i1167_redaction_hides_the_percent_encoded_form_of_a_value_with_unreserved_marks() {
    // `.`, `_`, `~` and `-` stay as they are in a presigned URL (RFC 3986 unreserved); a value that holds them is still found.
    let token = format!("{}._~-{}", stand_in("token"), stand_in("tail"));
    let url = presigned_url(&stand_in("secret"), &token);
    assert!(
        url.contains("._~-"),
        "the trigger: the URL keeps the marks: {url}"
    );
    let set = SecretSet::new(vec![token]);
    let out = set.redact(&url);
    let carried = out.split("X-Amz-Security-Token=").nth(1).unwrap();
    assert!(carried.starts_with("<redacted>"), "{out}");
}

#[test]
fn i1167_redaction_hides_the_url_safe_base64_of_a_value_whose_standard_base64_has_plus_and_slash() {
    // Base64 of letters and digits never holds `+` or `/`; bytes such as `~`, `?` and `>` do, so the two alphabets differ.
    let value = format!("{}~?>~?>~?>{}", stand_in("nonce"), "~?>".repeat(8));
    assert!(
        STANDARD.encode(&value).contains(['+', '/']),
        "the trigger: the alphabets differ"
    );
    let set = SecretSet::new(vec![value.clone()]);
    for prefix in ["", "AWS:", "A:"] {
        for engine in [URL_SAFE, URL_SAFE_NO_PAD, STANDARD] {
            let encoded = engine.encode(format!("{prefix}{value}"));
            let out = set.redact(&format!("auth {encoded} end"));
            assert!(
                longest_base64_run(&out) < 9,
                "{prefix:?}: the value's base64 is shown: {out}"
            );
        }
    }
}

/// `encoded` wrapped as a tool that breaks base64 at a fixed width writes it: a line break after every `width` characters and one at
/// the end (GNU `base64` with its default of 76 columns and `\n`; PEM with 64 and `\r\n`).
fn wrapped(encoded: &str, width: usize, line_break: &str) -> String {
    let lines: Vec<String> = encoded
        .as_bytes()
        .chunks(width)
        .map(|c| String::from_utf8(c.to_vec()).unwrap())
        .collect();
    format!("{}{line_break}", lines.join(line_break))
}

/// The longest run of base64 characters in `text` once its line breaks are taken out (a wrapped value read as the one value it is).
fn longest_unwrapped_run(text: &str) -> usize {
    longest_base64_run(&text.replace(['\r', '\n'], ""))
}

/// A value long enough that its base64 runs over several lines at 76 columns.
fn long_value() -> String {
    format!(
        "{}{}{}",
        stand_in("token"),
        stand_in("more"),
        stand_in("tail")
    )
}

#[test]
fn i1167_redaction_hides_the_base64_of_a_long_value_that_gnu_base64_wraps_at_76_columns() {
    let value = long_value();
    let set = SecretSet::new(vec![value.clone()]);
    let gnu = wrapped(&STANDARD.encode(&value), 76, "\n");
    // TRIGGER PRESENT: the output holds the whole value's base64, split over lines.
    assert!(gnu.lines().count() > 3, "{gnu}");
    assert_eq!(gnu.replace('\n', ""), STANDARD.encode(&value));
    let out = set.redact(&format!("$ base64 token.txt\n{gnu}$ echo done\n"));
    assert!(
        out.contains("<redacted>") && longest_unwrapped_run(&out) < 9,
        "the wrapped base64 is shown: {out}"
    );
    assert!(
        out.starts_with("$ base64 token.txt\n") && out.ends_with("\n$ echo done\n"),
        "the lines around it stay: {out}"
    );
}

#[test]
fn i1167_redaction_hides_wrapped_base64_at_any_width_with_either_line_break() {
    let value = long_value();
    let set = SecretSet::new(vec![value.clone()]);
    // Alone and inside a longer base64 text, both alphabets, every width (a break after any character), `\n` and `\r\n`.
    for prefix in ["", "AWS:", "A:"] {
        for engine in [STANDARD, URL_SAFE_NO_PAD] {
            let encoded = engine.encode(format!("{prefix}{value}"));
            for width in [1, 2, 3, 5, 17, 63, 64, 76] {
                for line_break in ["\n", "\r\n"] {
                    let text = wrapped(&encoded, width, line_break);
                    let out = set.redact(&format!("auth:\n{text}end"));
                    assert!(
                        longest_unwrapped_run(&out) < 9,
                        "{prefix:?} at {width} with {line_break:?}: the value's base64 is shown: {out}"
                    );
                }
            }
        }
    }
}

#[test]
fn i1167_redaction_hides_a_percent_form_whose_hex_digits_mix_upper_and_lower_case() {
    let secret = stand_in("secret");
    let token = stand_in("token");
    let url = presigned_url(&secret, &token);
    // The URL's escapes alternate between upper- and lower-case hex, so the token's `+`, `/` and `=` read `%2B`, `%2f`, `%3D` or
    // `%2b`, `%2F`, `%3d`: `%2f` and `%2F`-style digits in one value.
    let mut mixed = String::with_capacity(url.len());
    let (mut escapes, mut left) = (0, 0);
    for c in url.chars() {
        if c == '%' {
            escapes += 1;
            left = 2;
            mixed.push(c);
        } else if left > 0 {
            mixed.push(if escapes % 2 == 0 {
                c.to_ascii_lowercase()
            } else {
                c
            });
            left -= 1;
        } else {
            mixed.push(c);
        }
    }
    // TRIGGER PRESENT: the carried token has escapes in both cases, so neither the all-upper nor the all-lower form is in the text.
    let carried_in = mixed
        .split("X-Amz-Security-Token=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap();
    assert!(
        ["%2b", "%2f", "%3d"].iter().any(|e| carried_in.contains(e))
            && ["%2B", "%2F", "%3D"].iter().any(|e| carried_in.contains(e)),
        "{mixed}"
    );
    let set = SecretSet::new(vec![secret, token]);
    let out = set.redact(&format!("curl -o work.zip '{mixed}'"));
    let carried = out
        .split("X-Amz-Security-Token=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap();
    assert!(
        carried.starts_with("<redacted>") && longest_base64_run(carried) < 9,
        "the mixed-case percent form is shown: {out}"
    );
    assert!(
        out.contains("X-Amz-Expires=900"),
        "the rest of the URL stays: {out}"
    );
}

#[tokio::test(start_paused = true)]
async fn i1167_the_stored_conversation_hides_the_wrapped_base64_of_a_value_of_the_run_set() {
    let store = Arc::new(MemStore::new());
    let dynstore: Arc<dyn ChunkStore> = store.clone();
    let w = Writer::start(
        WriterConfig {
            run_id: RUN.to_string(),
            engine: "Engine".to_string(),
            protocol: "1.38.0".to_string(),
            incarnation: ULID_A.to_string(),
            settings: Settings {
                upload_tries: 3,
                retry_base: Duration::from_millis(10),
                final_deadline: Duration::from_secs(3),
                ..Settings::default()
            },
            secrets: Vec::new(),
        },
        dynstore,
    );
    let token = long_value();
    let set = SecretSet::new(Vec::new());
    w.follow_secrets(set.clone());
    set.add(std::slice::from_ref(&token));
    let gnu = wrapped(&STANDARD.encode(&token), 76, "\n");
    let message = serde_json::json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "sess-1", "update": {
        "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed",
        "content": [{"type": "content", "content": {"type": "text", "text": format!("wrote\n{gnu}end")}}]}}});
    w.push(Dir::FromEngine, &message, false);
    w.finish().await;
    let mut texts = Vec::new();
    for (_, r) in all_records(&store) {
        collect_strings(&r, &mut texts);
    }
    let output = texts
        .iter()
        .find(|t| t.starts_with("wrote"))
        .unwrap_or_else(|| panic!("the tool output is stored: {texts:?}"));
    assert!(
        output.contains("<redacted>") && longest_unwrapped_run(output) < 9,
        "the wrapped base64 reached the stored conversation: {output}"
    );
}

/// Every string in `v`, members and elements, in order.
fn collect_strings(v: &serde_json::Value, out: &mut Vec<String>) {
    match v {
        serde_json::Value::String(s) => out.push(s.clone()),
        serde_json::Value::Array(a) => a.iter().for_each(|x| collect_strings(x, out)),
        serde_json::Value::Object(m) => m.values().for_each(|x| collect_strings(x, out)),
        _ => {}
    }
}

#[test]
fn i1167_redaction_hides_wrapped_base64_inside_a_json_text_where_a_line_break_is_written_backslash_n()
 {
    // The recorder keeps the head of a tool call's input as compact JSON: a line break there is the two characters `\n` (or `\r\n`).
    let value = long_value();
    let set = SecretSet::new(vec![value.clone()]);
    for line_break in ["\n", "\r\n"] {
        let file = wrapped(&STANDARD.encode(&value), 76, line_break);
        let input = serde_json::json!({"path": "token.b64", "content": file}).to_string();
        // TRIGGER PRESENT: the JSON text holds the base64 with escaped line breaks, no raw line break.
        assert!(input.contains("\\n") && !input.contains('\n'), "{input}");
        let out = set.redact(&input);
        let shown = out.replace("\\r", "").replace("\\n", "");
        assert!(
            out.contains("<redacted>") && longest_base64_run(&shown) < 9,
            "{line_break:?}: the wrapped base64 in the JSON text is shown: {out}"
        );
        // Read the output as JSON: the order of its keys depends on serde_json's feature `preserve_order`, which a build of the whole
        // workspace switches on and a build of agentd alone does not.
        let read: serde_json::Value = serde_json::from_str(&out)
            .unwrap_or_else(|e| panic!("the redacted text is still JSON ({e}): {out}"));
        assert_eq!(read["path"], "token.b64", "{out}");
        let content = read["content"].as_str().unwrap_or_default();
        assert!(content.starts_with("<redacted>"), "{out}");
    }
}

#[test]
fn i1167_a_wrapped_value_is_hidden_where_a_reader_puts_the_text_on_one_line() {
    // The command a memory event shows, a tool call's title and the stop digest's detail are put on one line; a line break in them
    // becomes a space. The value is found before that, so its wrapped base64 does not reach them as one line.
    use agentd::direct::engine_stop::AttemptFacts;
    use agentd::direct::memory_words::shown_command;
    use agentd::direct::recorder::{Recorder, StopContext};
    let value = long_value();
    let set = SecretSet::new(vec![value.clone()]);
    let gnu = wrapped(&STANDARD.encode(&value), 76, "\n");
    let shown = shown_command(&format!("echo {gnu}| base64 -d"), &set).unwrap();
    assert!(
        shown.starts_with("echo <redacted>") && longest_base64_run(&shown) < 9,
        "the memory event's command shows the wrapped base64: {shown}"
    );
    let mut r = Recorder::new(Vec::new());
    r.set_secret_set(set.clone());
    r.on_tool_call(&serde_json::json!({"sessionUpdate": "tool_call", "toolCallId": "t1",
        "title": format!("run_commands: echo {gnu}"), "kind": "execute", "status": "pending", "rawInput": {}}));
    let title = r.calls()[0].title.clone();
    // The tool's name `run_commands` is itself a run of 12 base64 characters; what follows it is the command.
    let command = title.strip_prefix("run_commands: ").unwrap_or(&title);
    assert!(
        command.contains("<redacted>") && longest_base64_run(command) < 9,
        "the call's title shows the wrapped base64: {title}"
    );
    let ctx = StopContext {
        detail: Some(format!("the engine said {gnu}then stopped")),
        ..StopContext::default()
    };
    let facts = AttemptFacts {
        tool_calls: 1,
        completed: 1,
        failed_tail: 0,
        identical_tail: 0,
    };
    let digest = r.stop_digest(1, &facts, &ctx).to_value();
    let detail = digest["harness"]["detail"].as_str().unwrap_or_default();
    assert!(
        detail.contains("<redacted>") && longest_base64_run(detail) < 9,
        "the stop digest's detail shows the wrapped base64: {detail}"
    );
}

#[test]
fn i1167_redaction_hides_a_value_and_its_forms_written_by_a_json_writer_that_escapes_slash() {
    // Some JSON writers (PHP's json_encode, Go's html-safe encoder, older Java libraries) write `/` as `\/`. The stand-in token holds
    // `/`, and so does its base64 at every alignment (`???` encodes to `Pz8/`, so a run of `?` puts a `/` in each start).
    let token = format!("{}/{}", stand_in("token"), "?".repeat(24));
    let set = SecretSet::new(vec![token.clone()]);
    let standard = STANDARD.encode(&token);
    let lead = STANDARD.encode(format!("AWS:{token}"));
    // TRIGGER PRESENT: the token and its base64 hold `/`, so the escaped texts differ from every form the set had.
    assert!(token.contains('/') && standard.contains('/') && lead.contains('/'));
    for text in [token.clone(), standard, lead] {
        let escaped = text.replace('/', "\\/");
        let out = set.redact(&format!("{{\"value\":\"{escaped}\"}}"));
        assert!(
            out.contains("<redacted>") && longest_base64_run(&out.replace("\\/", "/")) < 9,
            "the \\/-escaped text is shown: {out}"
        );
    }
    // Escaped and wrapped at once: a JSON text of a file that GNU base64 wrapped, written by such a writer.
    let value = format!("{}{}", long_value(), "?".repeat(30));
    let set = SecretSet::new(vec![value.clone()]);
    let gnu = wrapped(&STANDARD.encode(&value), 76, "\n");
    assert!(
        gnu.contains('/'),
        "the trigger: the wrapped base64 holds a slash"
    );
    let json = format!(
        "{{\"content\":\"{}\"}}",
        gnu.replace('/', "\\/").replace('\n', "\\n")
    );
    let out = set.redact(&json);
    let shown = out.replace("\\/", "/").replace("\\n", "");
    assert!(
        out.contains("<redacted>") && longest_base64_run(&shown) < 9,
        "the escaped and wrapped base64 is shown: {out}"
    );
}

#[test]
fn i1167_a_value_added_later_is_hidden_in_its_encoded_forms_too() {
    let set = SecretSet::new(Vec::new());
    let token = stand_in("refreshed");
    set.add(std::slice::from_ref(&token));
    let encoded = STANDARD.encode(&token);
    let url_form = presigned_url(&stand_in("secret"), &token);
    let query = url_form
        .split("X-Amz-Security-Token=")
        .nth(1)
        .unwrap()
        .split('&')
        .next()
        .unwrap();
    let out = set.redact(&format!("{encoded} {query}"));
    assert_eq!(out, "<redacted> <redacted>");
    assert_eq!(
        set.snapshot(),
        [token],
        "the set still lists the values it was given"
    );
}

#[tokio::test(start_paused = true)]
async fn i1167_the_stored_conversation_hides_the_base64_form_of_a_value_of_the_run_set() {
    let store = Arc::new(MemStore::new());
    let dynstore: Arc<dyn ChunkStore> = store.clone();
    let w = Writer::start(
        WriterConfig {
            run_id: RUN.to_string(),
            engine: "Engine".to_string(),
            protocol: "1.38.0".to_string(),
            incarnation: ULID_A.to_string(),
            settings: Settings {
                upload_tries: 3,
                retry_base: Duration::from_millis(10),
                final_deadline: Duration::from_secs(3),
                ..Settings::default()
            },
            secrets: Vec::new(),
        },
        dynstore,
    );
    let token = stand_in("token");
    let set = SecretSet::new(Vec::new());
    w.follow_secrets(set.clone());
    set.add(std::slice::from_ref(&token));
    let encoded = URL_SAFE_NO_PAD.encode(&token);
    let message = serde_json::json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": "sess-1", "update": {
        "sessionUpdate": "tool_call_update", "toolCallId": "t1", "status": "completed",
        "content": [{"type": "content", "content": {"type": "text", "text": format!("wrote {encoded} end")}}]}}});
    w.push(Dir::FromEngine, &message, false);
    w.finish().await;
    let text: String = all_records(&store)
        .iter()
        .map(|(_, r)| r.to_string())
        .collect();
    assert!(!text.contains(&encoded), "{text}");
    assert!(text.contains("wrote <redacted> end"), "{text}");
}
