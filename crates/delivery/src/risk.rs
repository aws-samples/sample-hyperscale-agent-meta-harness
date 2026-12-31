//! The advisory risk report of a run's own change. Pinned code outside the session scores
//! the change `base..head` of the verified bundle by fixed rules: each of the eight dimensions gets a floor from 0 to 3 with the signals
//! behind it, the policy's hard stops are matched against the changed paths (renames included) and the added lines, and the weighted total
//! gives one of three dispositions: `agent-ready` (0 to 5), `agent-draft` (6 to 10) or `human-led` (11 or more, or any hard stop).
//!
//! The policy is read from the run's base commit, never from the head, so a run cannot change the policy that assesses its own change:
//! `.ham/policy/pr-risk.toml` ([`POLICY_PATH`]), or the repository path that the one-line file `.ham/policy/path` ([`LOCATOR_PATH`]) names at
//! that commit. A change of the policy file or of the locator in `base..head` is a hard stop. Without a policy file the built-in policy
//! ([`BUILT_IN_POLICY`]: no hard stops, default anchors, weight 1 each) applies and the report says so; `report = "off"` at the base gives
//! no report. A policy that does not parse is a hard stop and the built-in rules apply.
//!
//! The report is advisory. It changes no check, no outcome label and no delivery; the pull request quotes one line of it.
//! The bundle validator writes it after its
//! checks passed and ignores a write that fails (`runs/<run>/deliverable/risk.json`, [`risk_key`]), and the packager computes the same report
//! with the same code from the bundle it packages, adds the commands the harness itself ran in the clean checkout
//! (`evidence/test-report.json`), and puts `RISK.md` and `evidence/risk.json` into both zips. What the run's own log said about a command
//! (agent-reported) is listed apart and never lowers a floor. A base commit the bundle does not hold (the root commit of a flattened zip
//! export) gives no report: [`compute`] answers why ([`base_not_held`]) and the packager writes the files of [`unavailable`].

use crate::error::DeliveryError;
use crate::files::sha256_hex;
use crate::git::{Delta, EMPTY_TREE, Git};
use crate::glob::Glob;
use crate::risk_model::RecordRead;
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

/// `schemaVersion` of `risk.json`.
pub const SCHEMA_VERSION: u32 = 1;
/// The rules of this module, named in every report; a change of a rule raises the number.
pub const EVALUATOR: &str = "delivery-risk/1";
/// The default place of the policy in the repository.
pub const POLICY_PATH: &str = ".ham/policy/pr-risk.toml";
/// The one-line file that names another place for the policy (the setting a repository owns).
pub const LOCATOR_PATH: &str = ".ham/policy/path";
/// The eight dimensions, in the order of the report.
pub const DIMENSIONS: [&str; 8] = [
    "diff-size",
    "blast-radius",
    "reversibility",
    "spec-ambiguity",
    "verification-gaps",
    "data-sensitivity",
    "architectural-novelty",
    "dependency-ci-infra",
];
/// The most bytes of added text the content rules read per file; the rest of a larger file is not read (the report says so).
pub const MAX_SCAN_BYTES: usize = 1024 * 1024;
/// The most hard stops a report lists; the count says how many there were.
pub const MAX_HARD_STOPS: usize = 200;

/// The built-in policy: what applies when the base commit holds no policy file. Its SHA-256 names it in the report.
pub const BUILT_IN_POLICY: &str = r#"# The built-in risk policy: no hard-stop lists, default anchors, weight 1 on each dimension.
report = "on"
generated = []

[dispositions]
agent-draft = 6
human-led = 11

[hard-stops]
paths = []
patterns = []
"#;

/// The risk report's file names in a zip and the words of their `## Contents` lines.
pub const RISK_MD: &str = "RISK.md";
pub const RISK_JSON: &str = "evidence/risk.json";
pub const RISK_MD_LINE: &str = "the advisory risk report of this change: the eight dimensions and the hard stops, by the policy of the base commit";
pub const RISK_JSON_LINE: &str = "the same report as data, with the signals behind each floor";

/// `runs/<run>/deliverable/risk.json`, beside the change record.
pub fn risk_key(run_id: &str) -> String {
    format!("runs/{run_id}/deliverable/risk.json")
}

/// Whether the report is written.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum ReportMode {
    #[default]
    On,
    Off,
}

/// One dimension of the policy: its weight and the words of its four anchors (0 to 3). An anchor left out keeps the default words.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DimensionPolicy {
    #[serde(default)]
    pub weight: Option<u32>,
    #[serde(default)]
    pub anchors: Option<Vec<String>>,
}

/// The totals at which a disposition starts.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Thresholds {
    #[serde(default = "default_draft")]
    pub agent_draft: u32,
    #[serde(default = "default_human")]
    pub human_led: u32,
}

fn default_draft() -> u32 {
    6
}
fn default_human() -> u32 {
    11
}

impl Default for Thresholds {
    fn default() -> Self {
        Thresholds {
            agent_draft: default_draft(),
            human_led: default_human(),
        }
    }
}

/// Paths and added-line patterns that need a person's review whatever the total.
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HardStops {
    #[serde(default)]
    pub paths: Vec<String>,
    /// Regular expressions (Rust `regex` syntax) matched against each added line.
    #[serde(default)]
    pub patterns: Vec<String>,
}

/// The policy file (`pr-risk.toml`).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "kebab-case")]
pub struct Policy {
    #[serde(default)]
    pub report: ReportMode,
    /// Globs of generated files, which the diff size leaves out.
    #[serde(default)]
    pub generated: Vec<String>,
    #[serde(default)]
    pub dimensions: BTreeMap<String, DimensionPolicy>,
    #[serde(default)]
    pub dispositions: Thresholds,
    #[serde(default)]
    pub hard_stops: HardStops,
    /// Change kinds that raise no hard stop of the policy's lists: `docs` (Markdown and text files, `docs/`), `tests` (test files),
    /// `generated` (the `generated` globs). A change of the policy file is never exempt.
    #[serde(default)]
    pub exempt: Vec<String>,
    /// Issue 762: whether the utility model's bounded scores join the report (`on`, the default) or the fixed report stands alone (`off`).
    #[serde(default)]
    pub model: ReportMode,
}

/// The change kinds `exempt` may name.
pub const EXEMPT_KINDS: [&str; 3] = ["docs", "tests", "generated"];

/// The words of each dimension's anchors 0 to 3, which say what the fixed floor of that number means.
pub fn default_anchors(id: &str) -> [&'static str; 4] {
    match id {
        "diff-size" => [
            "under 50 changed lines in under 10 files",
            "50 to 199 changed lines, or 10 to 29 files",
            "200 to 799 changed lines, or 30 to 99 files",
            "800 changed lines or more, or 100 files or more",
        ],
        "blast-radius" => [
            "one area of the repository (tests, docs and generated files not counted)",
            "two or three areas",
            "four to six areas",
            "seven areas or more",
        ],
        "reversibility" => [
            "no migration file and no removed source file",
            "a source file removed",
            "a migration file added or changed",
            "a migration that drops or truncates data",
        ],
        "spec-ambiguity" => [
            "no open-question marker added",
            "one or two markers added (TODO, FIXME, XXX, TBD)",
            "three to nine markers added",
            "ten markers or more added",
        ],
        "verification-gaps" => [
            "no source change without a test change, and no failing command",
            "source and tests changed, and the harness ran no test command in the clean checkout",
            "source files changed and no test file added or changed",
            "a command the harness ran in the clean checkout failed or timed out",
        ],
        "data-sensitivity" => [
            "no sensitive path",
            "a configuration file changed",
            "a path of identity, access, payment, personal data or cryptography",
            "a key or environment file, or a secret scanner finding",
        ],
        "architectural-novelty" => [
            "no new top-level folder of code and no new module",
            "a new top-level folder of code (tests, docs and generated files not counted)",
            "a new module: a build manifest added",
            "three new modules or more",
        ],
        _ => [
            "no manifest, lockfile, CI or infrastructure file",
            "a dependency manifest or lockfile changed",
            "a CI, workflow or infrastructure-as-code file changed",
            "CI and infrastructure files changed, or either with dependencies",
        ],
    }
}

