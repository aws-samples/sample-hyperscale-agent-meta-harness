//! Issue 524, the guard of the Codex arm: the launches of Cline and of the second engine are what they were. Each is the launch a direct run
//! makes (`engine::launch::standalone`): its argv, its whole environment and the bytes of every file its emitter wrote, with the scratch folder
//! as `<root>` and the time stamp of Cline's provider file as `<time>`. The golden file was recorded on the base, before the Codex arm;
//! `I524_GOLDEN_WRITE=1` rewrites it.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;

use agentd::engine::launch::{Standalone, standalone};
use serde_json::{Value, json};

const GOLDEN: &str = "tests/i524_support/golden_launches.json";

fn rendered(engine: &str, model: &str) -> Value {
    let root = common::scratch(&format!("i524-guard-{engine}"));
    let launch = standalone(&Standalone {
        engine,
        profiles_dir: &common::repo_root().join("engine/profiles"),
        root: &root,
        model,
        region: "us-west-2",
        command_timeout_s: Some(300),
        endpoint: None,
        idle_timeout: None,
    })
    .unwrap();
    let at = root.display().to_string();
    let mask = |s: &str| s.replace(&at, "<root>");
    let time = regex::Regex::new(r#""updatedAt": "[^"]*""#).unwrap();
    // Every file the launch left under its folder, the emitter's and the locked settings alike, by its path below the folder; a link by its target.
    let mut found = Vec::new();
    walk(&root, &mut found);
    let files: serde_json::Map<String, Value> = found
        .iter()
        .map(|p| {
            let meta = std::fs::symlink_metadata(p).unwrap();
            let text = if meta.file_type().is_symlink() {
                format!(
                    "link to {}",
                    mask(&std::fs::read_link(p).unwrap().display().to_string())
                )
            } else {
                mask(&std::fs::read_to_string(p).unwrap())
            };
            (
                mask(&p.display().to_string()),
                json!(time.replace_all(&text, r#""updatedAt": "<time>""#)),
            )
        })
        .collect();
    json!({
        "argv": launch.argv.iter().map(|a| mask(a)).collect::<Vec<_>>(),
        "env": launch.env.iter().map(|(k, v)| (k.clone(), json!(mask(v)))).collect::<serde_json::Map<_, _>>(),
        "emitted": launch.files.iter().map(|p| mask(&p.display().to_string())).collect::<Vec<_>>(),
        "files": files,
        "readyLine": launch.ready_line,
    })
}

/// Whitespace, indentation, the compact or pretty form, the way a number or a string is written and the end of the text stay compared byte for
/// byte.
fn as_json_or_text(text: &str) -> Value {
    let t = text.trim_start();
    if (t.starts_with('{') || t.starts_with('['))
        && serde_json::from_str::<Value>(text).is_ok()
        && let Some(sorted) = key_sorted(text)
    {
        return json!({ "jsonKeysSorted": sorted });
    }
    json!(text)
}

/// `text`, a JSON text, with the members of each object put in the order of their keys (as serde_json's sorted map orders them: by the bytes
/// of the decoded key) and every other byte kept: the whitespace between the tokens stays where it stood in the text, so the `n`th separator
/// of an object stays its `n`th, and a value's own text is kept as written. `None` for a text this reader does not take.
fn key_sorted(text: &str) -> Option<String> {
    let mut r = Reader {
        b: text.as_bytes(),
        at: 0,
    };
    let lead = r.ws();
    let v = r.value()?;
    let trail = r.ws();
    (r.at == r.b.len()).then(|| format!("{lead}{v}{trail}"))
}

struct Reader<'a> {
    b: &'a [u8],
    at: usize,
}

impl Reader<'_> {
    fn ws(&mut self) -> String {
        let start = self.at;
        while self.at < self.b.len() && matches!(self.b[self.at], b' ' | b'\n' | b'\r' | b'\t') {
            self.at += 1;
        }
        String::from_utf8(self.b[start..self.at].to_vec()).unwrap()
    }

    fn eat(&mut self, c: u8) -> Option<()> {
        (self.b.get(self.at) == Some(&c)).then(|| self.at += 1)
    }

    fn string(&mut self) -> Option<String> {
        let start = self.at;
        self.eat(b'"')?;
        while *self.b.get(self.at)? != b'"' {
            self.at += if self.b[self.at] == b'\\' { 2 } else { 1 };
        }
        self.at += 1;
        String::from_utf8(self.b[start..self.at].to_vec()).ok()
    }

    fn value(&mut self) -> Option<String> {
        match *self.b.get(self.at)? {
            b'{' => self.object(),
            b'[' => self.array(),
            b'"' => self.string(),
            _ => {
                let start = self.at;
                while self.at < self.b.len()
                    && !matches!(
                        self.b[self.at],
                        b',' | b']' | b'}' | b' ' | b'\n' | b'\r' | b'\t'
                    )
                {
                    self.at += 1;
                }
                (self.at > start)
                    .then(|| String::from_utf8(self.b[start..self.at].to_vec()).ok())?
            }
        }
    }

    /// `[` and `{` alike: the items between the brackets and the separators around them, in place; an object's items sorted by key.
    fn items(&mut self, open: u8, close: u8) -> Option<String> {
        self.eat(open)?;
        let first = self.ws();
        let mut items: Vec<(String, String)> = Vec::new();
        let mut seps: Vec<String> = Vec::new();
        if self.eat(close).is_none() {
            loop {
                let item = if open == b'{' {
                    let key = self.string()?;
                    let (a, _, b) = (self.ws(), self.eat(b':')?, self.ws());
                    let v = self.value()?;
                    (
                        serde_json::from_str::<String>(&key).ok()?,
                        format!("{key}{a}:{b}{v}"),
                    )
                } else {
                    (String::new(), self.value()?)
                };
                items.push(item);
                let after = self.ws();
                if self.eat(b',').is_some() {
                    seps.push(format!("{after},{}", self.ws()));
                } else {
                    self.eat(close)?;
                    seps.push(after);
                    break;
                }
            }
        }
        if open == b'{' {
            items.sort_by(|x, y| x.0.cmp(&y.0));
        }
        let mut out = format!("{}{first}", open as char);
        for ((_, item), sep) in items.iter().zip(&seps) {
            out.push_str(item);
            out.push_str(sep);
        }
        out.push(close as char);
        Some(out)
    }

    fn object(&mut self) -> Option<String> {
        self.items(b'{', b'}')
    }

    fn array(&mut self) -> Option<String> {
        self.items(b'[', b']')
    }
}

fn walk(dir: &std::path::Path, out: &mut Vec<std::path::PathBuf>) {
    let mut entries: Vec<_> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .collect();
    entries.sort();
    for p in entries {
        let meta = std::fs::symlink_metadata(&p).unwrap();
        if meta.is_dir() {
            walk(&p, out);
        } else {
            out.push(p);
        }
    }
}

#[test]
fn i524_cline_and_the_second_engine_launch_byte_for_byte_as_before() {
    let now = json!({
        "cline": rendered("cline", "us.anthropic.claude-opus-5-5"),
        "opencode": rendered("opencode", "us.anthropic.claude-opus-5-5"),
    });
    let path = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join(GOLDEN);
    if std::env::var_os("I524_GOLDEN_WRITE").is_some() {
        let mut text = serde_json::to_string_pretty(&now).unwrap();
        text.push('\n');
        std::fs::write(&path, text).unwrap();
    }
    let golden: Value = serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
    // X19: both sides read the same way, a JSON text with the members of each object in key order and every other byte kept, so the recording stays the base's bytes and the compare does not
    // depend on the serde_json features of the build that runs it.
    let (now, golden) = (comparable(now), comparable(golden));
    assert_eq!(differences(&now, &golden), Vec::<String>::new());
    assert_eq!(now, golden);
}

/// A rendered launch (or the recording) with each file's text and each environment value read by [`as_json_or_text`].
fn comparable(mut v: Value) -> Value {
    for launch in v.as_object_mut().into_iter().flat_map(|m| m.values_mut()) {
        for member in ["files", "env"] {
            if let Some(m) = launch.get_mut(member).and_then(Value::as_object_mut) {
                for value in m.values_mut() {
                    if let Some(text) = value.as_str() {
                        *value = as_json_or_text(text);
                    }
                }
            }
        }
    }
    v
}

/// X19: the guard passes whatever order serde_json keeps a map's keys in: the same JSON text with its keys in another order is the same
/// launch, and a text whose content differs is not.
#[test]
fn x19_the_guard_reads_a_json_text_by_its_content_and_not_its_key_order() {
    let a = json!({"cline": {"files": {"f": "{\n  \"b\": 1,\n  \"a\": {\"y\": 2, \"x\": 3}\n}\n"}, "env": {"E": "plain"}}});
    let b = json!({"cline": {"files": {"f": "{\n  \"a\": {\"x\": 3, \"y\": 2},\n  \"b\": 1\n}\n"}, "env": {"E": "plain"}}});
    assert_eq!(comparable(a.clone()), comparable(b));
    let c = json!({"cline": {"files": {"f": "{\n  \"a\": {\"x\": 3, \"y\": 2},\n  \"b\": 2\n}\n"}, "env": {"E": "plain"}}});
    assert_ne!(comparable(a.clone()), comparable(c));
    let d = json!({"cline": {"files": {"f": "{\n  \"b\": 1,\n  \"a\": {\"y\": 2, \"x\": 3}\n}\n"}, "env": {"E": "other"}}});
    assert_ne!(comparable(a), comparable(d));
}

/// Issue 524: the guard forgives the key order of a JSON text and nothing else. A file the emitter wrote in serde_json's
/// pretty form that comes out compact, with another indentation or with a number written another way is another launch, and so is an
/// environment value that changes the other way; the same text with its keys in another order is the same launch.
#[test]
fn int_x_codexfix_the_guard_holds_the_form_of_a_json_text_and_forgives_only_key_order() {
    let file = |text: &str| json!({"cline": {"files": {"f": text}, "env": {}}});
    let env = |text: &str| json!({"opencode": {"files": {}, "env": {"E": text}}});
    let pretty =
        "{\n  \"b\": 1,\n  \"a\": {\n    \"y\": 2.5,\n    \"x\": [\n      3\n    ]\n  }\n}\n";
    let reordered =
        "{\n  \"a\": {\n    \"x\": [\n      3\n    ],\n    \"y\": 2.5\n  },\n  \"b\": 1\n}\n";
    assert_eq!(comparable(file(pretty)), comparable(file(reordered)));
    for other in [
        // compact
        "{\"b\":1,\"a\":{\"y\":2.5,\"x\":[3]}}\n",
        // four spaces
        "{\n    \"b\": 1,\n    \"a\": {\n        \"y\": 2.5,\n        \"x\": [\n            3\n        ]\n    }\n}\n",
        // a number written another way
        "{\n  \"b\": 1,\n  \"a\": {\n    \"y\": 25e-1,\n    \"x\": [\n      3\n    ]\n  }\n}\n",
        // no newline at the end
        "{\n  \"b\": 1,\n  \"a\": {\n    \"y\": 2.5,\n    \"x\": [\n      3\n    ]\n  }\n}",
    ] {
        assert_ne!(comparable(file(pretty)), comparable(file(other)), "{other}");
    }
    let compact = "{\"b\":1,\"a\":{\"y\":2.5,\"x\":[3]}}";
    assert_eq!(
        comparable(env(compact)),
        comparable(env("{\"a\":{\"x\":[3],\"y\":2.5},\"b\":1}"))
    );
    assert_ne!(
        comparable(env(compact)),
        comparable(env("{\"b\": 1, \"a\": {\"y\": 2.5, \"x\": [3]}}"))
    );
    assert_ne!(comparable(env(compact)), comparable(env(pretty.trim_end())));
}

/// Every engine and member (`argv`, `env`, `emitted`, `files`, `readyLine`) in which the launch of now and the recorded one differ, each
/// named with the side that lacks it, so a host where the guard fails says which side changed.
fn differences(now: &Value, golden: &Value) -> Vec<String> {
    let mut out = Vec::new();
    let empty = serde_json::Map::new();
    let engines = |v: &Value| {
        v.as_object()
            .map(|m| m.keys().cloned().collect::<Vec<_>>())
            .unwrap_or_default()
    };
    let mut names = engines(now);
    names.extend(engines(golden));
    names.sort();
    names.dedup();
    for engine in names {
        let a = now[&engine].as_object().unwrap_or(&empty);
        let b = golden[&engine].as_object().unwrap_or(&empty);
        let mut members: Vec<&String> = a.keys().chain(b.keys()).collect();
        members.sort();
        members.dedup();
        for m in members {
            match (a.get(m), b.get(m)) {
                (Some(_), None) => {
                    out.push(format!("{engine}.{m}: in the launch, not in the recording"))
                }
                (None, Some(_)) => {
                    out.push(format!("{engine}.{m}: in the recording, not in the launch"))
                }
                (Some(x), Some(y)) if x != y => out.push(format!(
                    "{engine}.{m}: the launch has {x}, the recording {y}"
                )),
                _ => {}
            }
        }
    }
    out
}

#[test]
fn i524_the_guard_names_the_member_and_the_side_that_lacks_it() {
    let launch =
        json!({"cline": {"argv": ["a"], "emitted": ["<root>/data/settings/providers.json"]}});
    let recording = json!({"cline": {"argv": ["a"]}});
    assert_eq!(
        differences(&launch, &recording),
        ["cline.emitted: in the launch, not in the recording"]
    );
    assert_eq!(
        differences(&recording, &launch),
        ["cline.emitted: in the recording, not in the launch"]
    );
    assert!(differences(&launch, &launch).is_empty());
}
