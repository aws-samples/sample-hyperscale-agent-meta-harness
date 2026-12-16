//! Issue 1269: with two backends a `--repo cc:<name>` start that names no backend goes to the one backend whose allowlist holds the repository
//! and says so on standard error; two holders are refused before any start, naming both; none sends the start to `default_backend` as before;
//! `--backend` overrides and reads nothing. A stage that refuses the repository (422 `repo-not-allowed`) gets a hint on standard error that
//! names the backend that holds it, and standard output keeps its bytes. Zip-only starts, `--new-repo` and a client with one backend read no
//! allowlist. The compiled `ham` runs against two loopback stand-in stages (`stages`), with `work` as `default_backend`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::stages;

use stages::{Spec, Stage, closed_port, ham, home, one, serve, two};

const DEMO: &str = "cc:hamh-e2e-demo";
const NEW_ON_WORK: &str = "01M9H00000000000000000W200";
const NEW_ON_SPARE: &str = "01M9H00000000000000000S200";
const ON_WORK: &str = "01M9H00000000000000000W201";

/// The two stages: `work` (the default) holds the run `ON_WORK`; each allowlist holds the names given.
async fn world(
    work_repos: Vec<&'static str>,
    spare_repos: Vec<&'static str>,
) -> (Stage, Stage, std::path::PathBuf) {
    let work = serve(Spec {
        runs: vec![ON_WORK],
        repos: work_repos,
        started: NEW_ON_WORK,
    })
    .await;
    let spare = serve(Spec {
        runs: vec![],
        repos: spare_repos,
        started: NEW_ON_SPARE,
    })
    .await;
    let h = home("i1269", &two(&work.endpoint, &spare.endpoint));
    (work, spare, h)
}

fn start(target: &[&str], extra: &[&str]) -> Vec<String> {
    let mut v: Vec<String> = vec!["add a test".into()];
    v.extend(target.iter().map(ToString::to_string));
    v.extend(
        ["--direct", "--no-rules", "--no-follow"]
            .iter()
            .map(ToString::to_string),
    );
    v.extend(extra.iter().map(ToString::to_string));
    v
}

fn refs(v: &[String]) -> Vec<&str> {
    v.iter().map(String::as_str).collect()
}

fn chosen(alias: &str) -> String {
    format!(
        "ham: {DEMO} is on the allowlist of backend {alias}, so the run starts there; --backend <alias> starts it elsewhere"
    )
}

fn hint(alias: &str) -> String {
    format!(
        "ham: {DEMO} is on the allowlist of backend {alias}; start the run there with --backend {alias}"
    )
}

