//! The container signals: the list that decides whether a repository keeps its session on the microVM, because its checks start
//! containers and the Instances machine cannot run them. Everything here is pure: the grammar of one signal, the default list, the setting text,
//! the match of a signal against the files of a repository and the two messages. The repo-gateway reads the repository and the stage's
//! `start-session` decides; both call this module.
#![allow(clippy::unwrap_used)]

use ham_core::container_signals::{
    Check, DEFAULT_SIGNALS, Found, auto_note, find_in, instances_refusal, not_checked_refusal,
    parse_setting, parse_signal, resolve, setting_text,
};
use std::convert::Infallible;

/// A repository held in memory: the path and the content of each file.
struct Repo(Vec<(&'static str, &'static str)>);

impl Repo {
    fn find(&self, list: Option<&[String]>) -> Option<Found> {
        let signals = resolve(list).unwrap();
        let paths: Vec<String> = self.0.iter().map(|(p, _)| (*p).to_string()).collect();
        let mut read = |batch: &[&str]| -> Result<Vec<Vec<u8>>, Infallible> {
            Ok(batch
                .iter()
                .map(|p| {
                    self.0
                        .iter()
                        .find(|(q, _)| q == p)
                        .map(|(_, c)| c.as_bytes().to_vec())
                        .unwrap()
                })
                .collect())
        };
        find_in(&signals, &paths, &mut read).unwrap()
    }
}

fn lines(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| (*s).to_string()).collect()
}

#[test]
fn b632_every_default_signal_is_a_valid_line_and_the_list_names_each_language_and_compose() {
    let all = resolve(None).unwrap();
    assert_eq!(all.len(), DEFAULT_SIGNALS.len());
    for line in DEFAULT_SIGNALS {
        let one = parse_signal(line).unwrap();
        assert_eq!(
            one.line(),
            *line,
            "a default line is already in normal form"
        );
    }
    let joined = DEFAULT_SIGNALS.join("\n");
    for needed in [
        "pom.xml",
        "*.gradle",
        "go.mod",
        "pyproject.toml",
        "requirements",
        "package.json",
        "*.csproj",
        "docker-compose.yml",
        "compose.yaml",
        ".ham/test-command runs docker",
    ] {
        assert!(joined.contains(needed), "the default list has {needed}");
    }
}

#[test]
fn b632_a_testcontainers_dependency_is_found_in_the_build_file_of_each_language() {
    let cases: [(&str, &str); 14] = [
        ("pom.xml", "<artifactId>testcontainers</artifactId>"),
        (
            "app/build.gradle",
            "testImplementation 'org.testcontainers:postgresql:1.19'",
        ),
        (
            "build.gradle.kts",
            "testImplementation(\"org.testcontainers:kafka\")",
        ),
        ("gradle/libs.versions.toml", "testcontainers = \"1.19.0\""),
        (
            "go.mod",
            "github.com/testcontainers/testcontainers-go v0.27.0",
        ),
        ("requirements-dev.txt", "testcontainers[postgres]==4.0"),
        ("pyproject.toml", "dependencies = [\"testcontainers\"]"),
        (
            "package.json",
            "{\"devDependencies\": {\"@testcontainers/postgresql\": \"10\"}}",
        ),
        (
            "src/Api.Tests/Api.Tests.csproj",
            "<PackageReference Include=\"Testcontainers.PostgreSql\" />",
        ),
        (
            "Directory.Packages.props",
            "<PackageVersion Include=\"Testcontainers\" Version=\"3\" />",
        ),
        ("crates/db/Cargo.toml", "testcontainers = \"0.15\""),
        ("Gemfile", "gem 'testcontainers'"),
        (
            "composer.json",
            "{\"require-dev\": {\"testcontainers/testcontainers\": \"1\"}}",
        ),
        (
            "build.sbt",
            "\"com.dimafeng\" %% \"testcontainers-scala\" % \"0.41\"",
        ),
    ];
    for (path, content) in cases {
        let repo = Repo(vec![("README.md", "hello"), (path, content)]);
        let found = repo
            .find(None)
            .unwrap_or_else(|| panic!("{path} is a signal"));
        assert_eq!(found.path, path, "{path}");
        assert!(
            found.signal.ends_with("contains testcontainers"),
            "{path}: {}",
            found.signal
        );
    }
}

