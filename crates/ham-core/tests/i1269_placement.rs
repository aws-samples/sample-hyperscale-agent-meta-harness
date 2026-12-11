//! Issue 1269: the pure rule that places a `--repo cc:<name>` start that names no backend, from what each backend's allowlist read said: the one
//! backend that holds the repository, a refusal that names every holder when two do, and no choice when none does (the start then goes where it
//! went before). One holder wins even when another backend could not be read; each backend not read gets one line.

use ham_core::backends::{AllowRead, Placement, place_by_allowlist};

fn read(alias: &str, r: AllowRead) -> (String, AllowRead) {
    (alias.to_string(), r)
}

fn not_read(why: &str) -> AllowRead {
    AllowRead::NotRead(why.to_string())
}

#[test]
fn i1269_one_holder_is_the_placement_and_its_line_names_it() {
    let p = place_by_allowlist(&[
        read("work", AllowRead::Lacks),
        read("spare", AllowRead::Holds),
    ]);
    assert_eq!(p, Placement::One("spare".to_string()));
    assert_eq!(
        p.chosen_line("cc:hamh-e2e-demo").as_deref(),
        Some(
            "ham: cc:hamh-e2e-demo is on the allowlist of backend spare, so the run starts there; --backend <alias> starts it elsewhere"
        )
    );
    assert_eq!(p.refusal("cc:hamh-e2e-demo"), None);
}

#[test]
fn i1269_two_holders_are_refused_naming_both() {
    let p = place_by_allowlist(&[
        read("work", AllowRead::Holds),
        read("spare", AllowRead::Holds),
    ]);
    assert_eq!(
        p,
        Placement::Several(vec!["work".to_string(), "spare".to_string()])
    );
    assert_eq!(
        p.refusal("cc:hamh-e2e-demo").as_deref(),
        Some(
            "cc:hamh-e2e-demo is on the allowlist of backends work and spare; name the one to start on with --backend <alias>"
        )
    );
    assert_eq!(p.chosen_line("cc:hamh-e2e-demo"), None);
}

#[test]
fn i1269_no_holder_makes_no_choice() {
    let p = place_by_allowlist(&[
        read("work", AllowRead::Lacks),
        read("spare", AllowRead::Lacks),
    ]);
    assert_eq!(p, Placement::None);
    assert_eq!(p.chosen_line("cc:hamh-e2e-demo"), None);
    assert_eq!(p.refusal("cc:hamh-e2e-demo"), None);
}

#[test]
fn i1269_one_holder_wins_when_another_backend_was_not_read() {
    let reads = [
        read("work", not_read("not reachable")),
        read("spare", AllowRead::Holds),
    ];
    assert_eq!(
        place_by_allowlist(&reads),
        Placement::One("spare".to_string())
    );
    assert_eq!(
        ham_core::backends::not_read_lines(&reads),
        ["ham: work: allowlist not read: not reachable"]
    );
}

#[test]
fn i1269_no_holder_with_a_backend_not_read_makes_no_choice_and_says_which() {
    let reads = [
        read("work", AllowRead::Lacks),
        read("spare", not_read("did not answer in time")),
    ];
    assert_eq!(place_by_allowlist(&reads), Placement::None);
    assert_eq!(
        ham_core::backends::not_read_lines(&reads),
        ["ham: spare: allowlist not read: did not answer in time"]
    );
}

#[test]
fn i1269_three_holders_name_each_and_the_hint_names_each_holder() {
    let reads = [
        read("work", AllowRead::Holds),
        read("spare", AllowRead::Holds),
        read("lab", AllowRead::Holds),
    ];
    let p = place_by_allowlist(&reads);
    assert_eq!(
        p.refusal("cc:hamh-e2e-demo").as_deref(),
        Some(
            "cc:hamh-e2e-demo is on the allowlist of backends work, spare and lab; name the one to start on with --backend <alias>"
        )
    );
    assert_eq!(
        ham_core::backends::holder_hint("cc:hamh-e2e-demo", "lab"),
        "ham: cc:hamh-e2e-demo is on the allowlist of backend lab; start the run there with --backend lab"
    );
}
