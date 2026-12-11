//! Review of run D1268 (issue 1269): a `--repo cc:<name>` start or check that names no backend and follows no run is placed by the allowlists
//! before a default backend is required and before the customer-content check, and that check judges the backend the start goes to. With no
//! `defaultBackend`, the one backend that holds the repository takes the start; none refuses it with the no-backend-chosen sentence after the
//! reads. A refused check prints the holder hint when a reason is the stage's allowlist or its rule of repository names, as a refused start does. The compiled `ham` runs against two loopback
//! stand-in stages (`stages`), `work` and `spare`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::stages;

use stages::{Spec, Stage, ham, home, serve, two};

const DEMO: &str = "cc:hamh-e2e-demo";
const NEW_ON_WORK: &str = "01M9H00000000000000000W300";
const NEW_ON_SPARE: &str = "01M9H00000000000000000S300";

const NONE_CHOSEN: &str = "ham: there are 2 backends (work, spare) and none is chosen: name one with --backend <alias>, or set default_backend in config.toml\n";

/// The two stages with the allowlists given, and the config of [`two`] changed by `edit`.
async fn world(
    label: &str,
    work_repos: Vec<&'static str>,
    spare_repos: Vec<&'static str>,
    edit: impl Fn(String) -> String,
) -> (Stage, Stage, std::path::PathBuf) {
    let work = serve(Spec {
        runs: vec![],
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
    let h = home(label, &edit(two(&work.endpoint, &spare.endpoint)));
    (work, spare, h)
}

/// The config without `defaultBackend`.
fn no_default(config: String) -> String {
    config.replacen("defaultBackend = \"work\"\n", "", 1)
}

/// The config with the backend `alias` declared safe for customer content.
fn safe(alias: &str) -> impl Fn(String) -> String + '_ {
    move |config: String| {
        config.replacen(
            &format!("alias = \"{alias}\"\n"),
            &format!("alias = \"{alias}\"\ncustomerContent = true\n"),
            1,
        )
    }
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

fn chosen(repo: &str, alias: &str) -> String {
    format!(
        "ham: {repo} is on the allowlist of backend {alias}, so the run starts there; --backend <alias> starts it elsewhere\n"
    )
}

fn hint(repo: &str, alias: &str) -> String {
    format!(
        "ham: {repo} is on the allowlist of backend {alias}; start the run there with --backend {alias}"
    )
}

/// (a) No `defaultBackend` and the repository on one backend: the start, and its check, go to that backend with the line that says so.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1268fix_a_cc_start_with_no_default_backend_goes_to_the_one_holder() {
    let (work, spare, h) = world("fix-a", vec![], vec!["hamh-e2e-demo"], no_default).await;
    let r = ham(&h, &refs(&start(&["--repo", DEMO], &[]))).await;
    assert_eq!(r.code, 10, "{}{}", r.out, r.err);
    assert_eq!(r.out, format!("started run {NEW_ON_SPARE}\n"));
    assert!(r.err.starts_with(&chosen(DEMO, "spare")), "{}", r.err);
    assert_eq!((work.starts(), spare.starts()), (0, 1));
    assert_eq!((work.repo_reads(), spare.repo_reads()), (1, 1));
    let r = ham(&h, &refs(&start(&["--repo", DEMO], &["--check"]))).await;
    assert_eq!(r.code, 0, "{}{}", r.out, r.err);
    assert!(
        r.out.starts_with("cc:hamh-e2e-demo: admissible\n"),
        "{}",
        r.out
    );
    assert_eq!((work.checks(), spare.checks()), (0, 1));
}

/// (b) No `defaultBackend` and the repository on no backend: the allowlists are read, then the start is refused with the sentence that names
/// both aliases, and nothing is started.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1268fix_b_a_cc_start_no_backend_holds_and_no_default_is_refused_naming_both() {
    let (work, spare, h) = world("fix-b", vec![], vec![], no_default).await;
    let r = ham(&h, &refs(&start(&["--repo", DEMO], &[]))).await;
    assert_eq!(r.code, 1, "{}{}", r.out, r.err);
    assert_eq!(r.err, NONE_CHOSEN);
    assert!(r.out.is_empty(), "{}", r.out);
    assert_eq!(work.starts() + spare.starts(), 0);
    assert_eq!((work.repo_reads(), spare.repo_reads()), (1, 1));
}