#[test]
fn b632_a_compose_file_is_a_signal_by_its_name_alone() {
    for name in [
        "docker-compose.yml",
        "docker-compose.yaml",
        "docker-compose.test.yml",
        "compose.yml",
        "compose.yaml",
        "deploy/compose.override.yaml",
    ] {
        let repo = Repo(vec![
            ("src/main.rs", "fn main() {}"),
            (name, "services: {}"),
        ]);
        let found = repo
            .find(None)
            .unwrap_or_else(|| panic!("{name} is a signal"));
        assert_eq!(found.path, name);
        assert!(!found.signal.contains("contains"), "{}", found.signal);
    }
}

#[test]
fn b632_the_project_test_command_counts_only_when_it_mentions_docker() {
    let with = Repo(vec![(".ham/test-command", "docker compose run tests\n")]);
    let found = with.find(None).unwrap();
    assert_eq!(found.path, ".ham/test-command");
    assert_eq!(found.signal, ".ham/test-command runs docker");
    let without = Repo(vec![(".ham/test-command", "cargo test --workspace\n")]);
    assert_eq!(without.find(None), None);
    // The file is read from the root of the repository only.
    let nested = Repo(vec![("sub/.ham/test-command", "docker run x")]);
    assert_eq!(nested.find(None), None);
}

#[test]
fn b632_a_repository_without_a_signal_finds_nothing() {
    let repo = Repo(vec![
        ("README.md", "We use docker and testcontainers in the docs"),
        ("package.json", "{\"dependencies\": {\"express\": \"4\"}}"),
        ("pom.xml", "<artifactId>junit</artifactId>"),
        ("docs/docker-compose.md", "not a compose file"),
        ("src/compose.rs", "fn main() {}"),
        (
            "go.sum",
            "github.com/testcontainers/testcontainers-go v0.1.0 h1:xx",
        ),
    ]);
    assert_eq!(
        repo.find(None),
        None,
        "documents, sources and lock files are no signal"
    );
}

#[test]
fn b632_content_is_compared_without_regard_to_case_and_a_name_without_a_slash_matches_at_any_depth()
{
    let repo = Repo(vec![(
        "services/billing/pom.xml",
        "<dependency>TestContainers-Core</dependency>",
    )]);
    assert_eq!(repo.find(None).unwrap().path, "services/billing/pom.xml");
    // A pattern with a slash starts at the root of the repository: `sub/.ham/test-command` is not `.ham/test-command`.
    let custom = lines(&["ci/run.sh contains docker"]);
    let at_root = Repo(vec![("ci/run.sh", "docker build .")]);
    assert!(at_root.find(Some(&custom)).is_some());
    let deeper = Repo(vec![("x/ci/run.sh", "docker build .")]);
    assert_eq!(deeper.find(Some(&custom)), None);
    // `**` crosses folders and `*` stays inside one.
    let star = lines(&["deploy/**/*.yml"]);
    assert!(
        Repo(vec![("deploy/a/b/c.yml", "")])
            .find(Some(&star))
            .is_some()
    );
    assert_eq!(
        Repo(vec![("deploy/a/b/c.yaml", "")]).find(Some(&star)),
        None
    );
    let one = lines(&["deploy/*.yml"]);
    assert_eq!(Repo(vec![("deploy/a/c.yml", "")]).find(Some(&one)), None);
    assert!(Repo(vec![("deploy/c.yml", "")]).find(Some(&one)).is_some());
}

