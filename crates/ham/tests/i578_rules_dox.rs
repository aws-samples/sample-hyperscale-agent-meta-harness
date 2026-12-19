//! Issue 578: `ham rules init` installs the DOX starter that the setting `run.dox` names as `references/dox-root.md` of the skill
//! `lifecycle-delivery`: `on` (the default) the pack's starter byte for byte, `off` a starter whose first line is `DOX off` (the harness then
//! writes no DOX starter before the first prompt), `hard` the pack's starter with a `## Verification` section that names the shipped lint
//! `scripts/dox_lint.py`. A starter that holds exactly the text of another value of this pack is replaced and the output says so; a starter the
//! user edited is kept. The real `ham` binary in a temp HOME; no network and no AWS credentials.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::chat_support;

use chat_support::{Clock, press};
use crossterm::event::KeyCode;
use ham::tui::settings::{self, Job, Op};
use ham::tui::{App, DirectSettings, Effect, Msg, Screen};
use ham_core::pack;
use ham_core::settings::{Key, ROWS};
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use std::path::PathBuf;
use std::process::{Command, Output};
use std::sync::atomic::{AtomicU64, Ordering};

/// The pack's starter: the text of `on`.
const ON: &str = include_str!(
    "../../../lifecycle/pack/.agents/skills/lifecycle-delivery/references/dox-root.md"
);
const STARTER: &str = "lifecycle-delivery/references/dox-root.md";
const LINT: &str = "lifecycle-delivery/references/dox_lint.py";

struct Home {
    root: PathBuf,
}

impl Home {
    fn new(label: &str) -> Home {
        static N: AtomicU64 = AtomicU64::new(0);
        let root = loop {
            let candidate = std::env::temp_dir().join(format!(
                "ham-i578-{label}-{}-{}-{}",
                std::process::id(),
                std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_nanos()),
                N.fetch_add(1, Ordering::SeqCst)
            ));
            match std::fs::create_dir(&candidate) {
                Ok(()) => break candidate,
                Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => {}
                Err(e) => panic!("{}: {e}", candidate.display()),
            }
        };
        Home { root }
    }
    fn skills(&self) -> PathBuf {
        self.root.join(".config/ham/skills")
    }
    fn starter(&self) -> PathBuf {
        self.skills().join(STARTER)
    }
    fn config(&self) -> PathBuf {
        self.root.join(".config/ham/config.toml")
    }
    fn write_config(&self, text: &str) {
        std::fs::create_dir_all(self.config().parent().unwrap()).unwrap();
        std::fs::write(self.config(), text).unwrap();
    }
    fn set(&self, word: &str) {
        let o = self.run(&["config", "set", "run.dox", word]);
        assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
    }
    fn run(&self, args: &[&str]) -> Output {
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_ham"));
        cmd.env_clear();
        for (k, v) in std::env::vars() {
            if k.starts_with("LLVM_") || k.starts_with("CARGO_LLVM_COV") {
                cmd.env(k, v);
            }
        }
        cmd.args(args)
            .env("PATH", std::env::var("PATH").unwrap_or_default())
            .env("HOME", &self.root)
            .env("TMPDIR", &self.root);
        cmd.stdin(std::process::Stdio::null()).output().unwrap()
    }
    fn init(&self) -> String {
        let o = self.run(&["rules", "init"]);
        assert_eq!(code(&o), 0, "{}{}", out(&o), err(&o));
        out(&o)
    }
    fn installed(&self) -> String {
        std::fs::read_to_string(self.starter()).unwrap()
    }
}

fn out(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}
fn err(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}
fn code(o: &Output) -> i32 {
    o.status.code().unwrap()
}

/// The `## Verification` section of a starter: from its heading up to the next heading.
fn verification(text: &str) -> Option<String> {
    let at = text.find("\n## Verification\n")? + 1;
    let rest = &text[at..];
    let end = rest[1..].find("\n#").map_or(rest.len(), |i| i + 2);
    Some(rest[..end].to_string())
}

