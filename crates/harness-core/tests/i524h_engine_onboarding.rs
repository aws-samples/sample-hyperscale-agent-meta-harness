//! Issue 517: adding an engine takes a profile and a template, not new Rust code in this crate, and the checklist of
//! `docs/engine-onboarding.md` names each step a new engine takes. The profile conformance test renders every profile's tool-server template
//! (the bundled profiles, the fake ACP engine included) the way agentd does (`{toolsName}` and `{toolsUrl}` replaced, nothing else), and holds
//! each rendered text and each profile to the profile rules: the rules of `validate_profile` (load and validate), and the rules of the onboarding
//! checklist that no schema expresses (one rendered JSON document with the server under the harness's tool name, no credential, no launch of a
//! program, no host outside the loopback address; a pinned binary, the Bedrock bearer token removed, hidden paths, a gate of its own and a
//! local handshake row).
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

use harness_core::engine_profile::{
    MCP_TEMPLATES_ROOT, bundled_names, bundled_profile, known_engine, load_profile, parse_profile,
};
use harness_protocol::engine_profile::{EngineProfile, RowClass};
use std::path::{Path, PathBuf};

fn repo() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// The address agentd names once the tool server answers (a loopback port), and the name the harness registers its server under.
const URL: &str = "http://127.0.0.1:3130/mcp";
const NAME: &str = "ham";
/// What agentd takes as one rendered file at most (`direct::tools::register::MAX_RENDERED`).
const MAX_RENDERED: usize = 64 * 1024;

/// The steps of the checklist, in its order: each is a `## ` heading of `docs/engine-onboarding.md`.
const STEPS: [&str; 9] = [
    "1. Profile",
    "2. Pins and fetch",
    "3. Template of the tool server",
    "4. Hidden paths",
    "5. Telemetry switches",
    "6. Rows",
    "7. Parity column",
    "8. Catalog rows",
    "9. Display name",
];

/// The engines the checklist works through, and those it plans with their open questions.
const WORKED: [&str; 3] = ["Cline", "OpenCode", "Codex"];
const PLANNED: [&str; 2] = ["Pi", "Kiro CLI"];

/// What agentd does with a template: replace each `{name}` it knows (`direct::tools::register::render`).
fn render(text: &str) -> String {
    text.replace("{toolsName}", NAME).replace("{toolsUrl}", URL)
}

/// The words a template may never hold, in any case: a credential, a header that could carry one, or a program to start in place of a URL.
const FORBIDDEN: [&str; 9] = [
    "token",
    "bearer",
    "authorization",
    "header",
    "password",
    "secret",
    "apikey",
    "\"command\"",
    "\"args\"",
];

/// The profile rules of a rendered template and its profile. `Err` names the profile and the rule.
fn conforms(p: &EngineProfile, template: Option<&str>) -> Result<(), String> {
    let name = &p.name;
    // The profile rules of the loader.
    harness_core::engine_profile::validate_profile(p).map_err(|e| format!("{name}: {e}"))?;
    // The rules of the checklist that no schema expresses.
    if !p.env_remove.iter().any(|v| v == "AWS_BEARER_TOKEN_BEDROCK") {
        return Err(format!(
            "{name}: envRemove does not remove AWS_BEARER_TOKEN_BEDROCK"
        ));
    }
    if p.hidden_paths.is_empty() {
        return Err(format!("{name}: no hiddenPaths"));
    }
    if !p
        .rows
        .iter()
        .any(|r| r.local && r.class == RowClass::Gating && r.id.starts_with("K0"))
    {
        return Err(format!("{name}: no local gating handshake row K0"));
    }
    if p.env.keys().chain(p.env.values()).any(|s| {
        let l = s.to_ascii_lowercase();
        l.contains("key_id") || l.contains("secret") || l.contains("token")
    }) {
        return Err(format!("{name}: [env] names a credential"));
    }
    let registration = p.mcp.as_ref().and_then(|m| m.registration());
    match (registration, template) {
        (None, None) => Ok(()),
        (None, Some(_)) => Err(format!("{name}: a template with no file registration")),
        (Some(r), None) => Err(format!(
            "{name}: the template {} cannot be read",
            r.template
        )),
        (Some(r), Some(text)) => {
            if !r.template.starts_with(MCP_TEMPLATES_ROOT) {
                return Err(format!(
                    "{name}: the template {} is outside {MCP_TEMPLATES_ROOT}",
                    r.template
                ));
            }
            for word in ["{toolsName}", "{toolsUrl}"] {
                if !text.contains(word) {
                    return Err(format!("{name}: the template lacks {word}"));
                }
            }
            let rendered = render(text);
            if rendered.contains('{') && rendered.contains("{tools") {
                return Err(format!("{name}: a placeholder is left after rendering"));
            }
            if rendered.len() > MAX_RENDERED {
                return Err(format!(
                    "{name}: the rendered file is larger than {MAX_RENDERED} bytes"
                ));
            }
            let doc = json::parse(&rendered)
                .map_err(|e| format!("{name}: the rendered template is no JSON document: {e}"))?;
            let json::Value::Object(top) = &doc else {
                return Err(format!("{name}: the rendered template is no JSON object"));
            };
            let [(table, servers)] = top.as_slice() else {
                return Err(format!(
                    "{name}: the rendered template has {} top-level members, not one table",
                    top.len()
                ));
            };
            let json::Value::Object(servers) = servers else {
                return Err(format!("{name}: {table} is no object"));
            };
            let [(server, entry)] = servers.as_slice() else {
                return Err(format!(
                    "{name}: {table} names {} servers, not one",
                    servers.len()
                ));
            };
            if server != NAME {
                return Err(format!(
                    "{name}: the server is registered as {server:?}, not as {NAME:?}"
                ));
            }
            if !matches!(entry, json::Value::Object(_)) {
                return Err(format!("{name}: the server entry is no object"));
            }
            let urls = entry.strings();
            if !urls.iter().any(|s| s == URL) {
                return Err(format!(
                    "{name}: the server entry does not hold the address agentd named"
                ));
            }
            if let Some(other) = urls.iter().find(|s| s.contains("://") && *s != URL) {
                return Err(format!(
                    "{name}: the template names another address, {other}"
                ));
            }
            let lower = rendered.to_ascii_lowercase();
            if let Some(word) = FORBIDDEN.iter().find(|w| lower.contains(*w)) {
                return Err(format!("{name}: the template holds {word}"));
            }
            Ok(())
        }
    }
}