#[test]
fn b632_the_first_signal_of_the_list_and_the_first_path_in_order_are_reported() {
    let repo = Repo(vec![
        ("z/compose.yaml", ""),
        ("a/package.json", "testcontainers"),
        ("a/compose.yml", ""),
    ]);
    // package.json is earlier in the default list than the compose names; within one signal the paths are taken in sorted order.
    let found = repo.find(None).unwrap();
    assert_eq!(found.path, "a/package.json");
    let compose_only = lines(&["compose.yml, compose.yaml"]);
    assert_eq!(
        repo.find(Some(&compose_only)).unwrap().path,
        "a/compose.yml"
    );
}

#[test]
fn b632_an_empty_list_finds_nothing_a_custom_list_replaces_the_default_and_default_brings_it_back()
{
    let repo = Repo(vec![
        ("docker-compose.yml", "services: {}"),
        ("Taskfile.yml", "docker: yes"),
    ]);
    assert!(repo.find(None).is_some());
    assert_eq!(
        repo.find(Some(&[])),
        None,
        "an empty list turns every signal off"
    );
    let custom = lines(&["Taskfile.yml contains docker"]);
    let found = repo.find(Some(&custom)).unwrap();
    assert_eq!(found.path, "Taskfile.yml");
    let both = lines(&["default", "Taskfile.yml contains docker"]);
    assert_eq!(
        resolve(Some(&both)).unwrap().len(),
        DEFAULT_SIGNALS.len() + 1
    );
    assert_eq!(repo.find(Some(&both)).unwrap().path, "docker-compose.yml");
    let only_custom = lines(&["Makefile contains docker"]);
    assert_eq!(
        repo.find(Some(&only_custom)),
        None,
        "the default signals are not in force when the list does not say default"
    );
}

#[test]
fn b632_the_grammar_normalizes_a_line_and_refuses_what_it_cannot_read() {
    let one = parse_signal("  ./pom.xml ,  build.gradle   contains   Testcontainers ").unwrap();
    assert_eq!(
        one.line(),
        "./pom.xml, build.gradle contains Testcontainers"
    );
    for bad in [
        "",
        "   ",
        "contains docker",
        "pom.xml contains",
        "pom.xml contains   ",
        "my file.txt",
        "a,,b",
        "default",
        "none",
        "pom.xml\u{7} contains x",
    ] {
        assert!(parse_signal(bad).is_err(), "{bad:?} is not a signal");
    }
    let msg = parse_signal("pom.xml contains").unwrap_err();
    assert!(msg.contains("pom.xml contains"), "{msg}");
}

#[test]
fn b632_the_setting_text_has_semicolons_the_word_none_and_the_word_default() {
    assert_eq!(parse_setting("none").unwrap(), Vec::<String>::new());
    assert_eq!(parse_setting(" NONE ").unwrap(), Vec::<String>::new());
    assert_eq!(parse_setting("default").unwrap(), vec!["default"]);
    assert_eq!(
        parse_setting("default; Gemfile contains testcontainers ;docker-compose.yml").unwrap(),
        vec![
            "default",
            "Gemfile contains testcontainers",
            "docker-compose.yml"
        ]
    );
    for bad in ["", " ; ", "none; pom.xml", "pom.xml contains", "a b"] {
        assert!(parse_setting(bad).is_err(), "{bad:?}");
    }
    let list = parse_setting("default; Gemfile contains testcontainers").unwrap();
    assert_eq!(
        setting_text(&list),
        "default; Gemfile contains testcontainers"
    );
    assert_eq!(setting_text(&[]), "none");
}

#[test]
fn b632_the_refusal_names_the_signal_the_path_and_both_ways_to_change_the_choice() {
    let found = Found {
        signal: "docker-compose.yml".into(),
        path: "deploy/docker-compose.yml".into(),
        line: None,
    };
    let msg = instances_refusal(&found);
    assert!(msg.contains("deploy/docker-compose.yml"), "{msg}");
    assert!(msg.contains("\"docker-compose.yml\""), "{msg}");
    assert!(msg.contains("--compute microvm"), "{msg}");
    assert!(msg.contains("auto"), "{msg}");
    assert!(msg.contains("run.container_signals"), "{msg}");
    assert!(msg.contains("none"), "{msg}");
    assert!(!msg.contains('\n'), "one line");
    let note = auto_note(&found);
    assert!(
        note.contains("microVM") && note.contains("deploy/docker-compose.yml"),
        "{note}"
    );
    let unchecked = not_checked_refusal();
    assert!(unchecked.contains("--compute microvm"), "{unchecked}");
}

