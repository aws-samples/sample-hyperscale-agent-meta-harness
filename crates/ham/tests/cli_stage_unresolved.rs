//! The compiled `ham` when `api_endpoint` names a stage whose host does not resolve: `ham runs` prints one line on standard error that says the
//! stage address does not resolve, that the stage may have been removed or replaced, and the two ways forward, and exits 1. The line carries the
//! host, not the request.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::home;
#[allow(unused_imports)]
use crate::support;

#[tokio::test]
async fn ham_runs_on_a_stage_that_is_gone_names_both_ways_forward() {
    let h = home::home_with(
        "https://ham-stage-gone.invalid/direct",
        "stage-gone",
        "ham-test",
    );
    // Issue 1459: with the lookup wait off the command makes today's five tries and counts them in the words.
    let set = home::ham(
        &h,
        &["config", "set", "api_endpoint_lookup_wait_seconds", "0"],
    )
    .await;
    assert_eq!(set.status.code(), Some(0), "{}", home::text(&set.stderr));
    let o = home::ham(&h, &["runs"]).await;
    let err = home::text(&o.stderr);
    assert_eq!(o.status.code(), Some(1), "{err}");
    assert!(home::text(&o.stdout).is_empty());
    let line = err.trim_end();
    let (head, rest) = line
        .split_once(": 5 lookups failed over ")
        .unwrap_or_else(|| panic!("the count of the lookups in: {line}"));
    assert_eq!(
        head,
        "ham: the stage address does not resolve (ham-stage-gone.invalid)"
    );
    let (time, tail) = rest
        .split_once(" s. ")
        .unwrap_or_else(|| panic!("the time of the lookups in: {line}"));
    let (whole, tenth) = time
        .split_once('.')
        .unwrap_or_else(|| panic!("N.N seconds: {time}"));
    assert!(
        !whole.is_empty()
            && whole.chars().all(|c| c.is_ascii_digit())
            && tenth.len() == 1
            && tenth.chars().all(|c| c.is_ascii_digit()),
        "N.N seconds: {time}"
    );
    assert_eq!(
        tail,
        "The stage may have been removed or replaced. Run `./setup.sh --status` to see the current endpoint, or `ham config set api_endpoint <url>` to set it."
    );
    assert!(!err.contains("network:"), "{err}");
    home::assert_no_secrets(&o);
}
