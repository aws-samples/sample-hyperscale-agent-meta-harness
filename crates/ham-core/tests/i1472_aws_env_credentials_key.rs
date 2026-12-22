//! Issue 1472: the client setting `aws_env_credentials`, a top-level key of config.toml with the two words `when_no_profile` (the default:
//! a profile named in config.toml wins, the environment is read only when no profile is named) and `first` (the `AWS_*` environment
//! credentials win for every backend). It is a row of the registry, so `ham config` reads, sets and unsets it, the reader refuses any other
//! word with one sentence that names the key and the two words, and the reference table lists it with `HAMH_AWS_ENV_CREDENTIALS`, which wins
//! over the file.
#![allow(clippy::unwrap_used)]

use ham_core::config::{get_key, parse_config, read_config, set_key, unset_key};
use ham_core::settings::{Key, reference_markdown};

const NAME: &str = "aws_env_credentials";

#[test]
fn i1472_the_registry_holds_the_key_beside_the_other_connection_keys() {
    let key = Key::lookup(NAME).expect("a row of the registry");
    assert_eq!(Key::lookup("awsEnvCredentials"), Some(key));
    let row = key.row();
    assert_eq!(row.file, ("", "awsEnvCredentials"));
    assert_eq!(row.file_alias, Some(NAME));
    assert_eq!(row.env, "HAMH_AWS_ENV_CREDENTIALS");
    assert_eq!(row.default_text, "when_no_profile");
    assert_eq!(row.wire, None, "the key adds no member to a request");
    assert!(row.security, "it decides who signs a request");
    assert_eq!(row.kind.type_text(), "when_no_profile or first");
    let table = reference_markdown();
    let line = table
        .lines()
        .find(|l| l.starts_with("| `awsEnvCredentials` |"))
        .unwrap_or_else(|| panic!("no row in the reference table:\n{table}"));
    assert!(
        line.contains("`HAMH_AWS_ENV_CREDENTIALS` (wins over the file)"),
        "{line}"
    );
}

#[test]
fn i1472_the_file_takes_the_two_words_and_refuses_another_with_one_sentence() {
    for word in ["when_no_profile", "first"] {
        for spelling in [NAME, "awsEnvCredentials"] {
            let cfg = parse_config(&format!("configVersion = 1\n{spelling} = \"{word}\"\n"))
                .unwrap_or_else(|e| panic!("{spelling} = {word}: {e}"));
            assert_eq!(get_key(&cfg, NAME).unwrap().as_deref(), Some(word));
        }
    }
    let read = read_config("configVersion = 1\naws_env_credentials = \"always\"\n");
    let said: Vec<String> = read.findings.iter().map(|f| f.render()).collect();
    let one = said.join("\n");
    assert!(
        one.contains(NAME) && one.contains("\"when_no_profile\"") && one.contains("\"first\""),
        "{one}"
    );
    assert!(parse_config("configVersion = 1\naws_env_credentials = true\n").is_err());
}

#[test]
fn i1472_ham_config_sets_and_unsets_the_key() {
    let cfg = parse_config("").unwrap();
    let set = set_key(&cfg, NAME, "first").unwrap();
    assert_eq!(get_key(&set, NAME).unwrap().as_deref(), Some("first"));
    assert_eq!(
        set.config_version,
        Some(1),
        "a key beyond the nine of v4.02"
    );
    let e = set_key(&cfg, NAME, "sometimes").unwrap_err().to_string();
    assert!(e.contains("when_no_profile") && e.contains("first"), "{e}");
    let back = unset_key(&set, NAME).unwrap();
    assert_eq!(get_key(&back, NAME).unwrap(), None);
}