#[test]
fn b632_the_check_has_the_wire_shape_the_gateway_writes_and_the_session_start_reads() {
    let none: Check = serde_json::from_value(serde_json::json!({})).unwrap();
    assert_eq!(none, Check { found: None });
    assert_eq!(serde_json::to_value(&none).unwrap(), serde_json::json!({}));
    let hit = Check {
        found: Some(Found {
            signal: "go.mod contains testcontainers".into(),
            path: "go.mod".into(),
            line: None,
        }),
    };
    assert_eq!(
        serde_json::to_value(&hit).unwrap(),
        serde_json::json!({"found": {"signal": "go.mod contains testcontainers", "path": "go.mod"}})
    );
}

// Issue 1149: the built-in signal for the project's test command looks for docker as a word of a command, not as a part of a file name, and
// the refusal shows the line that matched.

/// The first signal of `list` (the built-in list for `None`) that a repository with these files matches.
fn find_files(files: &[(&str, String)], list: Option<&[String]>) -> Option<Found> {
    let signals = resolve(list).unwrap();
    let paths: Vec<String> = files.iter().map(|(p, _)| (*p).to_string()).collect();
    let mut read = |batch: &[&str]| -> Result<Vec<Vec<u8>>, Infallible> {
        Ok(batch
            .iter()
            .map(|p| {
                files
                    .iter()
                    .find(|(q, _)| q == p)
                    .map(|(_, c)| c.as_bytes().to_vec())
                    .unwrap()
            })
            .collect())
    };
    find_in(&signals, &paths, &mut read).unwrap()
}

/// What the built-in list finds in a repository whose only file is `.ham/test-command` with `text`.
fn test_command(text: &str) -> Option<Found> {
    find_files(&[(".ham/test-command", text.to_string())], None)
}

/// The line a found signal names, as the repo-gateway writes it (`Value::Null` when there is none).
fn line_of(found: &Found) -> serde_json::Value {
    serde_json::to_value(found).unwrap()["line"].clone()
}

#[test]
fn i1149_a_test_file_whose_name_holds_docker_is_no_container_command() {
    // The line of the issue: the tests read a Dockerfile as text and start no container.
    let issue = "uv run --frozen --no-sync python -m pytest -q tests/test_service_dockerfile.py\n";
    assert_eq!(test_command(issue), None);
    for line in [
        "pytest -q tests/docker/test_image.py",
        "pytest tests/test-docker.py",
        "python3 -m unittest tests.test_dockerfile",
        "go test ./internal/docker/...",
        "cat docker/Dockerfile",
        "# docker compose up -d is started by hand before these",
        "setup: pip install -r requirements-docker.txt",
    ] {
        assert_eq!(test_command(&format!("{line}\n")), None, "{line}");
    }
    // The command word is compared as written: `Docker` is no `docker`.
    assert_eq!(test_command("Docker run x\n"), None);
}