const REFUSED: &str = "blocked: cc:hamh-e2e-demo is not on the allowlist of this stage; an operator allows it with `ham-admin repos allow cc:hamh-e2e-demo`\n";

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1269_a_cc_start_goes_to_the_one_backend_whose_allowlist_holds_it() {
    let (work, spare, h) = world(vec![], vec!["hamh-e2e-demo"]).await;
    let r = ham(&h, &refs(&start(&["--repo", DEMO], &[]))).await;
    assert_eq!(r.code, 10, "{}{}", r.out, r.err);
    assert_eq!(r.out, format!("started run {NEW_ON_SPARE}\n"));
    assert!(
        r.err.starts_with(&format!("{}\n", chosen("spare"))),
        "{}",
        r.err
    );
    assert_eq!((work.starts(), spare.starts()), (0, 1));
    assert_eq!((work.repo_reads(), spare.repo_reads()), (1, 1));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1269_a_cc_start_whose_repository_two_backends_hold_is_refused_naming_both() {
    let (work, spare, h) = world(vec!["hamh-e2e-demo"], vec!["hamh-e2e-demo"]).await;
    let r = ham(&h, &refs(&start(&["--repo", DEMO], &[]))).await;
    assert_eq!(r.code, 1, "{}{}", r.out, r.err);
    assert_eq!(
        r.err,
        "ham: cc:hamh-e2e-demo is on the allowlist of backends work and spare; name the one to start on with --backend <alias>\n"
    );
    assert!(r.out.is_empty(), "{}", r.out);
    assert_eq!(work.starts() + spare.starts(), 0);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1269_a_named_backend_overrides_and_its_422_names_the_holder_with_stdout_unchanged() {
    let (work, spare, h) = world(vec![], vec!["hamh-e2e-demo"]).await;
    let r = ham(&h, &refs(&start(&["--repo", DEMO], &["--backend", "work"]))).await;
    assert_eq!(r.code, 12, "{}{}", r.out, r.err);
    assert_eq!(r.out, REFUSED);
    assert!(r.err.contains(&format!("{}\n", hint("spare"))), "{}", r.err);
    assert_eq!((work.starts(), spare.starts()), (1, 0));
    // The override reads no allowlist before the start; only the hint reads the other backend's.
    assert_eq!((work.repo_reads(), spare.repo_reads()), (0, 1));
    let j = ham(
        &h,
        &refs(&start(&["--repo", DEMO], &["--backend", "work", "--json"])),
    )
    .await;
    assert_eq!(j.code, 12, "{}{}", j.out, j.err);
    let v: serde_json::Value = serde_json::from_str(j.out.trim()).unwrap();
    assert_eq!(v["code"], "repo-not-allowed", "{v}");
    assert!(j.err.contains(&hint("spare")), "{}", j.err);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1269_one_backend_prints_the_same_refusal_and_no_hint() {
    let only = serve(Spec {
        runs: vec![],
        repos: vec![],
        started: NEW_ON_WORK,
    })
    .await;
    let h = home("i1269-one", &one(&only.endpoint));
    let r = ham(&h, &refs(&start(&["--repo", DEMO], &[]))).await;
    assert_eq!(r.code, 12, "{}{}", r.out, r.err);
    assert_eq!(r.out, REFUSED);
    assert!(!r.err.contains("allowlist of backend"), "{}", r.err);
    assert_eq!(only.repo_reads(), 0, "{:?}", only.calls());
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1269_a_backend_that_cannot_be_read_is_named_and_the_one_holder_still_wins() {
    let spare = serve(Spec {
        runs: vec![],
        repos: vec!["hamh-e2e-demo"],
        started: NEW_ON_SPARE,
    })
    .await;
    let down = closed_port().await;
    let h = home("i1269-down", &two(&down, &spare.endpoint));
    let r = ham(&h, &refs(&start(&["--repo", DEMO], &[]))).await;
    assert_eq!(r.code, 10, "{}{}", r.out, r.err);
    assert_eq!(spare.starts(), 1);
    assert!(
        r.err.contains("ham: work: allowlist not read: "),
        "{}",
        r.err
    );
    assert!(r.err.contains(&chosen("spare")), "{}", r.err);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1269_the_check_of_a_cc_start_asks_the_backend_that_holds_it_and_a_refused_check_names_the_holder()
 {
    let (work, spare, h) = world(vec![], vec!["hamh-e2e-demo"]).await;
    let r = ham(&h, &refs(&start(&["--repo", DEMO], &["--check"]))).await;
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    assert_eq!((work.checks(), spare.checks()), (0, 1));
    assert!(
        r.out.starts_with("cc:hamh-e2e-demo: admissible\n"),
        "{}",
        r.out
    );
    // Aimed at `work` by name: the check is refused there, its lines stay as they are and the hint names `spare`.
    let r = ham(
        &h,
        &refs(&start(&["--repo", DEMO], &["--check", "--backend", "work"])),
    )
    .await;
    assert_eq!(r.code, 1, "{}{}", r.out, r.err);
    assert!(
        r.out.starts_with("cc:hamh-e2e-demo: refused\n"),
        "{}",
        r.out
    );
    assert!(r.err.contains(&hint("spare")), "{}", r.err);
    assert_eq!(work.checks(), 1);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1269_a_held_cc_start_follows_its_run_not_the_allowlist() {
    // The run it waits for is on `spare`, not the default, and only `work` holds the repository: the allowlist would choose `work` and the
    // default is `work`; the run's backend wins and no allowlist is read.
    let work = serve(Spec {
        runs: vec![],
        repos: vec!["hamh-e2e-demo"],
        started: NEW_ON_WORK,
    })
    .await;
    let spare = serve(Spec {
        runs: vec![ON_WORK],
        repos: vec!["hamh-e2e-demo"],
        started: NEW_ON_SPARE,
    })
    .await;
    let h = home("i1269-held", &two(&work.endpoint, &spare.endpoint));
    let r = ham(&h, &refs(&start(&["--repo", DEMO], &["--after", ON_WORK]))).await;
    assert_eq!(r.code, 10, "{}{}", r.out, r.err);
    assert_eq!((work.starts(), spare.starts()), (0, 1));
    assert_eq!(work.repo_reads() + spare.repo_reads(), 0);
}

/// Guard, green on the base too: a repository no backend holds starts on `default_backend` with no extra line.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1269_guard_a_repository_no_backend_holds_starts_on_the_default_backend() {
    let (work, spare, h) = world(vec![], vec![]).await;
    let r = ham(&h, &refs(&start(&["--repo", DEMO], &[]))).await;
    assert_eq!(r.code, 12, "{}{}", r.out, r.err);
    assert_eq!(r.out, REFUSED);
    assert!(!r.err.contains("allowlist"), "{}", r.err);
    assert_eq!((work.starts(), spare.starts()), (1, 0));
}

/// Guard, green on the base too: a zip-only start and a `--new-repo` start read no allowlist and start on `default_backend`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1269_guard_zip_only_and_new_repo_starts_read_no_allowlist() {
    let (work, spare, h) = world(vec![], vec!["hamh-e2e-demo"]).await;
    let r = ham(&h, &refs(&start(&["--s3-only"], &[]))).await;
    assert_eq!(r.code, 10, "{}{}", r.out, r.err);
    let r = ham(&h, &refs(&start(&["--new-repo", "cc:hamh-e2e-fresh"], &[]))).await;
    assert_eq!(r.code, 10, "{}{}", r.out, r.err);
    assert_eq!((work.starts(), spare.starts()), (2, 0));
    assert_eq!(work.repo_reads() + spare.repo_reads(), 0);
}

/// Review of issue 1269: a start marked as customer content that its repository places on a backend not declared safe is refused, as it is
/// when that backend is named; the check of the backend `default_backend` names is not enough.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1269_a_customer_content_start_placed_on_a_backend_not_declared_safe_is_refused() {
    let work = serve(Spec {
        runs: vec![],
        repos: vec![],
        started: NEW_ON_WORK,
    })
    .await;
    let spare = serve(Spec {
        runs: vec![],
        repos: vec!["hamh-e2e-demo"],
        started: NEW_ON_SPARE,
    })
    .await;
    let config = two(&work.endpoint, &spare.endpoint).replacen(
        "alias = \"work\"\n",
        "alias = \"work\"\ncustomerContent = true\n",
        1,
    );
    let h = home("i1269-cc", &config);
    let r = ham(
        &h,
        &refs(&start(&["--repo", DEMO], &["--customer-content"])),
    )
    .await;
    assert_eq!(r.code, 1, "{}{}", r.out, r.err);
    assert!(
        r.err
            .contains("backend spare is not declared safe for customer content"),
        "{}",
        r.err
    );
    assert_eq!(work.starts() + spare.starts(), 0);
}

/// Issue 1357: a start refused only for a `--read` repository names no holder of the run's own target. `work` holds the target and not
/// the read repository, `spare` holds the target; a start aimed at `work` is refused for the read alone, so a hint that names `spare` for
/// the target would point at a backend that need not hold the read. The same holds for the check of that start.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1357_a_start_refused_only_for_a_read_names_no_holder_of_the_target() {
    const NOTES: &str = "cc:hamh-e2e-notes";
    let (work, spare, h) = world(vec!["hamh-e2e-demo"], vec!["hamh-e2e-demo"]).await;
    for extra in [
        &["--backend", "work"][..],
        &["--backend", "work", "--check"][..],
    ] {
        let mut more: Vec<&str> = vec!["--read", NOTES];
        more.extend_from_slice(extra);
        let r = ham(&h, &refs(&start(&["--repo", DEMO], &more))).await;
        assert_ne!(r.code, 0, "{extra:?}: {}{}", r.out, r.err);
        assert!(
            r.out.contains(&format!(
                "refused for --read: {NOTES} is not on the allowlist"
            )),
            "{extra:?}: {}{}",
            r.out,
            r.err
        );
        assert!(
            !r.err.contains("is on the allowlist of backend"),
            "TRIGGER PRESENT: {extra:?}: a refusal of the read alone names a holder of the target: {}",
            r.err
        );
    }
    assert_eq!(work.starts(), 1);
    assert_eq!(spare.starts() + spare.checks(), 0);
}
