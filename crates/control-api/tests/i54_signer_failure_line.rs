//! Protocol 1.90.0 (issue 54): a signer role that gives no credentials is one log line of control-api (`aws::signer_failure_line`),
//! which names the warning, the key of the link and the reason, and the link is signed with the function's own credentials
//! (`i54_signer_fallback.rs`).
#![allow(clippy::unwrap_used)]

use control_api::aws::signer_failure_line;

const KEY: &str = "runs/01K6A0000000000000000000S7/evidence/direct.json";

#[test]
fn int_p190_566fix_the_signer_failure_is_one_log_line_that_names_the_key_and_the_reason() {
    let line = signer_failure_line(KEY, "AssumeRole: AccessDenied");
    let v: serde_json::Value = serde_json::from_str(&line).unwrap();
    assert_eq!(v["warning"], "download-signer", "{line}");
    assert_eq!(v["key"], KEY, "{line}");
    assert!(
        v["reason"].as_str().unwrap().contains("AccessDenied"),
        "{line}"
    );
    assert!(!line.contains('\n'), "{line}");
}