#[test]
fn i1149_a_container_command_of_the_test_command_is_found_with_its_line() {
    for (text, line) in [
        ("docker compose run tests\n", "docker compose run tests"),
        (
            "cargo test\n  docker run --rm app pytest  \n",
            "docker run --rm app pytest",
        ),
        ("docker build -t app .", "docker build -t app ."),
        (
            "setup: docker pull postgres:16\n",
            "setup: docker pull postgres:16",
        ),
        ("sudo docker run app", "sudo docker run app"),
        (
            "make up && docker exec app pytest",
            "make up && docker exec app pytest",
        ),
        (
            "bash -c \"docker compose up -d && pytest\"",
            "bash -c \"docker compose up -d && pytest\"",
        ),
        ("/usr/bin/docker run app", "/usr/bin/docker run app"),
        ("APP=1 docker run app", "APP=1 docker run app"),
        ("(cd svc; docker build .)", "(cd svc; docker build .)"),
        ("cd svc&&docker build .", "cd svc&&docker build ."),
        ("(docker compose up)", "(docker compose up)"),
        (
            "setup:docker pull postgres:16",
            "setup:docker pull postgres:16",
        ),
        // A word in single quotes and a command in backquotes count as a shell reads them; the shown line writes a backquote as an
        // apostrophe.
        (
            "sh -c 'docker compose up -d'",
            "sh -c 'docker compose up -d'",
        ),
        ("echo `docker ps -q`", "echo 'docker ps -q'"),
    ] {
        let found = test_command(text).unwrap_or_else(|| panic!("{text:?} runs docker"));
        assert_eq!(found.path, ".ham/test-command", "{text:?}");
        assert_eq!(found.signal, ".ham/test-command runs docker", "{text:?}");
        assert_eq!(line_of(&found), line, "{text:?}");
    }
    // A file with two matching lines names the first.
    let two = test_command("docker build -t app .\ndocker run app pytest\n").unwrap();
    assert_eq!(line_of(&two), "docker build -t app .");
    let compose = test_command("docker-compose up -d\n").unwrap();
    assert_eq!(compose.signal, ".ham/test-command runs docker-compose");
    assert_eq!(line_of(&compose), "docker-compose up -d");
}

#[test]
fn i1149_the_built_in_list_runs_docker_and_no_longer_holds_a_bare_docker_text() {
    assert!(DEFAULT_SIGNALS.contains(&".ham/test-command runs docker"));
    assert!(DEFAULT_SIGNALS.contains(&".ham/test-command runs docker-compose"));
    assert!(
        !DEFAULT_SIGNALS
            .iter()
            .any(|l| l.ends_with("contains docker"))
    );
}

#[test]
fn i1149_the_grammar_reads_runs_and_keeps_it_literal_inside_contains() {
    let one = parse_signal("  ci/test.sh ,  Makefile   runs   docker ").unwrap();
    assert_eq!(one.line(), "ci/test.sh, Makefile runs docker");
    assert_eq!(one.text(), Some("docker"));
    let literal = parse_signal("Makefile contains make runs x").unwrap();
    assert_eq!(literal.line(), "Makefile contains make runs x");
    assert_eq!(literal.text(), Some("make runs x"));
    for bad in [
        "Makefile runs",
        "Makefile runs   ",
        "Makefile runs two words",
        "runs docker",
    ] {
        assert!(parse_signal(bad).is_err(), "{bad:?} is not a signal");
    }
    assert_eq!(
        parse_setting("default; ci/test.sh runs podman").unwrap(),
        lines(&["default", "ci/test.sh runs podman"])
    );
    // A signal of the user's own reads its files the same way.
    let custom = lines(&["ci/test.sh runs podman"]);
    let files = [("ci/test.sh", "set -e\npodman run --rm app\n".to_string())];
    let found = find_files(&files, Some(&custom)).unwrap();
    assert_eq!(found.signal, "ci/test.sh runs podman");
    assert_eq!(line_of(&found), "podman run --rm app");
    let words = [("ci/test.sh", "echo podmanager\n".to_string())];
    assert_eq!(find_files(&words, Some(&custom)), None);
}

#[test]
fn i1149_a_contains_signal_names_its_line_and_a_name_signal_has_none() {
    let files = [(
        "pom.xml",
        "<project>\n  <artifactId>testcontainers-postgresql</artifactId>\n</project>\n".to_string(),
    )];
    let found = find_files(&files, None).unwrap();
    assert_eq!(found.signal, DEFAULT_SIGNALS[0]);
    assert_eq!(
        line_of(&found),
        "<artifactId>testcontainers-postgresql</artifactId>"
    );
    let compose = find_files(&[("compose.yaml", "services: {}\n".to_string())], None).unwrap();
    assert_eq!(line_of(&compose), serde_json::Value::Null);
    assert_eq!(
        serde_json::to_value(&compose).unwrap(),
        serde_json::json!({"signal": DEFAULT_SIGNALS[7], "path": "compose.yaml"})
    );
}

