//! What the help of the three keys of the memory guard says. The guard is a thread of the worker in the session machine, so
//! the help of `run.memory_guard` names the worker as the one that watches. The help of the floor and the help of the interval say
//! what a lower floor and a longer interval trade: before the guard ends a command, the command can take the memory it fills in one
//! interval between two reads plus one look at the processes, and that has to fit under the floor. No help claims a measurement and
//! none names a number: the measurement on a stage ran a stand-in for the guard, and the numbers of the guard's own look stand in
//! the maintainers' pages. The table of settings in `README.md` carries the three texts.

use ham_core::settings::Key;

const GUARD_KEYS: [&str; 3] = [
    "run.memory_guard",
    "run.memory_guard_floor_mib",
    "run.memory_guard_every_ms",
];

fn help(key: &str) -> &'static str {
    Key::lookup(key)
        .expect("the registry knows the key")
        .row()
        .help
}

fn readme_row(key: &str) -> String {
    let readme = std::fs::read_to_string(
        std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../README.md"),
    )
    .expect("README.md at the root of the repository");
    readme
        .lines()
        .find(|l| l.starts_with(&format!("| `{key}` |")))
        .unwrap_or_else(|| panic!("README.md has no row of {key}"))
        .to_string()
}

#[test]
fn b1034_the_help_of_the_switch_says_that_the_worker_in_the_session_machine_watches() {
    let help = help("run.memory_guard");
    assert!(
        help.starts_with(
            "On, the worker in the session machine watches how much memory that machine has left"
        ),
        "{help}"
    );
    assert!(
        help.contains("Off, the worker does not watch memory"),
        "{help}"
    );
    assert!(
        !help.contains("service"),
        "the service does not watch: {help}"
    );
}

#[test]
fn b1034_the_help_of_the_floor_says_what_a_lower_floor_trades() {
    let help = help("run.memory_guard_floor_mib");
    assert!(
        help.starts_with(
            "The amount of available memory on the session machine, in MiB, below which the guard ends a command. A higher floor acts earlier and can end a command that would have fitted."
        ),
        "{help}"
    );
    assert!(
        help.contains(
            "The floor must hold what a command can take in one interval between two reads plus one look at the processes."
        ),
        "{help}"
    );
    assert!(
        help.ends_with(
            "With a lower floor, a command that fills memory fast can use up the memory before the guard ends it."
        ),
        "{help}"
    );
}

#[test]
fn b1034_the_help_of_the_interval_says_what_a_longer_interval_trades() {
    let help = help("run.memory_guard_every_ms");
    assert!(
        help.starts_with("The time in ms between two reads of the available memory."),
        "{help}"
    );
    assert!(
        help.contains("A longer interval lets a command take more memory between two reads."),
        "{help}"
    );
    assert!(
        help.ends_with(
            "What it takes in one interval plus one look at the processes must fit under the floor."
        ),
        "{help}"
    );
}

#[test]
fn b1034_no_help_of_the_guard_claims_a_measurement_or_names_a_number() {
    for key in GUARD_KEYS {
        let help = help(key);
        assert!(
            !help.to_lowercase().contains("measure"),
            "{key}: the measurement on a stage ran a stand-in for the guard: {help}"
        );
        assert!(
            !help.contains("ended a command"),
            "{key}: no measurement ran the guard itself: {help}"
        );
        assert!(
            !help.chars().any(|c| c.is_ascii_digit()),
            "{key}: the numbers of the look stand in the maintainers' pages: {help}"
        );
    }
}

#[test]
fn b1034_the_readme_carries_both_help_texts() {
    for key in ["run.memory_guard", "run.memory_guard_every_ms"] {
        let row = readme_row(key);
        assert!(row.contains(help(key)), "{row}");
    }
}

#[test]
fn b1034_the_readme_carries_the_help_of_the_floor_and_claims_no_measurement() {
    let row = readme_row("run.memory_guard_floor_mib");
    assert!(row.contains(help("run.memory_guard_floor_mib")), "{row}");
    for key in GUARD_KEYS {
        let row = readme_row(key);
        assert!(
            !row.to_lowercase().contains("measure"),
            "{key}: the measurement on a stage ran a stand-in for the guard: {row}"
        );
    }
}
