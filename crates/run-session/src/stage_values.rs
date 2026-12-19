//! The stage's deploy-only values of run-session without Parameter Store (issue 1436), as control-api reads its own (`control_api::stage_values`,
//! issue 1329, part c).
//!
//! A session start reads the worker runtime's ARN, the Instances runtime's ARN, the capacity provider's id and the protocol of the image of the
//! version `live` serves; the hold's look reads the deploy lock and the same runtime ARN and protocol. Each running copy of the function kept those
//! answers only a short time (`crate::stage_reads`), so the reads grew with the number of copies. On a stage whose deploy wrote them, they make no
//! Parameter Store call:
//!
//! - The values come from the function's own variable [`STAGE_DEPLOYED_VARIABLE`] (`HAMH_STAGE_DEPLOYED`, the name of control-api's variable), compact
//!   JSON `{"v":1,"runtimeArn":..,"instancesRuntimeArn":..,"capacityProvider":..,"protocols":{"<protocol parameter>":"<protocol>",..}}`. The deploy
//!   writes it (`session_environment` of `scripts/lib/deploy.py`, right after the runtimes and orchestration stacks and at step 7) from the parameters that the
//!   function's variables `RUNTIME_ARN_PARAMETER`, `INSTANCES_RUNTIME_ARN_PARAMETER` and `CAPACITY_PROVIDER_ID_PARAMETER` name (null for a parameter that
//!   does not exist or a variable the function does not have) and from the protocol parameter of the version each runtime's `live` endpoint serves (one
//!   that does not exist is left out). The parameters stay their record. The function parses the value once at container start
//!   ([`StageDeployed::from_lookup`]); a value that is missing, is no JSON object, has `v` other than 1, or lacks a member or has one of the wrong type
//!   is no value, and one line says so at start.
//! - While the value is there, the deploy lock is the harness table item `STAGE#deploy-lock` / `META` (`control_api::stage_values::DynamoLockItem`, one
//!   GetItem with ConsistentRead), which setup and the deploy write wherever they write the lock parameter.
//! - A value is judged by the rules of the parameter's value: null answers what a parameter that is not found answers; a value that is no runtime ARN,
//!   no provider id or no protocol answers what a parameter that holds none answers. A protocol parameter the value does not name (a run pinned to an
//!   older version) is read from Parameter Store as before.
//! - Each read of `crate::stage_reads::StageReads::of_stage` that goes to Parameter Store writes one JSON line
//!   `{"stageValuesFrom":"parameter-store","read":"<read>"}` (reads `runtime-arn`, `instances-runtime-arn`, `capacity-provider`, `image-protocol`,
//!   `deploy-lock`), so a log query counts them. Outside a deploy, on a stage whose deploy wrote the value, only the protocol of a version the value does not name writes it;
//!   during a deploy (the lock of a deploy at work, the value removed for the runtimes stack) the runtime-ARN and capacity-provider reads write it too.
//!
//! A container's environment is fixed for its life, and a configuration update makes Lambda serve new requests from new execution environments. A
//! stack update of the function replaces its environment with the template's, which has no such variable: until the deploy writes it again the
//! function reads the parameters. The deploy removes the variable right before the runtimes stack, which can replace a runtime or the capacity
//! provider, and writes it again after that stack: during that step, and after a write that failed following the runtimes or orchestration stack (until a later deploy writes it), the function
//! reads the parameters. While a look at the lock finds a deploy at work, `crate::stage_reads::StageReads` also reads the runtime ARNs and the
//! capacity provider id from their parameters, so a session is ended against the provider that started it.

use serde_json::Value;
use std::collections::BTreeMap;

/// The variable of the run-session function that holds the stage's deploy-only values: the name of control-api's variable
/// (`control_api::stage_values::STAGE_DEPLOYED_VARIABLE`); `scripts/lib/deploy.py` holds the same name.
pub const STAGE_DEPLOYED_VARIABLE: &str = control_api::stage_values::STAGE_DEPLOYED_VARIABLE;

/// The one form of the variable that counts: version 1.
const FORM: u64 = 1;

/// What the deploy wrote into [`STAGE_DEPLOYED_VARIABLE`] of this function: each parameter's value, `None` for one that does not exist.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct StageDeployed {
    /// The value of the parameter `RUNTIME_ARN_PARAMETER` names.
    pub runtime_arn: Option<String>,
    /// The value of the parameter `INSTANCES_RUNTIME_ARN_PARAMETER` names.
    pub instances_runtime_arn: Option<String>,
    /// The value of the parameter `CAPACITY_PROVIDER_ID_PARAMETER` names.
    pub capacity_provider: Option<String>,
    /// The protocol of the image of the version each runtime's `live` serves, by the name of its protocol parameter.
    pub protocols: BTreeMap<String, String>,
}

