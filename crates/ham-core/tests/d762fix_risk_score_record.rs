//! Review of run D762, finding 3: a smoke record of risk scoring (`purposes.risk-score`) is tied to the pinned prompt it was measured with.
//! `UtilityModels::parse_checked` refuses a record whose `systemTextSha256` is not the SHA-256 of the system text this build sends, so a
//! record made for one version of the text never admits another.
#![allow(clippy::unwrap_used)]

use ham_core::utility::{UtilityCatalogError, UtilityModels};
use serde_json::{Value, json};

const CATALOG: &str = include_str!("../assets/utility-models.json");
const FILE: &str = "smoke-utility-risk-score-us.anthropic.claude-haiku-5-5.json";
const AT: &str = "2026-12-10T00:00:00Z";

fn id() -> String {
    format!("s6:us.anthropic.claude-haiku-5-5:us-east-1:converse+u4:2026-12-10/{FILE}")
}

fn catalog() -> String {
    let mut v: Value = serde_json::from_str(CATALOG).unwrap();
    v["models"][0]["purposes"]["risk-score"] = json!({"smokeRecordId": id(), "smokedAt": AT});
    v.to_string()
}

/// A passing record of risk scoring for the shipped row, with `sha` as the SHA-256 of the system text it measured.
fn record(sha: &str) -> String {
    json!({
        "result": "pass", "smokeRecordId": id(), "profileId": "us.anthropic.claude-haiku-5-5", "region": "us-east-1",
        "startedAt": AT, "purposeKey": "risk-score", "systemTextSha256": sha,
        "requestShape": {"maxTokens": 1500, "stopSequences": ["</scores>"]}
    })
    .to_string()
}

fn checked(record_text: String) -> Result<UtilityModels, UtilityCatalogError> {
    let text = catalog();
    UtilityModels::parse_checked(&text, &move |file: &str| {
        (file == FILE).then(|| record_text.clone()).or_else(|| {
            let p = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
                .join("assets")
                .join(file);
            std::fs::read_to_string(p).ok()
        })
    })
}

#[test]
fn d762fix_a_risk_score_record_of_another_system_text_is_refused() {
    for sha in ["0".repeat(64), String::new()] {
        match checked(record(&sha)) {
            Err(UtilityCatalogError::Invalid(m)) => {
                assert!(m.contains("systemTextSha256"), "{m}");
                assert!(m.contains("risk-score"), "{m}");
            }
            Err(e) => panic!("refused for another reason: {e:?}"),
            Ok(_) => panic!("a record of another system text ({sha:?}) admits risk scoring"),
        }
    }
    // A record without the member is refused too.
    let mut v: Value = serde_json::from_str(&record("x")).unwrap();
    v.as_object_mut().unwrap().remove("systemTextSha256");
    assert!(
        checked(v.to_string()).is_err(),
        "a record without the hash admits risk scoring"
    );
}

/// The hash the record must name is the SHA-256 of `risk_score::system_text()`, the instructions of `assets/risk-score-system.txt` (one final
/// newline left out) and the schema of `assets/risk-score-answer-schema.json`: the text the probe U4 reads and `run-session` sends. A record
/// that names it is admitted.
#[test]
fn d762fix_a_risk_score_record_of_the_shipped_system_text_is_admitted() {
    use ham_core::utility::risk_score;
    let assets = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("assets");
    let text = std::fs::read_to_string(assets.join("risk-score-system.txt")).unwrap();
    let schema = std::fs::read_to_string(assets.join("risk-score-answer-schema.json")).unwrap();
    let whole = format!("{}{}", text.strip_suffix('\n').unwrap(), schema.trim_end());
    assert_eq!(risk_score::system_text(), whole);
    assert_eq!(
        risk_score::system_sha256(),
        harness_protocol::direct::sha256_hex(whole.as_bytes())
    );
    let catalog = checked(record(&risk_score::system_sha256()))
        .expect("a record of the shipped text is admitted");
    assert!(catalog.default_model().selectable_for_risk());
    // The text tells the model not to use the product's claim words.
    for word in harness_protocol::direct::BANNED_CLAIM_WORDS {
        assert!(text.contains(&format!("\"{word}\"")), "{word}");
    }
}
