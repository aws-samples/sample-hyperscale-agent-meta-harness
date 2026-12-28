//! The AgentCore command shell's constants, URL segment encoder and endpoint rule.
//!
//! The module has no session code. The endpoint is `https://bedrock-agentcore.<region>.amazonaws.com`,
//! or `HAMH_SHELL_ENDPOINT` (https, or http to a loopback host: the tests' local endpoint).

use crate::https::check_url;
/// Every byte outside the unreserved set as `%XX` (the ARN is one path segment).
pub use ham_core::run_index::percent_encode as encode_segment;

pub const SERVICE: &str = "bedrock-agentcore";
pub const SUBPROTOCOL: &str = "v1.command.agentcore.aws.dev";

/// The shell endpoint: `HAMH_SHELL_ENDPOINT` or the Region's `bedrock-agentcore` endpoint.
pub fn endpoint(region: &str, from_env: Option<String>) -> Result<String, String> {
    let e = from_env
        .filter(|e| !e.is_empty())
        .unwrap_or_else(|| format!("https://bedrock-agentcore.{region}.amazonaws.com"));
    check_url(&e).map_err(|x| format!("HAMH_SHELL_ENDPOINT: {x}"))?;
    Ok(e.trim_end_matches('/').to_string())
}
