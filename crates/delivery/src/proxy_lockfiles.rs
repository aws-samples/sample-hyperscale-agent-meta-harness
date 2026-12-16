//! Issue 301: lockfiles of the head that name the session's package proxy.
//!
//! A run resolves packages through the loopback package proxy of its cloud session (`pkgproxy`: `http://127.0.0.1:3128` by default, a free
//! port when 3128 is taken). Some tools write the URL they were given into the lockfile (`uv lock` and yarn do; npm and pnpm write the
//! public URL), and an install outside the session (`npm ci`, `yarn install`, `uv sync`) then fails. This lint reads the four lockfiles
//! [`LOCKFILES`] of the delivered head, matched by file name at any depth, and EVIDENCE.md (the packager) and the pull request description
//! (`push-pr`) carry the section [`HEADING`]: each lockfile that holds a URL whose host is `127.0.0.1`, `localhost` or `[::1]` (any port),
//! with its count of such URLs, at most [`MOST_NAMES`] files and then how many more.
//!
//! The lint reads tracked text only: the regular files of the head's tree, through `git ls-tree` and one `git cat-file --batch`, within
//! [`MAX_FILE_BYTES`] a file and [`MAX_TOTAL_BYTES`] in all; a lockfile past either is named as not read, never as clean. It edits no file
//! and refuses nothing: it changes no check, outcome label, risk report or delivery. A head with nothing to name adds no section, and a read
//! that fails adds none either (the caller logs one line).
//!
//! The match is plain byte matching (no regex) over [`String::from_utf8_lossy`] of each line: `http://` or `https://` (any letter case,
//! not the tail of a longer scheme), then one of [`HOSTS`] (any letter case), then an optional `:` and 1 to 5 digits, then the end of the
//! line or a byte that cannot continue a host name. A package named `localhost-utils`, a host `localhost.example` or `127.0.0.10`, and an
//! address without a scheme are not such URLs.

use crate::error::DeliveryError;
use crate::git::Git;
use harness_protocol::direct::shown_path;
use std::path::Path;

/// The heading of the section in EVIDENCE.md and in the pull request description.
pub const HEADING: &str = "## Lockfiles that name the session's package proxy";

/// The most paths the section names in each list; the counts are exact whatever this is.
pub const MOST_NAMES: usize = 20;

/// The file names the lint reads, at any depth of the tree.
pub const LOCKFILES: [&str; 4] = [
    "package-lock.json",
    "yarn.lock",
    "uv.lock",
    "pnpm-lock.yaml",
];

/// The loopback hosts of the session's package proxy, in lower case.
pub const HOSTS: [&str; 3] = ["127.0.0.1", "localhost", "[::1]"];

/// The most bytes of one lockfile the lint reads: 16 MiB is above the lockfiles of large monorepos, and one file is held in memory
/// about three times (its bytes, its text and the lower-case copy of a line) while it is read.
pub const MAX_FILE_BYTES: u64 = 16 * 1024 * 1024;

/// The most bytes of all lockfiles of one head the lint reads, in one `git cat-file --batch`: 64 MiB keeps the batch's output and its
/// split copy far below the memory of the smallest delivery function (repo-gateway, 1024 MB), beside the clone it works in.
pub const MAX_TOTAL_BYTES: u64 = 64 * 1024 * 1024;

/// The most distinct `host[:port]` forms kept for one file.
const MOST_HOSTS: usize = 4;

/// What one lockfile holds of the proxy's addresses.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Scan {
    /// How many URLs of the file have a loopback host.
    pub proxy_urls: usize,
    /// The 1-based line of the first such URL.
    pub first_line: Option<usize>,
    /// The distinct `host[:port]` forms of those URLs, in the order first seen, at most four; never a path or a query.
    pub hosts: Vec<String>,
}

/// Whether `path` names one of [`LOCKFILES`], at any depth.
pub fn is_scanned(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    LOCKFILES.contains(&name)
}