/// The most globs or patterns one list of a policy may hold.
const MAX_RULES: usize = 500;
/// The most characters of one glob of a policy (`generated`, `hard-stops.paths`).
pub const MAX_GLOB_CHARS: usize = 1024;
/// Issue 761: the most characters of all the globs of a policy together (`generated` and `hard-stops.paths`).
pub const MAX_TOTAL_GLOB_CHARS: usize = 65_536;

impl Policy {
    /// Reads a policy file. A file that does not parse, names a dimension or change kind this module does not know, gives an anchor
    /// list that is not four entries long, orders its thresholds wrongly or holds a pattern that does not compile is refused with the
    /// reason.
    pub fn parse(text: &str) -> Result<Policy, String> {
        let p: Policy = toml::from_str(text).map_err(|e| one_line(&e.to_string()))?;
        for (id, d) in &p.dimensions {
            if !DIMENSIONS.contains(&id.as_str()) {
                return Err(format!(
                    "unknown dimension `{id}`; the dimensions are {}",
                    DIMENSIONS.join(", ")
                ));
            }
            if d.weight.is_some_and(|w| w > 100) {
                return Err(format!("the weight of `{id}` is over 100"));
            }
            if d.anchors.as_ref().is_some_and(|a| a.len() != 4) {
                return Err(format!(
                    "`{id}` gives {} anchors; give four, for 0 to 3",
                    d.anchors.as_ref().map_or(0, Vec::len)
                ));
            }
        }
        let t = &p.dispositions;
        if t.agent_draft == 0 || t.agent_draft > t.human_led {
            return Err(format!(
                "the thresholds must be 0 < agent-draft <= human-led; they are {} and {}",
                t.agent_draft, t.human_led
            ));
        }
        for k in &p.exempt {
            if !EXEMPT_KINDS.contains(&k.as_str()) {
                return Err(format!(
                    "unknown change kind `{k}` in exempt; the kinds are {}",
                    EXEMPT_KINDS.join(", ")
                ));
            }
        }
        for (name, list) in [
            ("generated", &p.generated),
            ("hard-stops.paths", &p.hard_stops.paths),
            ("hard-stops.patterns", &p.hard_stops.patterns),
        ] {
            if list.len() > MAX_RULES {
                return Err(format!("{name} holds more than {MAX_RULES} entries"));
            }
        }
        for pat in &p.hard_stops.patterns {
            pattern(pat)?;
        }
        // One that is too long or does not compile makes the policy unreadable (a hard stop of the report) and never reaches a
        // constructor that panics.
        let total: usize = p
            .generated
            .iter()
            .chain(&p.hard_stops.paths)
            .map(|g| g.chars().count())
            .sum();
        if total > MAX_TOTAL_GLOB_CHARS {
            return Err(format!(
                "the globs of generated and hard-stops.paths are {total} characters together; the most is {MAX_TOTAL_GLOB_CHARS}"
            ));
        }
        for (name, list) in [
            ("generated", &p.generated),
            ("hard-stops.paths", &p.hard_stops.paths),
        ] {
            for g in list {
                let n = g.chars().count();
                if n > MAX_GLOB_CHARS {
                    return Err(format!(
                        "a glob of {name} is {n} characters long; the most is {MAX_GLOB_CHARS}"
                    ));
                }
                Glob::try_new(g).map_err(|e| {
                    format!(
                        "the glob `{}` of {name} does not compile: {}",
                        one_line(g),
                        one_line(&e)
                    )
                })?;
            }
        }
        Ok(p)
    }

    fn weight(&self, id: &str) -> u32 {
        self.dimensions.get(id).and_then(|d| d.weight).unwrap_or(1)
    }

    fn anchors(&self, id: &str) -> Vec<String> {
        match self.dimensions.get(id).and_then(|d| d.anchors.clone()) {
            Some(a) => a,
            None => default_anchors(id).iter().map(|s| s.to_string()).collect(),
        }
    }
}

/// A content pattern of a policy, compiled with a bound on its size.
fn pattern(p: &str) -> Result<Regex, String> {
    regex::RegexBuilder::new(p)
        .size_limit(1 << 20)
        .build()
        .map_err(|e| {
            format!(
                "the pattern `{p}` does not compile: {}",
                one_line(&e.to_string())
            )
        })
}

fn one_line(s: &str) -> String {
    let s: String = s.split_whitespace().collect::<Vec<_>>().join(" ");
    s.chars().take(300).collect()
}

/// Where the policy of a report came from.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PolicySource {
    /// A file of the base commit: its path and the SHA-256 of its bytes.
    BaseCommit { path: String, sha256: String },
    /// The built-in policy, and why it applies.
    BuiltIn { note: String },
}

/// The policy a report applies, as read from the base commit.
#[derive(Clone, Debug)]
pub struct PolicyRead {
    pub source: PolicySource,
    /// The rules that apply: the file's, or the built-in rules when the file could not be read.
    pub policy: Policy,
    /// Why the configured policy could not be applied; a hard stop.
    pub error: Option<String>,
    /// The paths whose change in `base..head` is a hard stop: the default policy path, the locator and the path the locator names.
    pub watched: Vec<String>,
}

fn built_in() -> Policy {
    Policy::parse(BUILT_IN_POLICY).unwrap_or_default()
}

/// The path a locator names: its first line that is not blank and not a `#` comment, a repository-relative path with no empty, `.` or
/// `..` part.
fn located(text: &[u8]) -> Result<String, String> {
    let text = String::from_utf8_lossy(text);
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty() && !l.starts_with('#'))
        .ok_or_else(|| format!("{LOCATOR_PATH} names no path"))?;
    let ok = line.len() <= 1024
        && !line.starts_with('/')
        && line
            .split('/')
            .all(|s| !s.is_empty() && s != "." && s != "..")
        && !line.contains('\\');
    if ok {
        Ok(line.to_string())
    } else {
        Err(format!(
            "{LOCATOR_PATH} names `{}`, which is not a repository-relative path",
            one_line(line)
        ))
    }
}

