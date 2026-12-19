//! Issue 773 part A: the stage's test-account access for a run. The stage owns the authority: the CDK app sets the control-api variable
//! [`TEST_ACCOUNT_AUTHORITY_ENV`] to [`TEST_ACCOUNT_AUTHORITY_BUILDERS`] only when the stage's account-file entry carries `testAuthority`
//! (a test entry of a stated test stage, `infra/lib/test-authority.ts`). A start asks for the access with `testAccount: true`
//! (`ham ... --direct --test-account`); [`refusal`] decides it before anything is written, and the Run item then stores the member. Nothing
//! acts on the member yet: the broker that will start a run's test machines comes in a later part. Repository content never decides it.

use crate::handler::{Deps, Reply, error, is_operator};
use harness_protocol::api::v1::StartDirectRunRequest;

/// The control-api variable that carries the stage's test-account authority. It has no `HAMH_` prefix: it is no stage setting of the deploy.
pub const TEST_ACCOUNT_AUTHORITY_ENV: &str = "TEST_ACCOUNT_AUTHORITY";

/// The one level of the authority in this part: the run may later get test machines and builders in the stage's own account.
pub const TEST_ACCOUNT_AUTHORITY_BUILDERS: &str = "builders";

/// The code of the refusal on a stage that gives runs no test-account access.
pub const TEST_ACCOUNT_NOT_SERVED: &str = "test-account-not-served";

/// The stage's authority as `get` reads [`TEST_ACCOUNT_AUTHORITY_ENV`]: absent is no authority, [`TEST_ACCOUNT_AUTHORITY_BUILDERS`] is the
/// authority. Any other value, an empty one or one with spaces among them, is an error of one sentence that names the value, so the function
/// does not start on a setting it would read another way than the CDK app wrote it.
pub fn authority_from_lookup(get: impl Fn(&str) -> Option<String>) -> Result<bool, String> {
    match get(TEST_ACCOUNT_AUTHORITY_ENV) {
        None => Ok(false),
        Some(v) if v == TEST_ACCOUNT_AUTHORITY_BUILDERS => Ok(true),
        Some(v) => Err(format!(
            "{TEST_ACCOUNT_AUTHORITY_ENV}: {v:?} is not {TEST_ACCOUNT_AUTHORITY_BUILDERS}, the one level of test-account access a stage gives; remove the variable or set it to {TEST_ACCOUNT_AUTHORITY_BUILDERS}"
        )),
    }
}

/// The answer to a start that asks for the access (`testAccount: true`), or `None` when the start may have it or does not ask. In this order:
/// a series (`schedule`) is 400 `invalid-request`, since each run of a series asks for itself when it starts; a stage without the authority is
/// 422 [`TEST_ACCOUNT_NOT_SERVED`]; a caller that no `OPERATOR_PRINCIPALS` pattern covers is 403 `not-an-operator`, and the sentence names the
/// caller and never a pattern. `false` asks for nothing.
pub(crate) fn refusal<S, B, E>(
    r: &StartDirectRunRequest,
    caller: &str,
    deps: &Deps<S, B, E>,
) -> Option<Reply> {
    if r.test_account != Some(true) {
        return None;
    }
    if r.schedule.is_some() {
        return Some(error(
            400,
            "invalid-request",
            "a series cannot carry --test-account; each run asks for it when it starts",
        ));
    }
    if !deps.test_authority {
        return Some(error(
            422,
            TEST_ACCOUNT_NOT_SERVED,
            "this stage gives runs no test-account access, so it cannot start a run with --test-account; start the run without --test-account",
        ));
    }
    if !is_operator(caller, deps) {
        return Some(error(
            403,
            "not-an-operator",
            &format!(
                "a run with --test-account needs an operator principal of the stage; the caller is {caller}"
            ),
        ));
    }
    None
}