/// The hard text: the pack's starter with a Verification section before its index, everything else unchanged.
fn assert_hard(text: &str) {
    let section = verification(text).unwrap_or_else(|| panic!("no Verification section:\n{text}"));
    assert!(
        section.contains("`python3 scripts/dox_lint.py`"),
        "{section}"
    );
    assert!(section.contains("DOX PASS"), "{section}");
    assert!(section.contains("references/dox_lint.py"), "{section}");
    let index = ON.rfind("\n## Child DOX Index\n").unwrap();
    assert!(
        text.starts_with(&ON[..=index]),
        "everything above the index is the pack's starter"
    );
    assert!(
        text.ends_with(&ON[index + 1..]),
        "the index is the pack's starter"
    );
    assert_eq!(
        text.len(),
        ON.len() + section.len(),
        "nothing else is added"
    );
}

#[test]
fn i578_with_no_setting_rules_init_installs_todays_starter_and_names_the_setting() {
    let h = Home::new("default");
    let text = h.init();
    assert_eq!(h.installed(), ON, "on is the pack's starter byte for byte");
    assert!(
        text.contains("dox on (run.dox)"),
        "the output names the value: {text}"
    );
    assert!(
        text.contains("ham config set run.dox off|on|hard, then ham rules init"),
        "{text}"
    );
    assert!(
        !h.skills().join(LINT).exists(),
        "the default install is today's: the shipped lint travels only with hard"
    );
}

#[test]
fn i578_each_value_in_the_file_installs_its_starter() {
    for word in ["off", "on", "hard"] {
        let h = Home::new(word);
        h.write_config(&format!("configVersion = 1\n\n[run]\ndox = \"{word}\"\n"));
        let text = h.init();
        assert!(text.contains(&format!("dox {word} (run.dox)")), "{text}");
        let installed = h.installed();
        match word {
            "off" => {
                assert_eq!(installed.lines().next(), Some("DOX off"), "{installed}");
                assert!(!installed.contains("# DOX framework"), "{installed}");
            }
            "on" => assert_eq!(installed, ON),
            _ => assert_hard(&installed),
        }
        let lint = h.skills().join(LINT);
        if word == "hard" {
            assert_eq!(
                std::fs::read_to_string(&lint).unwrap(),
                pack::FILES
                    .iter()
                    .find(|f| f.path == format!(".agents/skills/{LINT}"))
                    .unwrap()
                    .content,
                "hard installs the shipped lint beside the starter"
            );
        } else {
            assert!(!lint.exists(), "{word} installs no lint");
        }
    }
}

#[test]
fn i578_a_change_of_value_replaces_an_unedited_starter_and_says_so() {
    let h = Home::new("switch");
    h.init();
    assert_eq!(h.installed(), ON);
    let mut before = "on";
    for word in ["hard", "off", "on", "hard"] {
        h.set(word);
        let text = h.init();
        let want = format!(
            "updated {STARTER} (was pack {}, dox {before}; not edited by you)",
            pack::version()
        );
        assert!(
            text.lines().any(|l| l == want),
            "{before} to {word}: no line {want:?} in {text}"
        );
        before = word;
    }
    assert_hard(&h.installed());
    // The same value again changes nothing.
    let text = h.init();
    assert!(!text.contains("updated lifecycle-delivery"), "{text}");
    assert_hard(&h.installed());
}

#[test]
fn i578_an_edited_starter_is_kept_whatever_the_value() {
    let h = Home::new("edited");
    h.init();
    let mine = format!("{ON}\nMy own line.\n");
    std::fs::write(h.starter(), &mine).unwrap();
    for word in ["hard", "off", "on"] {
        h.set(word);
        let text = h.init();
        let want = format!("kept {STARTER} (edited by you; not changed)");
        assert!(text.lines().any(|l| l == want), "{word}: {text}");
        assert_eq!(h.installed(), mine, "{word}");
    }
}

