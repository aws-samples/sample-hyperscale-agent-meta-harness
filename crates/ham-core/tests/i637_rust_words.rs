//! Issue 637: the word `rust-repository` in a list of container signals. The service writes it around the entries of an `auto` run, so the
//! repo-gateway's one first match says whether the start commit is Rust work and, when it is, whether it uses containers. Between the two
//! words an entry counts only where the repository holds a Cargo.toml; the closing word matches the Cargo.toml itself.
#![allow(clippy::unwrap_used)]

use ham_core::container_signals::{Found, auto_note, check_list, find_in, parse_setting, resolve};

const WORD: &str = "rust-repository";

fn found(list: &[&str], files: &[&str]) -> Option<Found> {
    let list: Vec<String> = list.iter().map(|s| (*s).to_string()).collect();
    let files: Vec<String> = files.iter().map(|s| (*s).to_string()).collect();
    let mut read = |paths: &[&str]| Ok::<_, String>(vec![b"testcontainers".to_vec(); paths.len()]);
    find_in(&resolve(Some(&list)).unwrap(), &files, &mut read).unwrap()
}

#[test]
fn i637_a_rust_repository_without_containers_is_found_by_the_word() {
    for path in ["Cargo.toml", "tools/gen/Cargo.toml"] {
        let hit = found(&[WORD, "compose.yml", WORD], &[path, "src/main.rs"])
            .expect("the Cargo.toml is found");
        assert_eq!((hit.signal.as_str(), hit.path.as_str()), (WORD, path));
    }
}

#[test]
fn i637_between_the_words_a_container_counts_only_in_a_rust_repository() {
    let list = [WORD, "compose.yml", "pom.xml contains testcontainers", WORD];
    let hit = found(&list, &["Cargo.toml", "compose.yml"]).expect("the compose file is found");
    assert_eq!(hit.signal, "rust-repository compose.yml");
    // No Cargo.toml: the run stays where it goes today, so nothing is found and no file is read.
    assert_eq!(found(&list, &["compose.yml", "pom.xml"]), None);
    // Behind the closing word an entry counts for every repository, as it always did.
    let hit = found(&[WORD, WORD, "compose.yml"], &["compose.yml"]).unwrap();
    assert_eq!(hit.signal, "compose.yml");
}

/// The word is the service's: a user's list that holds it is refused where the user writes it and where a start is checked.
#[test]
fn i637_a_user_cannot_write_the_word() {
    assert!(parse_setting("default; rust-repository").is_err());
    assert!(check_list(&[WORD.to_string()]).is_err());
    assert!(check_list(&["no-rust-on-instances".to_string()]).is_ok());
}

/// The note names the signal without the service's word, and a user's signal that begins with the same letters whole.
#[test]
fn i637_the_note_takes_off_the_word_and_no_part_of_a_file_name() {
    for (signal, shown) in [
        ("rust-repository compose.yml", "compose.yml"),
        ("rust-repository.yml", "rust-repository.yml"),
    ] {
        let hit = Found {
            signal: signal.into(),
            path: "dev/x.yml".into(),
            line: None,
        };
        let note = auto_note(&hit);
        assert!(
            note.ends_with(&format!("the container signal \"{shown}\"")),
            "{note}"
        );
    }
}