/// Reads the policy from the base commit `base` of `repo` (`None`: the run started from an empty tree, which holds no policy). It never
/// reads the head. A base that the repository does not hold, a locator that names no path, a named file the base does not hold and a file
/// that does not parse make an error (a hard stop of the report) and the built-in rules apply.
pub async fn read_policy(
    git: &Git,
    repo: &Path,
    base: Option<&str>,
) -> Result<PolicyRead, DeliveryError> {
    let mut watched = vec![POLICY_PATH.to_string(), LOCATOR_PATH.to_string()];
    let built = |note: String, error: Option<String>, watched: Vec<String>| PolicyRead {
        source: PolicySource::BuiltIn { note },
        policy: built_in(),
        error,
        watched,
    };
    let Some(base) = base.filter(|b| *b != EMPTY_TREE) else {
        return Ok(built(
            "the run started from an empty tree, so no base commit holds a policy; the built-in policy applies".into(),
            None,
            watched,
        ));
    };
    if git.rev_parse(repo, base).await?.is_none() {
        return Ok(built(
            "the base commit is not in the bundle, so its policy could not be read; the built-in rules apply".into(),
            Some(format!("the base commit {base} is not in the bundle")),
            watched,
        ));
    }
    let (path, named) = match git.blob_if_any(repo, base, LOCATOR_PATH).await? {
        None => (POLICY_PATH.to_string(), false),
        Some(bytes) => match located(&bytes) {
            Ok(p) => (p, true),
            Err(e) => {
                return Ok(built(
                    format!("{LOCATOR_PATH} could not be read; the built-in rules apply"),
                    Some(e),
                    watched,
                ));
            }
        },
    };
    if !watched.contains(&path) {
        watched.push(path.clone());
    }
    let Some(bytes) = git.blob_if_any(repo, base, &path).await? else {
        if named {
            return Ok(built(
                format!(
                    "{LOCATOR_PATH} names `{path}`, which the base commit does not hold; the built-in rules apply"
                ),
                Some(format!(
                    "the base commit holds no file `{path}`, which {LOCATOR_PATH} names"
                )),
                watched,
            ));
        }
        return Ok(built(
            format!("the base commit holds no {POLICY_PATH}; the built-in policy applies"),
            None,
            watched,
        ));
    };
    let sha256 = sha256_hex(&bytes);
    let parsed = match std::str::from_utf8(&bytes) {
        Ok(text) => Policy::parse(text),
        Err(_) => Err("the file is not UTF-8".to_string()),
    };
    let (policy, error) = match parsed {
        Ok(p) => (p, None),
        Err(e) => (
            built_in(),
            Some(format!("`{path}` at the base commit: {e}")),
        ),
    };
    Ok(PolicyRead {
        source: PolicySource::BaseCommit { path, sha256 },
        policy,
        error,
        watched,
    })
}

/// One added line of a changed file: its number in the head and its text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AddedLine {
    pub number: usize,
    pub text: String,
}

/// What the rules read from the repository for one change.
#[derive(Clone, Debug, Default)]
pub struct Facts {
    /// `base..head` with rename detection.
    pub deltas: Vec<Delta>,
    /// The added lines of each text file the head holds (a line of the head that the base file did not hold as often).
    pub added: BTreeMap<String, Vec<AddedLine>>,
    /// The first folders of the paths the base holds.
    pub base_folders: BTreeSet<String>,
    /// Files whose text was not read, with the reason.
    pub unread: Vec<String>,
}

/// The most bytes of all files the content rules read in one report.
const MAX_TOTAL_SCAN_BYTES: u64 = 64 * 1024 * 1024;

/// Reads [`Facts`] of `base..head` (`base` `None`: the empty tree).
pub async fn read_facts(
    git: &Git,
    repo: &Path,
    base: Option<&str>,
    head: &str,
) -> Result<Facts, DeliveryError> {
    let base_rev = base.unwrap_or(EMPTY_TREE);
    let deltas = git.deltas(repo, base_rev, head).await?;
    let head_tree: BTreeMap<String, crate::git::TreeEntry> = git
        .ls_tree(repo, head)
        .await?
        .into_iter()
        .map(|e| (e.path.clone(), e))
        .collect();
    let base_tree: BTreeMap<String, crate::git::TreeEntry> = match base {
        Some(b) if b != EMPTY_TREE => git
            .ls_tree(repo, b)
            .await?
            .into_iter()
            .map(|e| (e.path.clone(), e))
            .collect(),
        _ => BTreeMap::new(),
    };
    let base_folders = base_tree
        .keys()
        .filter_map(|p| p.split_once('/').map(|(f, _)| f.to_string()))
        .collect();
    let mut unread = Vec::new();
    let mut budget = MAX_TOTAL_SCAN_BYTES;
    // (path, head blob, base blob) of each text file to compare.
    let mut pairs: Vec<(String, String, Option<String>)> = Vec::new();
    for d in &deltas {
        if d.status == 'D' {
            continue;
        }
        let Some(h) = head_tree.get(&d.path).filter(|e| e.kind == "blob") else {
            continue;
        };
        let size = h.size.unwrap_or(0);
        if size > MAX_SCAN_BYTES as u64 || size > budget {
            unread.push(format!(
                "{}: {size} bytes, over what the content rules read",
                d.path
            ));
            continue;
        }
        let from = d.from.as_deref().unwrap_or(&d.path);
        let base_entry = base_tree
            .get(from)
            .filter(|e| e.kind == "blob" && e.size.unwrap_or(0) <= MAX_SCAN_BYTES as u64);
        let base_size = base_entry.map_or(0, |e| e.size.unwrap_or(0));
        let both = size.saturating_add(base_size);
        if both > budget {
            unread.push(format!(
                "{}: {both} bytes with its base file, over what the content rules read",
                d.path
            ));
            continue;
        }
        budget -= both;
        let b = base_entry.map(|e| e.sha.clone());
        pairs.push((d.path.clone(), h.sha.clone(), b));
    }
    let mut shas: Vec<&str> = Vec::new();
    for (_, h, b) in &pairs {
        shas.push(h);
        if let Some(b) = b {
            shas.push(b);
        }
    }
    let bodies = git.blobs(repo, &shas).await?;
    let mut bodies = bodies.into_iter();
    let mut added = BTreeMap::new();
    for (path, _, b) in &pairs {
        let head_body = bodies.next().unwrap_or_default();
        let base_body = if b.is_some() {
            bodies.next().unwrap_or_default()
        } else {
            Vec::new()
        };
        if is_binary(&head_body) {
            continue;
        }
        added.insert(path.clone(), added_lines(&base_body, &head_body));
    }
    Ok(Facts {
        deltas,
        added,
        base_folders,
        unread,
    })
}

fn is_binary(body: &[u8]) -> bool {
    body[..body.len().min(8000)].contains(&0)
}

/// The lines of `head` that `base` does not hold as often, with their numbers in `head`.
fn added_lines(base: &[u8], head: &[u8]) -> Vec<AddedLine> {
    let base = String::from_utf8_lossy(base);
    let mut left: BTreeMap<&str, usize> = BTreeMap::new();
    for l in base.lines() {
        *left.entry(l).or_default() += 1;
    }
    let head = String::from_utf8_lossy(head);
    let mut out = Vec::new();
    for (i, l) in head.lines().enumerate() {
        match left.get_mut(l) {
            Some(n) if *n > 0 => *n -= 1,
            _ => out.push(AddedLine {
                number: i + 1,
                text: l.to_string(),
            }),
        }
    }
    out
}

// ---- the classes of a path ----------------------------------------------------------------------------------------------------------

fn name_of(path: &str) -> &str {
    path.rsplit('/').next().unwrap_or(path)
}

fn segments(path: &str) -> impl Iterator<Item = &str> {
    path.split('/')
}

/// The lowercase words of a path: its parts split at `/`, `.`, `_` and `-`.
fn words(path: &str) -> Vec<String> {
    path.split(['/', '.', '_', '-'])
        .filter(|w| !w.is_empty())
        .map(str::to_ascii_lowercase)
        .collect()
}

fn ext(path: &str) -> String {
    let n = name_of(path);
    n.rsplit_once('.')
        .map(|(_, e)| e.to_ascii_lowercase())
        .unwrap_or_default()
}

/// A test file: under a test folder, or named as test runners find tests.
pub fn is_test(path: &str) -> bool {
    let n = name_of(path);
    let lower = n.to_ascii_lowercase();
    segments(path).any(|s| {
        matches!(
            s,
            "test" | "tests" | "__tests__" | "spec" | "specs" | "testing" | "e2e"
        )
    }) || (lower.starts_with("test_") && lower.ends_with(".py"))
        || lower.ends_with("_test.py")
        || lower.ends_with("_test.go")
        || lower.ends_with("_spec.rb")
        || [".test.", ".spec."].iter().any(|m| lower.contains(m))
        || n.ends_with("Test.java")
        || n.ends_with("Tests.java")
        || n.ends_with("Test.kt")
}