/// The template text of a profile's file registration, read under the templates root; `None` without one or when it cannot be read.
fn template_of(p: &EngineProfile) -> Option<String> {
    let r = p.mcp.as_ref()?.registration()?;
    std::fs::read_to_string(repo().join(r.template)).ok()
}

/// A small JSON reader of the test's own: this crate has no JSON dependency, and the test adds none. It reads RFC 8259 text into values
/// whose objects keep their members in order (a repeated member name is refused, so a template cannot name a key twice).
mod json {
    #[derive(Debug, PartialEq)]
    pub enum Value {
        Null,
        Bool(bool),
        Number(String),
        String(String),
        Array(Vec<Value>),
        Object(Vec<(String, Value)>),
    }

    impl Value {
        /// Every string of the value, members' names left out, depth first.
        pub fn strings(&self) -> Vec<String> {
            match self {
                Value::String(s) => vec![s.clone()],
                Value::Array(a) => a.iter().flat_map(Value::strings).collect(),
                Value::Object(m) => m.iter().flat_map(|(_, v)| v.strings()).collect(),
                _ => Vec::new(),
            }
        }
    }

    pub fn parse(text: &str) -> Result<Value, String> {
        let b = text.as_bytes();
        let mut i = 0;
        let v = value(b, &mut i, 0)?;
        ws(b, &mut i);
        if i != b.len() {
            return Err(format!("text after the value at byte {i}"));
        }
        Ok(v)
    }

    fn ws(b: &[u8], i: &mut usize) {
        while *i < b.len() && matches!(b[*i], b' ' | b'\t' | b'\n' | b'\r') {
            *i += 1;
        }
    }

