//! Issue 1331: the usage errors of the two new prompt sources. Either form beside a positional prompt, beside `--prompt <text>`, beside the
//! other form, given twice or beside `--text` of `ham continue` is refused at the parse (exit 2, nothing read, nothing sent), and the sentence
//! names both ways the line gave the prompt. `--prompt-file` without a path is refused too.
#![allow(clippy::unwrap_used)]

use ham_core::command::parse;

const RUN: &str = "01ARZ3NDEKTSV4RRFFQ69G5FAV";
const FILE: &str = "--prompt-file";
const STDIN: &str = "--prompt -";
const WORD: &str = "as a word";
const TEXT: &str = "--prompt <text>";

fn refusal(words: &[&str]) -> String {
    match parse(words) {
        Ok(inv) => panic!("{words:?} parsed: {inv:?}"),
        Err(e) => e.to_string(),
    }
}

fn start(words: &[&'static str]) -> Vec<&'static str> {
    let mut v = words.to_vec();
    v.extend_from_slice(&["--s3-only", "--direct"]);
    v
}

fn follow(words: &[&'static str]) -> Vec<&'static str> {
    let mut v = vec!["continue", RUN];
    v.extend_from_slice(words);
    v
}

#[test]
fn i1331_each_form_beside_another_way_of_giving_the_prompt_is_refused_naming_both() {
    let cases: Vec<(Vec<&str>, [&str; 2])> = vec![
        // Beside a positional prompt, in either order.
        (start(&["fix it", "--prompt-file", "b.md"]), [WORD, FILE]),
        (start(&["--prompt-file", "b.md", "fix it"]), [WORD, FILE]),
        (start(&["fix it", "--prompt", "-"]), [WORD, STDIN]),
        (start(&["--prompt", "-", "fix it"]), [WORD, STDIN]),
        // Beside `--prompt <text>`, in either order.
        (
            start(&["--prompt", "fix it", "--prompt-file", "b.md"]),
            [TEXT, FILE],
        ),
        (
            start(&["--prompt-file", "b.md", "--prompt", "fix it"]),
            [TEXT, FILE],
        ),
        (
            start(&["--prompt", "fix it", "--prompt", "-"]),
            [TEXT, STDIN],
        ),
        (
            start(&["--prompt", "-", "--prompt", "fix it"]),
            [TEXT, STDIN],
        ),
        // Beside the other form, in either order.
        (
            start(&["--prompt-file", "b.md", "--prompt", "-"]),
            [FILE, STDIN],
        ),
        (
            start(&["--prompt", "-", "--prompt-file", "b.md"]),
            [FILE, STDIN],
        ),
        // A check and a follow-up are read by the same parser.
        (
            vec![
                "fix it",
                "--prompt-file",
                "b.md",
                "--s3-only",
                "--direct",
                "--check",
            ],
            [WORD, FILE],
        ),
        (follow(&["fix it", "--prompt-file", "b.md"]), [WORD, FILE]),
        (follow(&["--prompt", "-", "fix it"]), [WORD, STDIN]),
        (
            follow(&["--prompt", "fix it", "--prompt-file", "b.md"]),
            [TEXT, FILE],
        ),
        (
            vec![
                "continue",
                "--ref",
                "PROJ-7",
                "--prompt-file",
                "b.md",
                "--prompt",
                "-",
            ],
            [FILE, STDIN],
        ),
        (
            follow(&["--review", "fix it", "--prompt", "-"]),
            [WORD, STDIN],
        ),
        // Beside `--text` of `ham continue`, in either order.
        (
            follow(&["--text", "-x", "--prompt-file", "b.md"]),
            ["--text", FILE],
        ),
        (
            follow(&["--prompt-file", "b.md", "--text", "-x"]),
            ["--text", FILE],
        ),
        (
            follow(&["--text", "-x", "--prompt", "-"]),
            ["--text", STDIN],
        ),
        (
            follow(&["--prompt", "-", "--text", "-x"]),
            ["--text", STDIN],
        ),
    ];
    for (words, named) in cases {
        let e = refusal(&words);
        assert!(
            e.starts_with("usage: the prompt is given twice"),
            "{words:?}: {e}"
        );
        for n in named {
            assert!(e.contains(n), "{words:?}: {n:?} is not named in {e:?}");
        }
        assert!(e.contains("give it one way"), "{words:?}: {e}");
    }
}

#[test]
fn i1331_either_form_given_twice_is_refused_and_named() {
    for (words, named) in [
        (
            start(&["--prompt-file", "a.md", "--prompt-file", "b.md"]),
            FILE,
        ),
        (start(&["--prompt", "-", "--prompt", "-"]), STDIN),
        (
            follow(&["--prompt-file", "a.md", "--prompt-file", "a.md"]),
            FILE,
        ),
    ] {
        let e = refusal(&words);
        assert!(
            e.starts_with("usage: the prompt is given twice"),
            "{words:?}: {e}"
        );
        assert!(e.contains(&format!("{named} twice")), "{words:?}: {e}");
    }
}

#[test]
fn i1331_a_prompt_file_without_a_path_is_refused() {
    for words in [
        vec!["--s3-only", "--direct", "--prompt-file"],
        follow(&["--prompt-file"]),
    ] {
        assert_eq!(
            refusal(&words),
            "usage: --prompt-file needs a value",
            "{words:?}"
        );
    }
    let e = refusal(&start(&["--prompt-file", ""]));
    assert_eq!(e, "usage: --prompt-file needs the path of a file", "{e}");
}

#[test]
fn i1331_the_text_forms_keep_their_own_refusals() {
    // The conflicts of the text forms among themselves read as they did before the two new forms.
    assert_eq!(
        refusal(&start(&["--prompt", "a", "--prompt", "b"])),
        "usage: the prompt is given twice"
    );
    assert_eq!(
        refusal(&start(&["a", "b"])),
        "usage: a new run takes one prompt; quote it"
    );
    assert_eq!(
        refusal(&["--s3-only", "--direct"]),
        "usage: a prompt is required: ham \"<prompt>\" --repo cc:<name> --direct"
    );
}