/// `None` when `path` is not one of [`LOCKFILES`]; else what the file of `bytes` holds of the proxy's addresses (a clean file is a
/// [`Scan`] with no URL).
pub fn scan(path: &str, bytes: &[u8]) -> Option<Scan> {
    if !is_scanned(path) {
        return None;
    }
    let text = String::from_utf8_lossy(bytes);
    let mut s = Scan::default();
    for (i, line) in text.lines().enumerate() {
        let lower = line.to_ascii_lowercase();
        for host in loopback_urls(lower.as_bytes()) {
            s.proxy_urls += 1;
            s.first_line.get_or_insert(i + 1);
            if s.hosts.len() < MOST_HOSTS && !s.hosts.contains(&host) {
                s.hosts.push(host);
            }
        }
    }
    Some(s)
}

/// The `host[:port]` of each URL of `line` (already in lower case) whose host is one of [`HOSTS`].
fn loopback_urls(line: &[u8]) -> Vec<String> {
    let mut found = Vec::new();
    let mut from = 0;
    while let Some(at) = find(&line[from..], b"://").map(|i| i + from) {
        from = at + 3;
        if !scheme_before(&line[..at]) {
            continue;
        }
        let rest = &line[from..];
        let Some(host) = HOSTS.iter().find(|h| rest.starts_with(h.as_bytes())) else {
            continue;
        };
        let mut end = host.len();
        if rest.get(end) == Some(&b':') {
            let digits = rest[end + 1..]
                .iter()
                .take_while(|b| b.is_ascii_digit())
                .count();
            if (1..=5).contains(&digits) {
                end += 1 + digits;
            }
        }
        if rest.get(end).is_some_and(|b| continues_host(*b)) {
            continue;
        }
        found.push(String::from_utf8_lossy(&rest[..end]).into_owned());
        from += end;
    }
    found
}

/// Whether `before` ends with the scheme `http` or `https`, and that scheme is not the tail of a longer one (`xhttp`).
fn scheme_before(before: &[u8]) -> bool {
    let start = if before.ends_with(b"https") {
        before.len() - 5
    } else if before.ends_with(b"http") {
        before.len() - 4
    } else {
        return false;
    };
    !start
        .checked_sub(1)
        .and_then(|i| before.get(i))
        .is_some_and(|b| b.is_ascii_alphanumeric() || matches!(b, b'+' | b'-' | b'.'))
}

/// Whether `b` could continue a host name, a user part or a port, so the text before it is not the whole host.
fn continues_host(b: u8) -> bool {
    b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_' | b'@' | b':' | b'%' | b'~' | b'+')
}

fn find(hay: &[u8], needle: &[u8]) -> Option<usize> {
    hay.windows(needle.len()).position(|w| w == needle)
}

/// One lockfile that holds at least one of the proxy's URLs.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Flagged {
    pub path: String,
    pub scan: Scan,
}

/// The lockfiles of a head that name the proxy, and those the budget left unread, each in path order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProxyLockfiles {
    pub flagged: Vec<Flagged>,
    /// Lockfiles past [`MAX_FILE_BYTES`] or [`MAX_TOTAL_BYTES`]: not read, so not known to be clean.
    pub unread: Vec<String>,
}