    fn value(b: &[u8], i: &mut usize, depth: usize) -> Result<Value, String> {
        if depth > 32 {
            return Err("nested too deep".into());
        }
        ws(b, i);
        match b.get(*i) {
            Some(b'{') => {
                *i += 1;
                let mut m: Vec<(String, Value)> = Vec::new();
                ws(b, i);
                if b.get(*i) == Some(&b'}') {
                    *i += 1;
                    return Ok(Value::Object(m));
                }
                loop {
                    ws(b, i);
                    let k = string(b, i)?;
                    if m.iter().any(|(n, _)| *n == k) {
                        return Err(format!("the member {k:?} is named twice"));
                    }
                    ws(b, i);
                    if b.get(*i) != Some(&b':') {
                        return Err(format!("no ':' at byte {i}"));
                    }
                    *i += 1;
                    let v = value(b, i, depth + 1)?;
                    m.push((k, v));
                    ws(b, i);
                    match b.get(*i) {
                        Some(b',') => *i += 1,
                        Some(b'}') => {
                            *i += 1;
                            return Ok(Value::Object(m));
                        }
                        _ => return Err(format!("no ',' or '}}' at byte {i}")),
                    }
                }
            }
            Some(b'[') => {
                *i += 1;
                let mut a = Vec::new();
                ws(b, i);
                if b.get(*i) == Some(&b']') {
                    *i += 1;
                    return Ok(Value::Array(a));
                }
                loop {
                    a.push(value(b, i, depth + 1)?);
                    ws(b, i);
                    match b.get(*i) {
                        Some(b',') => *i += 1,
                        Some(b']') => {
                            *i += 1;
                            return Ok(Value::Array(a));
                        }
                        _ => return Err(format!("no ',' or ']' at byte {i}")),
                    }
                }
            }
            Some(b'"') => string(b, i).map(Value::String),
            Some(b't') if b[*i..].starts_with(b"true") => {
                *i += 4;
                Ok(Value::Bool(true))
            }
            Some(b'f') if b[*i..].starts_with(b"false") => {
                *i += 5;
                Ok(Value::Bool(false))
            }
            Some(b'n') if b[*i..].starts_with(b"null") => {
                *i += 4;
                Ok(Value::Null)
            }
            Some(c) if *c == b'-' || c.is_ascii_digit() => {
                let start = *i;
                *i += 1;
                while *i < b.len()
                    && matches!(b[*i], b'0'..=b'9' | b'.' | b'e' | b'E' | b'+' | b'-')
                {
                    *i += 1;
                }
                let n = std::str::from_utf8(&b[start..*i]).unwrap().to_string();
                n.parse::<f64>().map_err(|_| format!("a bad number {n}"))?;
                Ok(Value::Number(n))
            }
            _ => Err(format!("no value at byte {i}")),
        }
    }