#[test]
fn i1149_the_line_is_redacted_cut_and_free_of_control_characters() {
    // A stand-in token, made at run time.
    let token = format!("ghp_{}", "A1b2".repeat(9));
    let found = test_command(&format!("docker login -u ci -p {token} registry.local\n")).unwrap();
    let line = line_of(&found).as_str().unwrap().to_string();
    assert!(!line.contains(&token), "{line}");
    assert!(line.contains("[redacted]"), "{line}");
    let long = format!("docker run app {}\n", "x".repeat(4_000));
    let cut = line_of(&test_command(&long).unwrap())
        .as_str()
        .unwrap()
        .to_string();
    assert!(cut.starts_with("docker run app x"), "{cut}");
    assert!(
        cut.chars().count() <= 121,
        "{} characters",
        cut.chars().count()
    );
    assert!(cut.ends_with('\u{2026}'), "{cut}");
    // A line of 200 characters keeps exactly its first 120, then the ellipsis.
    let line200 = format!("docker run app {}", "x".repeat(185));
    assert_eq!(line200.chars().count(), 200);
    let want: String = line200.chars().take(120).chain(['\u{2026}']).collect();
    assert_eq!(
        line_of(&test_command(&format!("{line200}\n")).unwrap()),
        want
    );
    let tab = line_of(&test_command("docker\trun\tapp\r\n").unwrap());
    assert_eq!(tab, "docker run app");
}

#[test]
fn i1149_the_refusal_shows_the_line_after_the_signal_and_the_note_does_not() {
    let found: Found = serde_json::from_value(serde_json::json!({
        "signal": ".ham/test-command runs docker",
        "path": ".ham/test-command",
        "line": "docker compose up -d it`s",
    }))
    .unwrap();
    let msg = instances_refusal(&found);
    let at = msg
        .find("`docker compose up -d it's`")
        .unwrap_or_else(|| panic!("{msg}"));
    assert!(
        at > msg.find("\".ham/test-command runs docker\"").unwrap(),
        "{msg}"
    );
    assert!(at < msg.find("cannot run containers").unwrap(), "{msg}");
    assert!(!msg.contains('\n'), "one line");
    let note = auto_note(&found);
    assert!(!note.contains("docker compose up"), "{note}");
    let by_name: Found = serde_json::from_value(
        serde_json::json!({"signal": "compose.yaml", "path": "compose.yaml"}),
    )
    .unwrap();
    assert!(!instances_refusal(&by_name).contains('`'));
}

// The refusal of an Instances run for a container signal is read on the start line: the shortest way out, --container-signals none for this
// run, comes first, and the message of a typical find (a Testcontainers dependency in a pom.xml, with its line) stays under 400 characters.
#[test]
fn the_refusal_puts_the_shortest_way_out_first_and_stays_under_400_characters() {
    let found = Found {
        signal: "pom.xml contains testcontainers".into(),
        path: "fixtures/containers/tcprobe/pom.xml".into(),
        line: Some("<artifactId>testcontainers</artifactId>".into()),
    };
    let msg = instances_refusal(&found);
    let chars = msg.chars().count();
    assert!(chars < 400, "{chars} characters: {msg}");
    let none = msg
        .find("--container-signals none")
        .unwrap_or_else(|| panic!("{msg}"));
    for other in ["--compute microvm", "auto", "run.container_signals"] {
        let at = msg.find(other).unwrap_or_else(|| panic!("{other}: {msg}"));
        assert!(none < at, "--container-signals none before {other}: {msg}");
    }
    assert!(msg.contains("fixtures/containers/tcprobe/pom.xml"), "{msg}");
    assert!(msg.contains("\"pom.xml contains testcontainers\""), "{msg}");
    assert!(
        msg.contains("`<artifactId>testcontainers</artifactId>`"),
        "{msg}"
    );
    assert!(!msg.contains('\n'), "one line");
}