/// A document: Markdown, reStructuredText or text outside the dependency lists, or anything under `docs/`.
pub fn is_doc(path: &str) -> bool {
    let first = segments(path).next().unwrap_or_default();
    matches!(first, "docs" | "doc")
        || matches!(ext(path).as_str(), "md" | "rst" | "adoc")
        || (ext(path) == "txt" && !name_of(path).starts_with("requirements"))
}

const SOURCE_EXTENSIONS: [&str; 26] = [
    "py", "rs", "go", "js", "mjs", "cjs", "ts", "jsx", "tsx", "java", "kt", "kts", "scala", "rb",
    "php", "cs", "c", "cc", "cpp", "h", "hpp", "swift", "m", "sh", "ex", "clj",
];

/// A source file: a file of a programming language that is no test.
pub fn is_source(path: &str) -> bool {
    SOURCE_EXTENSIONS.contains(&ext(path).as_str()) && !is_test(path)
}

const MANIFESTS: [&str; 15] = [
    "package.json",
    "pyproject.toml",
    "setup.py",
    "setup.cfg",
    "Pipfile",
    "Cargo.toml",
    "go.mod",
    "pom.xml",
    "build.gradle",
    "build.gradle.kts",
    "Gemfile",
    "composer.json",
    "mix.exs",
    "deno.json",
    "packages.config",
];

/// A dependency manifest of a build tool (a module's own build file).
pub fn is_manifest(path: &str) -> bool {
    let n = name_of(path);
    MANIFESTS.contains(&n)
        || n.ends_with(".csproj")
        || (n.starts_with("requirements") && n.ends_with(".txt"))
}

/// Lockfiles, by name. A Bundler lockfile is the `Gemfile` manifest name with the extension `.lock`, matched as such (`is_lockfile`).
const LOCKFILES: [&str; 11] = [
    "package-lock.json",
    "npm-shrinkwrap.json",
    "yarn.lock",
    "pnpm-lock.yaml",
    "Cargo.lock",
    "go.sum",
    "poetry.lock",
    "uv.lock",
    "Pipfile.lock",
    "composer.lock",
    "gradle.lockfile",
];

pub fn is_lockfile(path: &str) -> bool {
    let n = name_of(path);
    LOCKFILES.contains(&n) || n.strip_suffix(".lock") == Some("Gemfile")
}

/// A CI or workflow file.
pub fn is_ci(path: &str) -> bool {
    let n = name_of(path);
    let first = segments(path).next().unwrap_or_default();
    path.starts_with(".github/workflows/")
        || matches!(first, ".gitlab" | ".circleci" | ".buildkite")
        || matches!(
            n,
            ".gitlab-ci.yml"
                | "Jenkinsfile"
                | "azure-pipelines.yml"
                | ".travis.yml"
                | "bitbucket-pipelines.yml"
                | "appveyor.yml"
        )
        || (n.starts_with("buildspec") && matches!(ext(path).as_str(), "yml" | "yaml"))
}

/// An infrastructure-as-code or deployment file.
pub fn is_infra(path: &str) -> bool {
    let n = name_of(path);
    let e = ext(path);
    segments(path).any(|s| {
        matches!(
            s,
            "infra"
                | "infrastructure"
                | "terraform"
                | "cloudformation"
                | "cdk"
                | "helm"
                | "k8s"
                | "kubernetes"
        )
    }) || matches!(e.as_str(), "tf" | "tfvars" | "bicep")
        || n == "Dockerfile"
        || n.starts_with("Dockerfile.")
        || n.starts_with("docker-compose")
        || matches!(
            n,
            "compose.yaml"
                | "compose.yml"
                | "cdk.json"
                | "serverless.yml"
                | "Chart.yaml"
                | "kustomization.yaml"
                | "template.yaml"
                | "template.yml"
        )
}

/// A database migration.
pub fn is_migration(path: &str) -> bool {
    let n = name_of(path);
    segments(path).any(|s| {
        matches!(
            s,
            "migrations" | "migration" | "migrate" | "alembic" | "flyway" | "liquibase"
        )
    }) || (n.starts_with('V') && n.contains("__") && ext(path) == "sql")
}

const SENSITIVE_WORDS: [&str; 22] = [
    "auth",
    "authn",
    "authz",
    "login",
    "oauth",
    "oidc",
    "saml",
    "sso",
    "iam",
    "identity",
    "permission",
    "permissions",
    "rbac",
    "acl",
    "payment",
    "payments",
    "billing",
    "checkout",
    "pii",
    "gdpr",
    "crypto",
    "session",
];

const KEY_EXTENSIONS: [&str; 8] = ["pem", "key", "p12", "pfx", "jks", "keystore", "crt", "der"];

/// 2 for a path of identity, access, payment, personal data or cryptography; 3 for a key or environment file or a folder named for
/// secrets; 1 for a configuration file; 0 otherwise.
pub fn sensitivity(path: &str) -> u8 {
    let n = name_of(path);
    let w = words(path);
    if n == ".env"
        || n.starts_with(".env.")
        || KEY_EXTENSIONS.contains(&ext(path).as_str())
        || w.iter()
            .any(|x| matches!(x.as_str(), "secret" | "secrets" | "vault" | "keystore"))
    {
        return 3;
    }
    if w.iter().any(|x| SENSITIVE_WORDS.contains(&x.as_str())) {
        return 2;
    }
    let e = ext(path);
    if matches!(
        e.as_str(),
        "yaml" | "yml" | "toml" | "ini" | "cfg" | "conf" | "properties"
    ) || segments(path).any(|s| matches!(s, "config" | "conf" | "settings"))
    {
        return 1;
    }
    0
}

// ---- the scoring --------------------------------------------------------------------------------------------------------------------

/// A command the harness ran in the clean checkout of the head, with the exit code it saw (`None`: stopped or not started), and what the
/// run's own lifecycle log said about the same command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ObservedCommand {
    pub command: String,
    pub exit_code: Option<i32>,
    pub timed_out: bool,
    /// The exit code the run's own log gave for the command (agent-reported).
    pub logged_exit_code: Option<i32>,
}

/// What the harness observed about verification: `None` when no report of the clean checkout was read (the validator's copy).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Verification {
    pub read: bool,
    /// The report's status (`ran`, `no_command`, `not_run`, `timed_out`, `off`).
    pub status: Option<String>,
    pub commands: Vec<ObservedCommand>,
}

impl Verification {
    /// Reads `evidence/test-report.json` (harness-protocol's `TestReport`). A file that does not parse is no report.
    /// One that was not there yet says nothing about the tests (issue 1527), so it is no report the harness read either.
    pub fn from_test_report(bytes: &[u8]) -> Verification {
        let Some(r) = serde_json::from_slice::<harness_protocol::direct::TestReport>(bytes)
            .ok()
            .filter(|r| !r.summary().not_ready())
        else {
            return Verification::default();
        };
        Verification {
            read: true,
            status: serde_json::to_value(r.status)
                .ok()
                .and_then(|v| v.as_str().map(str::to_string)),
            commands: r
                .steps
                .iter()
                .map(|s| ObservedCommand {
                    command: s.command.clone(),
                    exit_code: s.exit_code,
                    timed_out: s.timed_out,
                    logged_exit_code: s.logged.and_then(|l| l.exit_code),
                })
                .collect(),
        }
    }
}