/// A member that is a string or null: `Some(Some(_))` or `Some(None)`; `None` for a member that is absent or of another type.
fn text_or_null(v: &Value, name: &str) -> Option<Option<String>> {
    match v.get(name)? {
        Value::Null => Some(None),
        Value::String(s) => Some(Some(s.clone())),
        _ => None,
    }
}

impl StageDeployed {
    /// The value of the variable, or `None` when it is no value: not JSON, not an object, `v` other than 1, or a member absent or of the wrong type
    /// (`protocols` is an object whose members are strings).
    pub fn parse(text: &str) -> Option<StageDeployed> {
        let v: Value = serde_json::from_str(text).ok()?;
        if v.get("v")?.as_u64()? != FORM {
            return None;
        }
        let protocols = v
            .get("protocols")?
            .as_object()?
            .iter()
            .map(|(name, p)| Some((name.clone(), p.as_str()?.to_string())))
            .collect::<Option<BTreeMap<_, _>>>()?;
        Some(StageDeployed {
            runtime_arn: text_or_null(&v, "runtimeArn")?,
            instances_runtime_arn: text_or_null(&v, "instancesRuntimeArn")?,
            capacity_provider: text_or_null(&v, "capacityProvider")?,
            protocols,
        })
    }

    /// The value at the start of a container, from `lookup` of the environment, and the one JSON line that says the function reads Parameter Store
    /// because the variable is missing or is no value. The line never quotes the value.
    pub fn from_lookup(
        lookup: impl Fn(&str) -> Option<String>,
    ) -> (Option<StageDeployed>, Option<String>) {
        let why = match lookup(STAGE_DEPLOYED_VARIABLE) {
            None => "is not set",
            Some(text) => match StageDeployed::parse(&text) {
                Some(d) => return (Some(d), None),
                None => "is no value of the one form the deploy writes for run-session",
            },
        };
        let line = serde_json::json!({
            "diagnostic": format!(
                "{STAGE_DEPLOYED_VARIABLE} {why}, so run-session reads the stage's runtime ARNs, capacity provider, image protocols and deploy lock from Parameter Store"
            ),
            "stageValuesFrom": "parameter-store",
        });
        (None, Some(line.to_string()))
    }
}

/// The one line of a read that goes to Parameter Store: `read` names it.
pub fn from_parameter_store(read: &str) -> String {
    serde_json::json!({ "stageValuesFrom": "parameter-store", "read": read }).to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn i1436_the_name_is_control_apis_and_the_deploys() {
        assert_eq!(STAGE_DEPLOYED_VARIABLE, "HAMH_STAGE_DEPLOYED");
        let deploy = include_str!("../../../scripts/lib/deploy.py");
        assert!(
            deploy.contains("STAGE_DEPLOYED_VARIABLE = \"HAMH_STAGE_DEPLOYED\""),
            "scripts/lib/deploy.py writes the variable of the same name"
        );
    }

    #[test]
    fn i1436_a_value_parses_with_nulls_and_without_protocols() {
        let d = StageDeployed::parse(
            r#"{"v":1,"runtimeArn":"a","instancesRuntimeArn":null,"capacityProvider":null,"protocols":{}}"#,
        )
        .unwrap_or_else(|| panic!("a value of the form"));
        assert_eq!(d.runtime_arn.as_deref(), Some("a"));
        assert_eq!(d.instances_runtime_arn, None);
        assert_eq!(d.capacity_provider, None);
        assert!(d.protocols.is_empty());
        for no in ["", "1", "{}", r#"{"v":"1"}"#, r#"{"v":1}"#] {
            assert_eq!(StageDeployed::parse(no), None, "{no}");
        }
    }

    #[test]
    fn i1436_the_start_line_says_why_and_never_quotes_the_value() {
        let (d, line) = StageDeployed::from_lookup(|_| None);
        assert_eq!(d, None);
        let line = line.unwrap_or_default();
        assert!(line.contains("HAMH_STAGE_DEPLOYED is not set"), "{line}");
        let (d, line) = StageDeployed::from_lookup(|_| Some("SENTINEL-1436".into()));
        assert_eq!(d, None);
        let line = line.unwrap_or_default();
        assert!(line.contains("is no value of the one form"), "{line}");
        assert!(!line.contains("SENTINEL"), "{line}");
        let v: Value = serde_json::from_str(&line).unwrap_or_default();
        assert_eq!(v["stageValuesFrom"], "parameter-store");
        assert!(
            v.get("read").is_none(),
            "the start line names no read: {line}"
        );
        let good = r#"{"v":1,"runtimeArn":null,"instancesRuntimeArn":null,"capacityProvider":null,"protocols":{}}"#;
        let (d, line) = StageDeployed::from_lookup(|_| Some(good.into()));
        assert!(d.is_some());
        assert_eq!(line, None, "a value writes no line");
    }
}