/// (c) The default (`work`) is not declared safe for customer content and the holder (`spare`) is: a `--customer-content` start goes to the
/// holder.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1268fix_c_a_customer_content_start_goes_to_a_safe_holder_past_an_unsafe_default() {
    let (work, spare, h) = world("fix-c", vec![], vec!["hamh-e2e-demo"], safe("spare")).await;
    let r = ham(
        &h,
        &refs(&start(&["--repo", DEMO], &["--customer-content"])),
    )
    .await;
    assert_eq!(r.code, 10, "{}{}", r.out, r.err);
    assert_eq!(r.out, format!("started run {NEW_ON_SPARE}\n"));
    assert!(r.err.starts_with(&chosen(DEMO, "spare")), "{}", r.err);
    assert!(!r.err.contains("customer content"), "{}", r.err);
    assert_eq!((work.starts(), spare.starts()), (0, 1));
}

/// (d) The default (`work`) is declared safe and the holder (`spare`) is not: the start is refused, naming the holder and its table, and
/// nothing is started.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1268fix_d_a_customer_content_start_on_an_unsafe_holder_is_refused_naming_the_holder() {
    let (work, spare, h) = world("fix-d", vec![], vec!["hamh-e2e-demo"], safe("work")).await;
    let r = ham(
        &h,
        &refs(&start(&["--repo", DEMO], &["--customer-content"])),
    )
    .await;
    assert_eq!(r.code, 1, "{}{}", r.out, r.err);
    assert_eq!(
        r.err,
        "ham: backend spare is not declared safe for customer content; set customerContent = true in its [[backend]] table, or start on a backend that is\n"
    );
    assert!(r.out.is_empty(), "{}", r.out);
    assert_eq!(work.starts() + spare.starts(), 0);
    // The same with no `defaultBackend`: the allowlist chooses `spare`, and the refusal names it, not the absence of a default.
    let (work, spare, h) = world("fix-d2", vec![], vec!["hamh-e2e-demo"], |c| {
        no_default(safe("work")(c))
    })
    .await;
    let r = ham(
        &h,
        &refs(&start(&["--repo", DEMO], &["--customer-content"])),
    )
    .await;
    assert_eq!(r.code, 1, "{}{}", r.out, r.err);
    assert_eq!(
        r.err,
        "ham: backend spare is not declared safe for customer content; set customerContent = true in its [[backend]] table, or start on a backend that is\n"
    );
    assert_eq!(work.starts() + spare.starts(), 0);
    assert_eq!((work.repo_reads(), spare.repo_reads()), (1, 1));
}

/// (e) A check that `work` refuses for its rule of repository names alone prints the holder hint that names `spare`, as the start's 422 does
/// (issue 1268: the start names the holders for every `repo-not-allowed`); a check that `work` refuses for its allowlist
/// prints it too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1268fix_e_a_refused_check_hints_the_holder_for_a_repository_reason() {
    const ODD: &str = "cc:odd-demo";
    let (work, spare, h) = world(
        "fix-e",
        vec!["odd-demo"],
        vec!["odd-demo", "hamh-e2e-demo"],
        |c| c,
    )
    .await;
    let r = ham(
        &h,
        &refs(&start(&["--repo", ODD], &["--check", "--backend", "work"])),
    )
    .await;
    assert_eq!(r.code, 1, "{}{}", r.out, r.err);
    assert!(r.out.starts_with("cc:odd-demo: refused\n"), "{}", r.out);
    assert!(r.out.contains("repository names"), "{}", r.out);
    assert!(r.err.contains(&hint(ODD, "spare")), "{}", r.err);
    assert_eq!(work.checks(), 1);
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
    assert!(r.err.contains(&hint(DEMO, "spare")), "{}", r.err);
    assert_eq!((work.checks(), spare.checks()), (2, 0));
}