impl ProxyLockfiles {
    /// The lockfiles of the tree of `head` that name the proxy, read in one batch within the budget; `None` when none is flagged and none
    /// was left unread. Only regular files (`100644`, `100755`) are read: a symbolic link's blob is a path, not the file's text.
    pub async fn read(
        git: &Git,
        repo: &Path,
        head: &str,
    ) -> Result<Option<ProxyLockfiles>, DeliveryError> {
        let mut entries: Vec<_> = git
            .ls_tree(repo, head)
            .await?
            .into_iter()
            .filter(|e| {
                e.kind == "blob"
                    && matches!(e.mode.as_str(), "100644" | "100755")
                    && is_scanned(&e.path)
            })
            .collect();
        entries.sort_by(|a, b| a.path.cmp(&b.path));
        let mut out = ProxyLockfiles::default();
        let mut total: u64 = 0;
        let mut read = Vec::new();
        for e in entries {
            match e.size {
                Some(n) if n <= MAX_FILE_BYTES && total.saturating_add(n) <= MAX_TOTAL_BYTES => {
                    total += n;
                    read.push(e);
                }
                _ => out.unread.push(e.path),
            }
        }
        let shas: Vec<&str> = read.iter().map(|e| e.sha.as_str()).collect();
        let bytes = git.blobs(repo, &shas).await?;
        for (e, b) in read.iter().zip(bytes) {
            if let Some(s) = scan(&e.path, &b).filter(|s| s.proxy_urls > 0) {
                out.flagged.push(Flagged {
                    path: e.path.clone(),
                    scan: s,
                });
            }
        }
        Ok((!out.flagged.is_empty() || !out.unread.is_empty()).then_some(out))
    }

    /// The lines under [`HEADING`]: one paragraph on what the addresses mean and what to do, then one line per flagged file with its
    /// count and hosts (at most [`MOST_NAMES`], then how many more), then the files the budget left unread. `zip` says that the text is
    /// EVIDENCE.md of a zip (the source zip or the evidence zip, which names the source zip's `src/` and `repo.bundle`).
    pub fn lines(&self, zip: bool) -> Vec<String> {
        let mut lines = Vec::new();
        let n = self.flagged.len();
        let (them, hold) = if n == 1 {
            ("it", "holds")
        } else {
            ("them", "hold")
        };
        let where_ = if zip {
            format!(
                "The source zip's `src/` and `repo.bundle` hold {them} as the run committed {them}."
            )
        } else {
            format!("This branch holds {them} as the run committed {them}.")
        };
        if n > 0 {
            lines.push(format!(
                "{} of this delivery {hold} a loopback URL (a URL whose host is 127.0.0.1, localhost or [::1]); the run's package proxy writes such addresses, and they answer only where that server runs, so an install on another machine (`npm ci`, `yarn install`, `uv sync`) fails until the file is regenerated against a public registry. {where_} The delivery is otherwise as the run left it.",
                count(n, "file", "files")
            ));
            lines.push(String::new());
            lines.extend(self.flagged.iter().take(MOST_NAMES).map(|f| {
                format!(
                    "- {}: {} (first on line {}; {})",
                    shown_path(&f.path),
                    count(f.scan.proxy_urls, "URL", "URLs"),
                    f.scan.first_line.unwrap_or(1),
                    f.scan.hosts.join(", ")
                )
            }));
            if n > MOST_NAMES {
                lines.push(format!("- and {} more", n - MOST_NAMES));
            }
        }
        let u = self.unread.len();
        if u > 0 {
            if n > 0 {
                lines.push(String::new());
            }
            lines.push(format!(
                "{} not read: past the lint's budget of {} MiB a file and {} MiB in all, so whether {} a loopback URL is not known.",
                count(u, "lockfile was", "lockfiles were"),
                MAX_FILE_BYTES / (1024 * 1024),
                MAX_TOTAL_BYTES / (1024 * 1024),
                if u == 1 { "it holds" } else { "they hold" }
            ));
            lines.push(String::new());
            lines.extend(
                self.unread
                    .iter()
                    .take(MOST_NAMES)
                    .map(|p| format!("- {}", shown_path(p))),
            );
            if u > MOST_NAMES {
                lines.push(format!("- and {} more", u - MOST_NAMES));
            }
        }
        lines
    }

    /// The section as one text: [`HEADING`], a blank line and [`Self::lines`] of a pull request.
    pub fn section(&self) -> String {
        let mut s = format!("{HEADING}\n\n");
        s.push_str(&self.lines(false).join("\n"));
        s
    }
}

/// `n` with the word for one or for many.
fn count(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}