/// One dimension of a report.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DimensionScore {
    pub id: &'static str,
    pub floor: u8,
    /// Issue 762: the score the total counts, `max(floor, modelScore, uncertaintyFloor)`; the floor alone without a model part.
    pub score: u8,
    pub weight: u32,
    /// `score` times `weight`.
    pub weighted: u32,
    pub anchors: Vec<String>,
    /// The facts the floor rests on.
    pub signals: Value,
    /// Issue 762: the utility model's bounded score (0 to 3) of a judged dimension, when it gave one that held; the model's, not a fact.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_score: Option<u8>,
    /// Issue 762: the model's evidence for its score, in its own words.
    #[serde(skip_serializing_if = "Vec::is_empty")]
    pub model_evidence: Vec<String>,
    /// Issue 762: the model's answer for this judged dimension was missing, malformed, out of range or unsupported.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub uncertain: bool,
    /// Issue 762: the least score of an uncertain dimension ([`UNCERTAINTY_FLOOR`]), present only when the dimension is uncertain.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uncertainty_floor: Option<u8>,
    /// Issue 762: why the dimension is uncertain.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub uncertain_why: Option<String>,
}

/// A condition that needs a person's review whatever the total.
#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct HardStop {
    /// `policy-changed`, `policy-unreadable`, `path` or `content`.
    pub rule: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub path: Option<String>,
    /// The base path of a renamed file.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub from: Option<String>,
    pub evidence: String,
}

/// The three dispositions.
pub fn disposition(total: u32, hard_stop: bool, t: &Thresholds) -> &'static str {
    if hard_stop || total >= t.human_led {
        "human-led"
    } else if total >= t.agent_draft {
        "agent-draft"
    } else {
        "agent-ready"
    }
}

fn band(n: u64, edges: [u64; 3]) -> u8 {
    edges.iter().filter(|e| n >= **e).count() as u8
}

/// The change kinds of a path that `exempt` can name.
fn kinds(path: &str, generated: &[Glob]) -> Vec<&'static str> {
    let mut k = Vec::new();
    if is_doc(path) {
        k.push("docs");
    }
    if is_test(path) {
        k.push("tests");
    }
    if generated.iter().any(|g| g.matches(path)) {
        k.push("generated");
    }
    k
}

/// The open-question markers the spec-ambiguity rule counts in added lines (public so that a reduced copy of the facts can keep their lines).
pub const MARKER: &str = r"\b(TODO|FIXME|XXX|TBD)\b";
/// The destructive statements the reversibility rule finds in the added lines of a migration or `.sql` file (public for the same reason).
pub const DESTRUCTIVE: &str = r"(?i)\b(drop\s+(table|column|schema|database)|truncate\s+table|delete\s+from|alter\s+table\s+\S+\s+drop)\b";

/// The report of one change.
#[derive(Clone, Debug, PartialEq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Report {
    pub schema_version: u32,
    pub run_id: String,
    /// `{kind: "commit", sha}` or `{kind: "empty-tree"}`.
    pub base: Value,
    pub head_sha: String,
    pub policy: Value,
    pub evaluator: &'static str,
    pub advisory: bool,
    pub dimensions: Vec<DimensionScore>,
    pub hard_stops: Vec<HardStop>,
    /// Hard stops past [`MAX_HARD_STOPS`], counted and not listed.
    pub hard_stops_omitted: usize,
    pub total: u32,
    pub thresholds: Value,
    pub disposition: &'static str,
    pub verification: Value,
    /// Files whose text the content rules did not read.
    pub unread: Vec<String>,
    /// Issue 762: the base commit's policy switch of the model part (`on` or `off`; `off` also when the policy could not be read).
    pub model_scoring: ReportMode,
    /// Issue 762: the bounded, redacted excerpt of the added lines that `run-session`'s op `score-risk` sends to the utility model. Only the
    /// validator's record carries it, and only while the switch is on ([`Report::with_model_input`]).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model_input: Option<Value>,
    /// Issue 762: the model part of the zip's report ([`Report::merge_model`]): whether a record was used, what bound it and the
    /// model's configuration. `None` in the validator's record.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub model: Option<Value>,
}