/// Guard, green on the base too: a zip-only start with two backends, no `--backend` and no `defaultBackend` is still refused with the
/// no-backend-chosen sentence, before any call.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1268fix_guard_a_zip_only_start_with_no_default_backend_is_still_refused() {
    let (work, spare, h) = world("fix-guard", vec![], vec!["hamh-e2e-demo"], no_default).await;
    let r = ham(&h, &refs(&start(&["--s3-only"], &[]))).await;
    assert_eq!(r.code, 1, "{}{}", r.out, r.err);
    assert_eq!(r.err, NONE_CHOSEN);
    assert!(work.calls().is_empty() && spare.calls().is_empty());
}

/// (e) continued: a check refused for an allowlist entry that names another target (the rule `allowlist-target`) prints the holder hint too.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1268fix_e_a_check_refused_for_an_allowlist_target_hints_the_holder() {
    const ELSEWHERE: &str = "cc:hamh-e2e-elsewhere";
    let (work, spare, h) = world("fix-e2", vec![], vec!["hamh-e2e-elsewhere"], |c| c).await;
    let r = ham(
        &h,
        &refs(&start(
            &["--repo", ELSEWHERE],
            &["--check", "--backend", "work"],
        )),
    )
    .await;
    assert_eq!(r.code, 1, "{}{}", r.out, r.err);
    assert!(
        r.out.starts_with("cc:hamh-e2e-elsewhere: refused\n"),
        "{}",
        r.out
    );
    assert!(r.err.contains(&hint(ELSEWHERE, "spare")), "{}", r.err);
    assert_eq!((work.checks(), spare.checks()), (1, 0));
}

/// The customer-content check of a placed start that no backend holds judges `default_backend`, where the start would go: not declared safe,
/// the start is refused naming it, after the allowlists were read, and nothing is started.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1268fix_f_a_customer_content_start_no_backend_holds_is_checked_on_the_default() {
    let (work, spare, h) = world("fix-f", vec![], vec![], safe("spare")).await;
    let r = ham(
        &h,
        &refs(&start(&["--repo", DEMO], &["--customer-content"])),
    )
    .await;
    assert_eq!(r.code, 1, "{}{}", r.out, r.err);
    assert_eq!(
        r.err,
        "ham: backend work is not declared safe for customer content; set customerContent = true in its [[backend]] table, or start on a backend that is\n"
    );
    assert_eq!(work.starts() + spare.starts(), 0);
    assert_eq!((work.repo_reads(), spare.repo_reads()), (1, 1));
}

/// Guard, green on the base too: the customer-content check of a start that follows a run judges the backend that holds that run (`spare`, not
/// declared safe), not `default_backend` (`work`, declared safe), and reads no allowlist.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn i1268fix_guard_a_customer_content_start_that_follows_a_run_is_checked_where_the_run_is() {
    const ON_SPARE: &str = "01M9H00000000000000000S301";
    let work = serve(Spec {
        runs: vec![],
        repos: vec![],
        started: NEW_ON_WORK,
    })
    .await;
    let spare = serve(Spec {
        runs: vec![ON_SPARE],
        repos: vec!["hamh-e2e-demo"],
        started: NEW_ON_SPARE,
    })
    .await;
    let h = home(
        "fix-follow",
        &safe("work")(two(&work.endpoint, &spare.endpoint)),
    );
    let r = ham(
        &h,
        &refs(&start(
            &["--repo", DEMO],
            &["--after", ON_SPARE, "--customer-content"],
        )),
    )
    .await;
    assert_eq!(r.code, 1, "{}{}", r.out, r.err);
    assert_eq!(
        r.err,
        "ham: backend spare is not declared safe for customer content; set customerContent = true in its [[backend]] table, or start on a backend that is\n"
    );
    assert_eq!(work.starts() + spare.starts(), 0);
    assert_eq!(work.repo_reads() + spare.repo_reads(), 0);
}
