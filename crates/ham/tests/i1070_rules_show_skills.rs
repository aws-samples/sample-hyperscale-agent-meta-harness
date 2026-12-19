//! Issue 1070: `ham rules show --skills <dir>` lists the skills of that folder with their hashes, as a run started with the same option
//! sends them; `--no-skills` and `--no-rules` show that none are sent. The preview reads the options as the start line does.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

use ham_core::pack;
use harness_protocol::direct::skill_sha256;
use home::{ham, home, text};
use serde_json::Value;
use support::Fake;

/// A home with the default rules and the lifecycle pack's eight skills in its own skills folder.
async fn home_with_skills(fake: &Fake, label: &str) -> home::Home {
    let h = home(fake, label);
    let o = ham(&h, &["rules", "init", "--pack", "lifecycle", "--skills"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    h
}

/// A row of the skill list: two spaces, the skill's name, two spaces and its file count.
fn lists_a_skill(shown: &str) -> bool {
    shown
        .lines()
        .any(|l| l.starts_with("  lifecycle-") && l.contains(" files  "))
}

fn json_of(o: &std::process::Output) -> Value {
    serde_json::from_str(&text(&o.stdout)).unwrap_or_else(|e| panic!("{e}: {}", text(&o.stdout)))
}

#[tokio::test]
async fn i1070_rules_show_lists_the_skills_of_the_folder_named_with_skills() {
    let fake = Fake::start().await;
    let named_home = home_with_skills(&fake, "i1070-pack").await;
    let named = named_home.config.join("ham/skills");
    // Another home with rules and no skills folder of its own.
    let h = home(&fake, "i1070-show");
    let o = ham(&h, &["rules", "init", "--pack", "none"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let dir = named.to_str().unwrap();
    let o = ham(&h, &["rules", "show", "--skills", dir]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let shown = text(&o.stdout);
    assert!(shown.contains(&format!("skills: {dir}")), "{shown}");
    for s in pack::skills() {
        assert!(
            shown.contains(&s.name) && shown.contains(&skill_sha256(&s)),
            "{}: {shown}",
            s.name
        );
    }
    let j = json_of(&ham(&h, &["rules", "show", "--skills", dir, "--json"]).await);
    assert_eq!(j["skillsDir"], dir);
    assert_eq!(j["skills"].as_array().unwrap().len(), pack::skills().len());
}

#[tokio::test]
async fn i1070_rules_show_with_no_skills_shows_that_none_are_sent() {
    let fake = Fake::start().await;
    let h = home_with_skills(&fake, "i1070-no-skills").await;
    let o = ham(&h, &["rules", "show", "--no-skills"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let shown = text(&o.stdout);
    assert!(
        shown.contains("skills: none (--no-skills: no skills are sent)"),
        "{shown}"
    );
    assert!(!lists_a_skill(&shown), "{shown}");
    let j = json_of(&ham(&h, &["rules", "show", "--no-skills", "--json"]).await);
    assert!(j["skillsDir"].is_null(), "{j}");
    assert_eq!(j["skills"].as_array().unwrap().len(), 0);
    assert!(
        !j["rules"].as_array().unwrap().is_empty(),
        "the rules are still sent: {j}"
    );
}

#[tokio::test]
async fn i1070_rules_show_with_no_rules_shows_no_rule_and_no_skill() {
    let fake = Fake::start().await;
    let h = home_with_skills(&fake, "i1070-no-rules").await;
    let o = ham(&h, &["rules", "show", "--no-rules"]).await;
    assert_eq!(o.status.code(), Some(0), "{}", text(&o.stderr));
    let shown = text(&o.stdout);
    assert!(
        shown.contains("rules: none (--no-rules: no rule file and no skill is sent)"),
        "{shown}"
    );
    assert!(
        shown.contains("skills: none (--no-rules: no rule file and no skill is sent)"),
        "{shown}"
    );
    assert!(!lists_a_skill(&shown), "{shown}");
    let j = json_of(&ham(&h, &["rules", "show", "--no-rules", "--json"]).await);
    assert!(j["rulesDir"].is_null(), "{j}");
    assert_eq!(j["rules"].as_array().unwrap().len(), 0);
    assert_eq!(j["skills"].as_array().unwrap().len(), 0);
}