/// Scores one change: the pure rules of this module over what [`read_policy`] and [`read_facts`] read. `secret_findings` is the count
/// of the secret scan over the change when the caller ran it (`None`: not known to the caller).
#[allow(clippy::too_many_arguments)] // each input is one fact the caller read; a struct would only rename them
pub fn assess(
    run_id: &str,
    base: Option<&str>,
    head: &str,
    read: &PolicyRead,
    facts: &Facts,
    verification: &Verification,
    secret_findings: Option<usize>,
) -> Report {
    let p = &read.policy;
    let generated: Vec<Glob> = p
        .generated
        .iter()
        .filter_map(|g| Glob::try_new(g).ok())
        .collect();
    let is_generated = |path: &str| generated.iter().any(|g| g.matches(path));
    let live: Vec<&Delta> = facts.deltas.iter().collect();
    let present: Vec<&Delta> = live.iter().copied().filter(|d| d.status != 'D').collect();

    // diff-size
    let sized: Vec<&Delta> = live
        .iter()
        .copied()
        .filter(|d| !is_generated(&d.path))
        .collect();
    let changed_lines: u64 = sized
        .iter()
        .map(|d| d.added.unwrap_or(0) + d.deleted.unwrap_or(0))
        .sum();
    let binary = sized.iter().filter(|d| d.added.is_none()).count();
    let generated_files = live.len() - sized.len();
    let size_floor =
        band(changed_lines, [50, 200, 800]).max(band(sized.len() as u64, [10, 30, 100]));

    // blast-radius
    let areas: BTreeSet<String> = live
        .iter()
        .filter(|d| !is_test(&d.path) && !is_doc(&d.path) && !is_generated(&d.path))
        .map(|d| match d.path.split_once('/') {
            Some((first, _)) => format!("{first}/"),
            None => "(root)".to_string(),
        })
        .collect();
    let blast_floor = band(areas.len() as u64, [2, 4, 7]);

    // reversibility
    let destructive = Regex::new(DESTRUCTIVE).ok();
    let migrations: Vec<&str> = live
        .iter()
        .filter(|d| is_migration(&d.path))
        .map(|d| d.path.as_str())
        .collect();
    let mut drops: Vec<String> = Vec::new();
    for (path, lines) in &facts.added {
        if !(is_migration(path) || ext(path) == "sql") {
            continue;
        }
        if let Some(l) = lines
            .iter()
            .find(|l| destructive.as_ref().is_some_and(|re| re.is_match(&l.text)))
        {
            drops.push(format!("{path} line {}", l.number));
        }
    }
    let removed_sources: Vec<&str> = live
        .iter()
        .filter(|d| d.status == 'D' && is_source(&d.path))
        .map(|d| d.path.as_str())
        .collect();
    let rev_floor = if !drops.is_empty() {
        3
    } else if !migrations.is_empty() {
        2
    } else if !removed_sources.is_empty() {
        1
    } else {
        0
    };

    // spec-ambiguity
    let marker = Regex::new(MARKER).ok();
    let mut markers = 0u64;
    let mut marker_files = Vec::new();
    for (path, lines) in &facts.added {
        if is_generated(path) {
            continue;
        }
        let n = lines
            .iter()
            .filter(|l| marker.as_ref().is_some_and(|re| re.is_match(&l.text)))
            .count() as u64;
        if n > 0 {
            markers += n;
            marker_files.push(path.clone());
        }
    }
    let spec_floor = band(markers, [1, 3, 10]);

    // verification-gaps
    let sources: Vec<&str> = present
        .iter()
        .filter(|d| is_source(&d.path) && !is_generated(&d.path))
        .map(|d| d.path.as_str())
        .collect();
    let tests: Vec<&str> = present
        .iter()
        .filter(|d| is_test(&d.path))
        .map(|d| d.path.as_str())
        .collect();
    let failing: Vec<&ObservedCommand> = verification
        .commands
        .iter()
        .filter(|c| c.timed_out || c.exit_code != Some(0))
        .collect();
    let ran_any = verification.commands.iter().any(|c| c.exit_code.is_some());
    let ver_floor = if !failing.is_empty() {
        3
    } else if !sources.is_empty() && tests.is_empty() {
        2
    } else if !sources.is_empty() && verification.read && !ran_any {
        1
    } else {
        0
    };

    // data-sensitivity
    let mut sensitive: Vec<(String, u8)> = live
        .iter()
        .map(|d| (d.path.clone(), sensitivity(&d.path)))
        .filter(|(_, s)| *s > 0)
        .collect();
    sensitive.sort_by(|a, b| b.1.cmp(&a.1).then(a.0.cmp(&b.0)));
    let secrets = secret_findings.unwrap_or(0);
    let data_floor = sensitive
        .first()
        .map_or(0, |(_, s)| *s)
        .max(if secrets > 0 { 3 } else { 0 });

    // architectural-novelty
    let new_folders: BTreeSet<String> = present
        .iter()
        .filter(|d| d.status == 'A')
        .filter(|d| !is_test(&d.path) && !is_doc(&d.path) && !is_generated(&d.path))
        .filter_map(|d| d.path.split_once('/').map(|(f, _)| f.to_string()))
        .filter(|f| !facts.base_folders.contains(f))
        .filter(|f| !f.starts_with('.'))
        .collect();
    let new_manifests: Vec<&str> = present
        .iter()
        .filter(|d| d.status == 'A' && is_manifest(&d.path))
        .map(|d| d.path.as_str())
        .collect();
    let novelty_floor = if new_manifests.len() >= 3 {
        3
    } else if !new_manifests.is_empty() {
        2
    } else if !new_folders.is_empty() {
        1
    } else {
        0
    };

    // dependency-ci-infra
    let deps: Vec<&str> = live
        .iter()
        .filter(|d| is_manifest(&d.path) || is_lockfile(&d.path))
        .map(|d| d.path.as_str())
        .collect();
    let ci: Vec<&str> = live
        .iter()
        .filter(|d| is_ci(&d.path))
        .map(|d| d.path.as_str())
        .collect();
    let infra: Vec<&str> = live
        .iter()
        .filter(|d| is_infra(&d.path))
        .map(|d| d.path.as_str())
        .collect();
    let platform = !ci.is_empty() as u8 + !infra.is_empty() as u8;
    let dep_floor = if platform == 2 || (platform == 1 && !deps.is_empty()) {
        3
    } else if platform == 1 {
        2
    } else if !deps.is_empty() {
        1
    } else {
        0
    };

    let list = |v: &[&str]| -> Value { json!(v.iter().take(50).collect::<Vec<_>>()) };
    let floors: [(u8, Value); 8] = [
        (
            size_floor,
            json!({"changedLines": changed_lines, "files": sized.len(), "generatedFilesLeftOut": generated_files, "binaryFiles": binary}),
        ),
        (blast_floor, json!({"areas": areas})),
        (
            rev_floor,
            json!({"migrations": list(&migrations), "destructiveStatements": drops, "removedSourceFiles": list(&removed_sources)}),
        ),
        (
            spec_floor,
            json!({"markersAdded": markers, "files": marker_files}),
        ),
        (
            ver_floor,
            json!({"sourceFilesChanged": sources.len(), "testFilesChanged": list(&tests),
                   "observedCommands": verification.commands.len(), "observedFailing": failing.iter().map(|c| c.command.as_str()).collect::<Vec<_>>(),
                   "testReportRead": verification.read}),
        ),
        (
            data_floor,
            json!({"sensitivePaths": sensitive.iter().take(50).map(|(p, s)| json!({"path": p, "level": s})).collect::<Vec<_>>(),
                   "secretFindings": secret_findings}),
        ),
        (
            novelty_floor,
            json!({"newTopLevelFolders": new_folders, "newManifests": list(&new_manifests)}),
        ),
        (
            dep_floor,
            json!({"dependencyFiles": list(&deps), "ciFiles": list(&ci), "infrastructureFiles": list(&infra)}),
        ),
    ];
    let dimensions: Vec<DimensionScore> = DIMENSIONS
        .iter()
        .zip(floors)
        .map(|(id, (floor, signals))| {
            let weight = p.weight(id);
            DimensionScore {
                id,
                floor,
                score: floor,
                weight,
                weighted: u32::from(floor) * weight,
                anchors: p.anchors(id),
                signals,
                model_score: None,
                model_evidence: Vec::new(),
                uncertain: false,
                uncertainty_floor: None,
                uncertain_why: None,
            }
        })
        .collect();
    let total: u32 = dimensions.iter().map(|d| d.weighted).sum();

    let mut stops = hard_stops(read, facts, &generated);
    let omitted = stops.len().saturating_sub(MAX_HARD_STOPS);
    stops.truncate(MAX_HARD_STOPS);
    let disp = disposition(total, !stops.is_empty() || omitted > 0, &p.dispositions);
    let policy = match &read.source {
        PolicySource::BaseCommit { path, sha256 } => {
            let mut v = json!({"source": "base-commit", "path": path, "sha256": sha256});
            if let Some(e) = &read.error {
                v["note"] = json!(format!("{e}; the built-in rules apply"));
            }
            v
        }
        PolicySource::BuiltIn { note } => {
            json!({"source": "built-in", "sha256": sha256_hex(BUILT_IN_POLICY.as_bytes()), "note": note})
        }
    };
    let observed: Vec<Value> = verification
        .commands
        .iter()
        .map(|c| json!({"command": c.command, "exitCode": c.exit_code}))
        .collect();
    let reported: Vec<Value> = verification
        .commands
        .iter()
        .filter(|c| c.logged_exit_code.is_some())
        .map(|c| json!({"command": c.command, "exitCode": c.logged_exit_code}))
        .collect();
    Report {
        schema_version: SCHEMA_VERSION,
        run_id: run_id.to_string(),
        base: match base.filter(|b| *b != EMPTY_TREE) {
            Some(sha) => json!({"kind": "commit", "sha": sha}),
            None => json!({"kind": "empty-tree"}),
        },
        head_sha: head.to_string(),
        policy,
        evaluator: EVALUATOR,
        advisory: true,
        dimensions,
        hard_stops: stops,
        hard_stops_omitted: omitted,
        total,
        thresholds: json!({"agentDraft": p.dispositions.agent_draft, "humanLed": p.dispositions.human_led}),
        disposition: disp,
        verification: json!({
            "testReportRead": verification.read,
            "status": verification.status,
            "observed": observed,
            "agentReported": reported,
        }),
        unread: facts.unread.clone(),
        model_scoring: if read.error.is_none() {
            p.model
        } else {
            ReportMode::Off
        },
        model_input: None,
        model: None,
    }
}