#[test]
fn i578_a_bad_value_stops_the_install_and_config_set_refuses_it() {
    let h = Home::new("bad");
    h.write_config("configVersion = 1\n\n[run]\ndox = \"strict\"\n");
    let o = h.run(&["rules", "init"]);
    assert_ne!(code(&o), 0, "{}{}", out(&o), err(&o));
    let e = err(&o);
    assert!(e.contains("run.dox"), "the refusal names the key: {e}");
    assert!(
        e.contains("off, on or hard"),
        "the refusal names the three values: {e}"
    );
    assert!(!h.skills().exists(), "nothing is written");
    let h = Home::new("bad-set");
    let o = h.run(&["config", "set", "run.dox", "strict"]);
    assert_ne!(code(&o), 0, "{}{}", out(&o), err(&o));
    assert!(err(&o).contains("off, on or hard"), "{}", err(&o));
    h.set("hard");
    let o = h.run(&["config", "get", "run.dox"]);
    assert_eq!(out(&o).trim(), "hard", "{}{}", out(&o), err(&o));
}

// ---- the Settings screen ----------------------------------------------------------------------------------------------------------

fn screen(app: &App) -> String {
    let rows = u16::try_from(ROWS.len() + 20).unwrap();
    let mut t = Terminal::new(TestBackend::new(120, rows)).unwrap();
    t.draw(|f| app.draw(f)).unwrap();
    let buf = t.backend().buffer().clone();
    let mut text = String::new();
    for y in 0..rows {
        for x in 0..120 {
            text.push_str(buf[(x, y)].symbol());
        }
        text.push('\n');
    }
    text
}

fn row_of(app: &App, label: &str) -> String {
    screen(app)
        .lines()
        .find(|l| l.trim_start_matches([' ', '▶']).starts_with(label))
        .unwrap_or_else(|| panic!("no row {label}:\n{}", screen(app)))
        .to_string()
}

fn feed(app: &mut App, env: &dyn Fn(&str) -> Option<String>, effects: Vec<Effect>) {
    for e in effects {
        if let Effect::Settings(job) = e {
            let done = settings::perform(env, job);
            app.update(Msg::Settings(done));
        }
    }
}

#[test]
fn i578_the_settings_row_steps_on_hard_off_on_and_writes_the_word_under_run() {
    let key = Key::lookup("run.dox").expect("the registry has a row for run.dox");
    let h = Home::new("screen");
    let cfg = h.root.join("cfg/ham");
    std::fs::create_dir_all(&cfg).unwrap();
    std::fs::write(
        cfg.join("config.toml"),
        "configVersion = 1\n\n[run]\ngoal = false\n",
    )
    .unwrap();
    let folder = h.root.join("cfg").display().to_string();
    let env = move |k: &str| (k == "XDG_CONFIG_HOME").then(|| folder.clone());
    let mut app = App::new_direct("n".into(), None, DirectSettings::default());
    app.set_now(1_792_000_000);
    let mut clock = Clock::new();
    clock.after(5_000);
    let effects = press(&mut app, &mut clock, KeyCode::Char('s'), 100);
    assert_eq!(effects, vec![Effect::Settings(Job::Load)]);
    feed(&mut app, &env, effects);
    assert_eq!(app.screen(), Screen::Settings);
    let row = row_of(&app, "DOX starter");
    assert!(row.contains("on") && row.contains("default"), "{row}");
    press(&mut app, &mut clock, KeyCode::Home, 400);
    let mut found = false;
    for _ in 0..(ROWS.len() + 8) {
        let text = screen(&app);
        if text
            .lines()
            .any(|l| l.contains('▶') && l.contains("DOX starter"))
        {
            found = true;
            break;
        }
        press(&mut app, &mut clock, KeyCode::Down, 400);
    }
    assert!(found, "the mark reaches the row:\n{}", screen(&app));
    for word in ["hard", "off", "on"] {
        let effects = press(&mut app, &mut clock, KeyCode::Enter, 400);
        let want = vec![Effect::Settings(Job::Apply {
            key,
            op: Op::Set(word.to_string()),
        })];
        assert_eq!(effects, want, "next is {word}");
        feed(&mut app, &env, effects);
        let row = row_of(&app, "DOX starter");
        assert!(row.contains(word) && row.contains("file"), "{row}");
    }
    let text = std::fs::read_to_string(cfg.join("config.toml")).unwrap();
    assert!(
        text.contains("[run]") && text.contains("dox = \"on\"\n"),
        "{text}"
    );
}