    fn string(b: &[u8], i: &mut usize) -> Result<String, String> {
        if b.get(*i) != Some(&b'"') {
            return Err(format!("no string at byte {i}"));
        }
        *i += 1;
        let mut out = Vec::new();
        while let Some(&c) = b.get(*i) {
            *i += 1;
            match c {
                b'"' => return String::from_utf8(out).map_err(|e| e.to_string()),
                b'\\' => {
                    let e = *b.get(*i).ok_or("a cut escape")?;
                    *i += 1;
                    match e {
                        b'"' | b'\\' | b'/' => out.push(e),
                        b'n' => out.push(b'\n'),
                        b't' => out.push(b'\t'),
                        b'r' => out.push(b'\r'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'u' => {
                            let hex = b.get(*i..*i + 4).ok_or("a cut escape")?;
                            let cp = u32::from_str_radix(
                                std::str::from_utf8(hex).map_err(|e| e.to_string())?,
                                16,
                            )
                            .map_err(|e| e.to_string())?;
                            *i += 4;
                            let ch = char::from_u32(cp).ok_or("a surrogate escape")?;
                            out.extend_from_slice(ch.to_string().as_bytes());
                        }
                        _ => return Err(format!("a bad escape at byte {i}")),
                    }
                }
                c if c < 0x20 => {
                    return Err(format!("a control character in a string at byte {i}"));
                }
                c => out.push(c),
            }
        }
        Err("a string that does not end".into())
    }
}

// ---- the tests ------------------------------------------------------------------------------------------------------------------

#[test]
fn i524h_every_profile_and_its_rendered_template_conform_to_the_profile_rules() {
    let names = bundled_names();
    assert!(
        names.contains(&"codex") && names.contains(&"fake-acp"),
        "{names:?}"
    );
    for name in names {
        let p = bundled_profile(known_engine(name).unwrap())
            .unwrap()
            .unwrap();
        // The bundled text is the file on the disk: a profile is the same for the boundaries and for agentd.
        assert_eq!(
            load_profile(&repo().join(format!("engine/profiles/{name}.toml"))).unwrap(),
            p,
            "{name}"
        );
        conforms(&p, template_of(&p).as_deref()).unwrap_or_else(|e| panic!("{e}"));
    }
}

#[test]
fn i524h_the_conformance_test_refuses_a_template_or_a_profile_that_breaks_a_rule() {
    let p = bundled_profile(known_engine("codex").unwrap())
        .unwrap()
        .unwrap();
    let good = template_of(&p).unwrap();
    let refused = |text: &str, rule: &str| {
        let e = conforms(&p, Some(text)).unwrap_err();
        assert!(e.contains(rule), "{e} (wanted: {rule})");
    };
    // The address agentd names has to be the server's: a template that keeps the placeholder in another member and names a fixed address
    // for the server is refused.
    refused(
        &good
            .replace(
                "\"url\": \"{toolsUrl}\"",
                "\"url\": \"http://127.0.0.1:1/mcp\"",
            )
            .replace(
                "\"enabled\": true",
                "\"enabled\": true, \"note\": \"{toolsUrl}x\"",
            ),
        "does not hold the address",
    );
    refused(&good.replace("{toolsName}", "other"), "lacks {toolsName}");
    refused(
        &good.replace(
            "\"enabled\": true",
            "\"enabled\": true, \"bearer_token_env_var\": \"X\"",
        ),
        "holds token",
    );
    refused(
        &good.replace(
            "\"enabled\": true",
            "\"enabled\": true, \"command\": \"sh\"",
        ),
        "holds \"command\"",
    );
    refused(
        &good.replace(
            "\"enabled\": true",
            "\"enabled\": true, \"mirror\": \"https://example.com/mcp\"",
        ),
        "another address",
    );
    refused(
        &good.replace("\"enabled\": true", "\"enabled\": true, \"enabled\": false"),
        "named twice",
    );
    refused(&format!("{good}{{}}"), "no JSON document");
    refused(
        &format!("{{\"a\": {{}}, {}", &good.trim_start()[1..]),
        "not one table",
    );
    refused("[\"{toolsName}\", \"{toolsUrl}\"]", "no JSON object");
    assert!(conforms(&p, None).unwrap_err().contains("cannot be read"));
    // A profile that breaks a rule of the checklist is refused by the rule's words.
    let text = std::fs::read_to_string(repo().join("engine/profiles/codex.toml")).unwrap();
    let keeps_token = parse_profile(&text.replace(
        "envRemove = [\"AWS_BEARER_TOKEN_BEDROCK\", ",
        "envRemove = [",
    ))
    .unwrap();
    assert!(
        conforms(&keeps_token, Some(&good))
            .unwrap_err()
            .contains("AWS_BEARER_TOKEN_BEDROCK")
    );
    let no_k0 = parse_profile(&text.replace(
        "id = \"K0-X\"\nclass = \"gating\"\nlocal = true",
        "id = \"K0-X\"\nclass = \"gating\"",
    ))
    .unwrap();
    assert!(
        conforms(&no_k0, Some(&good))
            .unwrap_err()
            .contains("handshake row")
    );
}

/// The checklist names each step a new engine takes, in order, with Cline, OpenCode and Codex worked through and Pi and Kiro CLI planned with
/// their open questions; each step names the file or test that holds it, and every such path exists.
#[test]
fn i524h_the_onboarding_checklist_names_each_step_and_the_engines() {
    let page = std::fs::read_to_string(repo().join("docs/engine-onboarding.md")).unwrap();
    let headings: Vec<&str> = page.lines().filter_map(|l| l.strip_prefix("## ")).collect();
    let steps: Vec<&str> = headings
        .iter()
        .copied()
        .filter(|h| h.chars().next().is_some_and(|c| c.is_ascii_digit()))
        .collect();
    assert_eq!(steps, STEPS, "the steps of the checklist, in order");
    let section = |title: &str| -> &str {
        let start = page
            .find(&format!("\n## {title}\n"))
            .unwrap_or_else(|| panic!("no section {title:?}"));
        let body = &page[start + 4 + title.len()..];
        &body[..body.find("\n## ").unwrap_or(body.len())]
    };
    for step in STEPS {
        let body = section(step);
        for engine in WORKED {
            assert!(
                body.contains(&format!("- {engine}:")),
                "{step}: no worked entry for {engine}"
            );
        }
        // Each step names at least one file of the repository, and each named path exists.
        let paths: Vec<&str> = body
            .split('`')
            .skip(1)
            .step_by(2)
            .filter(|s| {
                s.contains('/')
                    && !s.contains(' ')
                    && !s.contains('{')
                    && !s.contains('*')
                    && !s.starts_with('$')
                    && !s.starts_with('/')
            })
            .collect();
        assert!(!paths.is_empty(), "{step}: names no file");
        for rel in paths {
            let rel = rel.split("::").next().unwrap().trim_end_matches('/');
            assert!(
                Path::new(&repo().join(rel)).exists(),
                "{step}: {rel} does not exist"
            );
        }
    }
    let planned = section("Planned engines");
    for engine in PLANNED {
        let at = planned
            .find(&format!("### {engine}\n"))
            .unwrap_or_else(|| panic!("no planned entry for {engine}"));
        let rest = &planned[at..];
        let entry = &rest[..rest[4..].find("\n### ").map_or(rest.len(), |e| e + 4)];
        assert!(
            entry.contains("Open questions:") && entry.contains('?'),
            "{engine}: no open questions"
        );
    }
}
