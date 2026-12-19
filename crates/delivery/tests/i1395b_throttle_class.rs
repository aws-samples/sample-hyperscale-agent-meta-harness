//! Issue 1395, part two: the one function that sorts a failure of a CodeCommit call into a throttle or not
//! (`delivery::throttle::is_throttle`, over the error codes of the SDK and the text git writes). A throttle is `ThrottlingException` or
//! `TooManyRequestsException` of a CodeCommit API call, or HTTP 429 or a 5xx of the CodeCommit git endpoint. An access denial, a repository
//! that does not exist, a refused name and every other git failure are not.
#![allow(clippy::unwrap_used)] // test assertions unwrap by design

use delivery::throttle::{is_throttle_code, is_throttle_text};

#[test]
fn i1395b_the_classifier_sorts_the_sdks_throttling_codes_as_throttles() {
    for code in ["ThrottlingException", "TooManyRequestsException"] {
        assert!(is_throttle_code(code), "{code}");
    }
    for code in [
        "AccessDeniedException",
        "RepositoryDoesNotExistException",
        "InvalidRepositoryNameException",
        "EncryptionKeyAccessDeniedException",
        "ServiceUnavailableException",
        "",
    ] {
        assert!(!is_throttle_code(code), "{code}");
    }
}

#[test]
fn i1395b_the_classifier_sorts_git_429_and_5xx_as_throttles_and_nothing_else() {
    for text in [
        "git fetch: error: RPC failed; HTTP 429 curl 22 The requested URL returned error: 429 | fatal: the remote end hung up unexpectedly",
        "git ls-remote: fatal: unable to access 'https://git-codecommit.example/v1/repos/r/': The requested URL returned error: 429",
        "git fetch: error: RPC failed; HTTP 503 curl 22 The requested URL returned error: 503",
        "git fetch: fatal: unable to access 'https://x/': The requested URL returned error: 500",
        "git fetch: error: RPC failed; HTTP 502 curl 22 The requested URL returned error: 502",
        "CodeCommit GetRepository: service error: ThrottlingException: Rate exceeded",
        "CodeCommit CreateRepository: service error: TooManyRequestsException: Too many requests",
        "unavailable: service error: unhandled error (ThrottlingException) Rate exceeded",
    ] {
        assert!(is_throttle_text(text), "{text}");
    }
    for text in [
        "git fetch: fatal: couldn't find remote ref refs/heads/nope",
        "git fetch: fatal: unable to access 'https://x/': The requested URL returned error: 403",
        "git fetch: fatal: unable to access 'https://x/': The requested URL returned error: 404",
        "git fetch: fatal: repository 'https://x/' not found",
        "CodeCommit GetRepository: service error: AccessDeniedException: not authorized",
        "CodeCommit GetRepository: service error: RepositoryDoesNotExistException: no such repository",
        "refused: cc:python-calc is outside the hamh-e2e- prefix",
        "git fetch: error: 4290 objects",
        "git fetch: error: returned error: 5000",
    ] {
        assert!(!is_throttle_text(text), "{text}");
    }
}