/// The hard stops of a change: a change of the policy file or the locator (never exempt), a policy that could not be applied, a changed
/// path that matches a hard-stop glob (a rename counts for the path it came from and the one it went to), and an added line that matches a
/// hard-stop pattern. A change kind the policy lists in `exempt` raises no hard stop of the two lists.
fn hard_stops(read: &PolicyRead, facts: &Facts, generated: &[Glob]) -> Vec<HardStop> {
    let p = &read.policy;
    let mut out = Vec::new();
    for d in &facts.deltas {
        for (path, is_from) in [(Some(&d.path), false), (d.from.as_ref(), true)] {
            let Some(path) = path else { continue };
            if read.watched.contains(path) {
                out.push(HardStop {
                    rule: "policy-changed",
                    path: Some(path.clone()),
                    from: None,
                    evidence: format!(
                        "the change {} the risk policy file `{path}`; the report applies the base commit's policy",
                        match (d.status, is_from) {
                            (_, true) => "moves",
                            ('A', _) => "adds",
                            ('D', _) => "removes",
                            _ => "changes",
                        }
                    ),
                });
            }
        }
    }
    if let Some(e) = &read.error {
        out.push(HardStop {
            rule: "policy-unreadable",
            path: match &read.source {
                PolicySource::BaseCommit { path, .. } => Some(path.clone()),
                PolicySource::BuiltIn { .. } => None,
            },
            from: None,
            evidence: e.clone(),
        });
    }
    let exempt = |path: &str| {
        kinds(path, generated)
            .iter()
            .any(|k| p.exempt.iter().any(|e| e == k))
    };
    // `Policy::parse` refused a glob that does not compile; a policy built in code skips one rather than panic.
    let globs: Vec<Glob> = p
        .hard_stops
        .paths
        .iter()
        .filter_map(|g| Glob::try_new(g).ok())
        .collect();
    for d in &facts.deltas {
        if exempt(&d.path) {
            continue;
        }
        let hit = globs.iter().find_map(|g| {
            if g.matches(&d.path) {
                Some((g, d.path.as_str()))
            } else {
                d.from.as_deref().filter(|f| g.matches(f)).map(|f| (g, f))
            }
        });
        if let Some((g, matched)) = hit {
            out.push(HardStop {
                rule: "path",
                path: Some(d.path.clone()),
                from: d.from.clone(),
                evidence: match &d.from {
                    Some(from) => format!(
                        "renamed from `{from}`; `{matched}` matches the hard-stop glob `{}`",
                        g.as_str()
                    ),
                    None => format!("`{matched}` matches the hard-stop glob `{}`", g.as_str()),
                },
            });
        }
    }
    let patterns: Vec<(String, Regex)> = p
        .hard_stops
        .patterns
        .iter()
        .filter_map(|s| pattern(s).ok().map(|re| (s.clone(), re)))
        .collect();
    if !patterns.is_empty() {
        for (path, lines) in &facts.added {
            if exempt(path) {
                continue;
            }
            if let Some((s, l)) = patterns
                .iter()
                .find_map(|(s, re)| lines.iter().find(|l| re.is_match(&l.text)).map(|l| (s, l)))
            {
                out.push(HardStop {
                    rule: "content",
                    path: Some(path.clone()),
                    from: None,
                    evidence: format!(
                        "an added line matches the hard-stop pattern `{s}` at line {}",
                        l.number
                    ),
                });
            }
        }
    }
    out
}

/// The heading words of each dimension in `RISK.md`.
fn title(id: &str) -> &'static str {
    match id {
        "diff-size" => "Diff size",
        "blast-radius" => "Production blast radius",
        "reversibility" => "Reversibility",
        "spec-ambiguity" => "Specification ambiguity",
        "verification-gaps" => "Verification gaps",
        "data-sensitivity" => "Credentials and data sensitivity",
        "architectural-novelty" => "Architectural novelty",
        _ => "Dependency, CI and infrastructure impact",
    }
}

fn md_cell(s: &str) -> String {
    s.replace('|', "\\|").replace(['\n', '\r'], " ")
}

impl Report {
    /// `risk.json`.
    pub fn to_json(&self) -> Vec<u8> {
        let mut v = serde_json::to_vec_pretty(self).unwrap_or_default();
        v.push(b'\n');
        v
    }

    /// The one line of the pull request description.
    pub fn line(&self) -> String {
        format!(
            "Risk report (advisory): {}, total {}. `{RISK_MD}` in the zip holds the rest.",
            self.disposition, self.total
        )
    }

    /// `RISK.md`: a table of the eight dimensions, the hard stops and the commits and policy the report is bound to.
    pub fn to_markdown(&self) -> String {
        let mut md = String::from("# Risk report\n\n");
        md.push_str(if self.model_used() {
            "This report is advisory. Fixed rules computed it from the change outside the session, with the policy of the base commit, and a utility model's bounded scores raised some of its scores. It changes no check, no outcome and no delivery.\n\n"
        } else {
            "This report is advisory. Fixed rules computed it from the change outside the session, with the policy of the base commit. It changes no check, no outcome and no delivery.\n\n"
        });
        let base = self.base["sha"].as_str().unwrap_or("the empty tree");
        md.push_str(&format!("| | |\n| --- | --- |\n| Disposition | {} |\n| Total | {} (agent-draft from {}, human-led from {}) |\n",
            self.disposition, self.total, self.thresholds["agentDraft"], self.thresholds["humanLed"]));
        md.push_str(&format!(
            "| Base | `{base}` |\n| Head | `{}` |\n",
            self.head_sha
        ));
        let source = match self.policy["source"].as_str() {
            Some("base-commit") => format!(
                "`{}` at the base commit",
                self.policy["path"].as_str().unwrap_or_default()
            ),
            _ => "the built-in policy".to_string(),
        };
        md.push_str(&format!(
            "| Policy | {} |\n| Policy SHA-256 | `{}` |\n| Rules | `{}` |\n\n",
            md_cell(&source),
            self.policy["sha256"].as_str().unwrap_or_default(),
            self.evaluator
        ));
        if let Some(note) = self.policy["note"].as_str() {
            md.push_str(&format!("{}\n\n", md_cell(note)));
        }
        if self.model_used() {
            self.model_markdown(&mut md);
            return self.rest_markdown(md);
        }
        if let Some(note) = self.model.as_ref().and_then(|m| m["note"].as_str()) {
            md.push_str(&format!("Model part: not used; {}.\n\n", md_cell(note)));
        }
        md.push_str("## Dimensions\n\n| Dimension | Floor | Weight | Score | What the floor means |\n| --- | --- | --- | --- | --- |\n");
        for d in &self.dimensions {
            let anchor = d
                .anchors
                .get(usize::from(d.floor))
                .map(String::as_str)
                .unwrap_or_default();
            md.push_str(&format!(
                "| {} | {} | {} | {} | {} |\n",
                title(d.id),
                d.floor,
                d.weight,
                d.weighted,
                md_cell(anchor)
            ));
        }
        self.rest_markdown(md)
    }

    /// The model part of the report was used ([`Report::merge_model`]).
    pub fn model_used(&self) -> bool {
        self.model.as_ref().is_some_and(|m| m["used"] == true)
    }

