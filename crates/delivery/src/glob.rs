//! Repository-relative path globs for the validator's allowed paths: `**` spans segments, `*` and `?` stay in one.

use regex::Regex;

/// The regular expression of a glob, anchored at both ends.
fn glob_source(glob: &str) -> String {
    let mut re = String::from("^");
    let chars: Vec<char> = glob.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        match chars[i] {
            '*' if chars.get(i + 1) == Some(&'*') => {
                // `**/` matches any number of leading segments, a trailing `**` anything.
                if chars.get(i + 2) == Some(&'/') {
                    re.push_str("(?:.*/)?");
                    i += 3;
                } else {
                    re.push_str(".*");
                    i += 2;
                }
                continue;
            }
            '*' => re.push_str("[^/]*"),
            '?' => re.push_str("[^/]"),
            c => re.push_str(&regex::escape(&c.to_string())),
        }
        i += 1;
    }
    re.push('$');
    re
}

fn glob_regex(glob: &str) -> Regex {
    Regex::new(&glob_source(glob)).unwrap_or_else(|e| panic!("glob {glob}: {e}"))
}

/// The most bytes the compiled program of one [`Glob::try_new`] may take (the bound the risk policy's content patterns have too).
pub const GLOB_SIZE_LIMIT: usize = 1 << 20;

/// A repository-relative path against one glob: `**` spans segments, `*` and `?` stay in one.
pub fn glob_match(glob: &str, path: &str) -> bool {
    glob_regex(glob).is_match(path)
}

/// One glob compiled once, for a list of globs matched against many paths.
#[derive(Clone, Debug)]
pub struct Glob {
    text: String,
    re: Regex,
}

impl Glob {
    pub fn new(glob: &str) -> Glob {
        Glob {
            text: glob.to_string(),
            re: glob_regex(glob),
        }
    }

    /// [`Glob::new`] that never panics: a glob whose program would pass [`GLOB_SIZE_LIMIT`] is refused with the regex crate's reason
    /// (review of run D761, finding 3: a glob of a risk policy is text of the repository, never trusted to compile).
    pub fn try_new(glob: &str) -> Result<Glob, String> {
        regex::RegexBuilder::new(&glob_source(glob))
            .size_limit(GLOB_SIZE_LIMIT)
            .build()
            .map(|re| Glob {
                text: glob.to_string(),
                re,
            })
            .map_err(|e| e.to_string())
    }

    /// [`glob_match`] of this glob.
    pub fn matches(&self, path: &str) -> bool {
        self.re.is_match(path)
    }

    /// The glob as it was written.
    pub fn as_str(&self) -> &str {
        &self.text
    }
}
