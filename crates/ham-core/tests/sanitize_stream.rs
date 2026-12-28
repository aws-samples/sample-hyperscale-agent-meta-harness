//! The sanitizer on bidirectional-text controls:
//! bidirectional overrides and isolates (Trojan Source, CVE-2021-42574) are removed, so agent text cannot reorder what the terminal shows.

#![allow(clippy::unwrap_used)] // Test helpers outside #[test] fns may unwrap.

use ham_core::sanitize::{sanitize, sanitize_line};

const BIDI: [char; 9] = [
    '\u{202a}', '\u{202b}', '\u{202c}', '\u{202d}', '\u{202e}', '\u{2066}', '\u{2067}', '\u{2068}',
    '\u{2069}',
];

#[test]
fn bidirectional_overrides_and_isolates_are_removed() {
    for c in BIDI {
        assert_eq!(sanitize(&format!("a{c}b")), "ab", "{:#x}", c as u32);
    }
    assert_eq!(
        sanitize_line("access \u{202e}nimda\u{202c} granted"),
        "access nimda granted"
    );
    // Other format characters that render nothing harmful stay (zero-width joiner in emoji).
    assert_eq!(sanitize("👩\u{200d}💻"), "👩\u{200d}💻");
}