    /// Issue 762: the table of a report with the model part, the model's configuration and the model's evidence in its own words.
    fn model_markdown(&self, md: &mut String) {
        let m = self.model.as_ref().cloned().unwrap_or_default();
        let t = |k: &str| md_cell(m[k].as_str().unwrap_or("unknown"));
        md.push_str(&format!(
            "| | |\n| --- | --- |\n| Model | `{}` in `{}` |\n| Model rules | `{}` |\n| Prompt SHA-256 | `{}` |\n| Answer schema SHA-256 | `{}` |\n| Model answer | {} |\n\n",
            t("id"), t("region"), t("evaluator"), t("promptSha256"), t("answerSchemaSha256"), t("state")
        ));
        md.push_str(&format!("A utility model judged the dimensions it is asked about ({}). Each of their scores is the highest of the fixed floor, the model's score of 0 to 3 and, where the model's answer was missing, malformed, out of range or unsupported, an uncertainty floor of {}. The model can raise a score and never lower a fixed floor; the total, the disposition and the hard stops come from the fixed rules and code alone.\n\n",
            crate::risk_model::JUDGED.join(", "), crate::risk_model::UNCERTAINTY_FLOOR));
        md.push_str("## Dimensions\n\n| Dimension | Floor | Model score | Uncertain | Score | Weight | Weighted | What the floor means |\n| --- | --- | --- | --- | --- | --- | --- | --- |\n");
        for d in &self.dimensions {
            let anchor = d
                .anchors
                .get(usize::from(d.floor))
                .map(String::as_str)
                .unwrap_or_default();
            let judged = crate::risk_model::JUDGED.contains(&d.id);
            md.push_str(&format!(
                "| {} | {} | {} | {} | {} | {} | {} | {} |\n",
                title(d.id),
                d.floor,
                match (judged, d.model_score) {
                    (false, _) => "not asked".to_string(),
                    (true, Some(s)) if d.uncertain => format!("{s} (unsupported)"),
                    (true, Some(s)) => s.to_string(),
                    (true, None) => "none".to_string(),
                },
                if d.uncertain { "yes" } else { "no" },
                d.score,
                d.weight,
                d.weighted,
                md_cell(anchor)
            ));
        }
        md.push_str("\n## The model's evidence\n\nThese are the model's own words about the change, not facts the rules found.\n\n");
        for d in self
            .dimensions
            .iter()
            .filter(|d| crate::risk_model::JUDGED.contains(&d.id))
        {
            md.push_str(&format!("- {}:", title(d.id)));
            if d.model_evidence.is_empty() {
                md.push_str(" no evidence given.");
            }
            for e in &d.model_evidence {
                md.push_str(&format!(" \"{}\"", md_cell(e)));
            }
            if let Some(why) = &d.uncertain_why {
                md.push_str(&format!(" Uncertain: {}.", md_cell(why)));
            }
            md.push('\n');
        }
    }

    fn rest_markdown(&self, mut md: String) -> String {
        md.push_str("\n## Hard stops\n\n");
        if self.hard_stops.is_empty() {
            md.push_str("None.\n");
        }
        for s in &self.hard_stops {
            md.push_str(&format!(
                "- `{}`{}: {}\n",
                s.rule,
                s.path
                    .as_ref()
                    .map(|p| format!(" `{p}`"))
                    .unwrap_or_default(),
                md_cell(&s.evidence)
            ));
        }
        if self.hard_stops_omitted > 0 {
            md.push_str(&format!(
                "- and {} more, not listed\n",
                self.hard_stops_omitted
            ));
        }
        md.push_str("\n## Commands the harness ran in the clean checkout\n\n");
        let observed = self.verification["observed"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if observed.is_empty() {
            md.push_str("None were read.\n");
        }
        for c in &observed {
            md.push_str(&format!(
                "- `{}`: exit {}\n",
                md_cell(c["command"].as_str().unwrap_or_default()),
                c["exitCode"]
            ));
        }
        let reported = self.verification["agentReported"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        if !reported.is_empty() {
            md.push_str(
                "\nWhat the run's own log said about the same commands, which no floor uses:\n\n",
            );
            for c in &reported {
                md.push_str(&format!(
                    "- `{}`: exit {}\n",
                    md_cell(c["command"].as_str().unwrap_or_default()),
                    c["exitCode"]
                ));
            }
        }
        md.push_str("\nThe signals behind each floor are in `evidence/risk.json`.\n");
        md
    }
}

/// The two files of a report that could not be computed (a git read failed): the zip keeps its entries and says why, and the delivery is
/// the same. `RISK.md` and `risk.json` name the run, the base, the head and the reason.
pub fn unavailable(
    run_id: &str,
    base: Option<&str>,
    head: &str,
    reason: &str,
) -> (String, Vec<u8>) {
    let reason = one_line(reason);
    let base_v = match base.filter(|b| *b != EMPTY_TREE) {
        Some(sha) => json!({"kind": "commit", "sha": sha}),
        None => json!({"kind": "empty-tree"}),
    };
    let md = format!(
        "# Risk report\n\nThis report is advisory. It could not be computed for this change, so it gives no disposition: {}.\nIt changes no check, no outcome and no delivery.\n\n| | |\n| --- | --- |\n| Base | `{}` |\n| Head | `{head}` |\n| Rules | `{EVALUATOR}` |\n",
        md_cell(&reason),
        base.filter(|b| *b != EMPTY_TREE)
            .unwrap_or("the empty tree"),
    );
    let mut j = serde_json::to_vec_pretty(&json!({
        "schemaVersion": SCHEMA_VERSION, "runId": run_id, "base": base_v, "headSha": head, "evaluator": EVALUATOR,
        "advisory": true, "error": reason,
    }))
    .unwrap_or_default();
    j.push(b'\n');
    (md, j)
}

/// [`compute`] for the bundle validator's record: while the base commit's policy leaves the model part on, the report also
/// carries the bounded, redacted excerpt of the added lines ([`model_input`]) that `run-session`'s op `score-risk` sends to the utility
/// model. The packager's copy carries none.
pub async fn compute_with_model_input(
    git: &Git,
    repo: &Path,
    run_id: &str,
    base: Option<&str>,
    head: &str,
    verification: &Verification,
    secret_findings: Option<usize>,
) -> Result<Option<Report>, DeliveryError> {
    let Some((mut report, facts)) =
        compute_facts(git, repo, run_id, base, head, verification, secret_findings).await?
    else {
        return Ok(None);
    };
    if report.model_scoring == ReportMode::On {
        report.model_input = Some(crate::risk_model::model_input(&facts));
    }
    Ok(Some(report))
}

/// The report of `base..head` in `repo` that `RISK.md` shows and the pull request quotes, with the commands of the clean-checkout test report
/// and the model's record; `None` when the base commit's policy says `report = "off"`.
pub async fn compute(
    git: &Git,
    repo: &Path,
    run_id: &str,
    base: Option<&str>,
    head: &str,
    test_report: Option<&[u8]>,
    model: &RecordRead,
) -> Result<Option<Report>, DeliveryError> {
    let ran = test_report
        .map(Verification::from_test_report)
        .unwrap_or_default();
    let made = compute_facts(git, repo, run_id, base, head, &ran, Some(0)).await?;
    Ok(made.map(|(mut report, _)| {
        report.merge_model(model);
        report
    }))
}

async fn compute_facts(
    git: &Git,
    repo: &Path,
    run_id: &str,
    base: Option<&str>,
    head: &str,
    verification: &Verification,
    secret_findings: Option<usize>,
) -> Result<Option<(Report, Facts)>, DeliveryError> {
    // No report is made then, so none raises a hard stop over a policy it could not read or counts the whole tree as added: the caller
    // writes the files of a report that could not be computed ([`unavailable`]), with this reason.
    if let Some(b) = base.filter(|b| *b != EMPTY_TREE)
        && git.rev_parse(repo, b).await?.is_none()
    {
        return Err(DeliveryError::Unavailable(base_not_held(b)));
    }
    let read = read_policy(git, repo, base).await?;
    if read.error.is_none() && read.policy.report == ReportMode::Off {
        return Ok(None);
    }
    let facts = read_facts(git, repo, base, head).await?;
    let report = assess(
        run_id,
        base,
        head,
        &read,
        &facts,
        verification,
        secret_findings,
    );
    Ok(Some((report, facts)))
}

/// Why no report is made for a change whose base commit the bundle does not hold.
pub fn base_not_held(base: &str) -> String {
    format!(
        "the base commit {base} that the change was judged from is not in the bundle (the export of a flattened zip run is one root commit), so neither its policy nor the change could be read"
    )
}
