// Issue 478: the acknowledgements of cdk-nag's AwsSolutions findings over the nine stacks of stage `direct` (test/i478-cdk-nag.test.ts).
// One entry per finding: the rule id (with its bracketed finding part for IAM4 and IAM5), the construct path of the one CfnResource it
// applies to, and a reason that is true of that resource and names the statement, property or design that makes it so.
// In ids and paths `<account>` and `<region>` stand for the stage's account and Region, `<region-2>` and `<region-3>` for the other two inference
// Regions in the order of REMOTE_INFERENCE_REGIONS (infra/lib/config.ts), and `<earlier-repo-prefix>` for the CodeCommit
// prefix of the repositories a stage made before the rename (test/earlier-names.ts).
// A reason that starts with `Open:` names a finding that may be a real defect, left for the maintainers to decide.
// A change to the CDK app that adds a finding fails the test; fix the resource, or add one entry here with a reason that is true of it.
export type I478Ack = { id: string; path: string; reason: string };

export const I478_ACKNOWLEDGEMENTS: readonly I478Ack[] = [
  // hamh-direct-control
  {
    id: "AwsSolutions-IAM5[Resource::*]",
    path: "hamh-direct-control/ControlApiRole",
    reason: "Two statements name `*`: ReadQuotaUse allows only cloudwatch:GetMetricData, a read with no resource-level permission, for the quota use GET /v1/limits shows; Tracing allows the X-Ray writes, which take only `*`.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/agents/direct/turns/1/transcript/*]",
    path: "hamh-direct-control/ControlApiRole",
    reason: "Statement ReadTranscriptChunks allows s3:GetObject on the transcript chunks of a run's first session (turns/1/transcript/) only, for the chat screen; control-api checks the run's owner first. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/agents/direct/turns/?/snapshot.bundle]",
    path: "hamh-direct-control/ControlApiRole",
    reason: "Statement SnapshotDownload allows s3:GetObject and s3:GetObjectVersion on the saved copies of a run's work that `ham pull --snapshot` downloads; each `?` is one character (turns 1 to 9, 10 to 99, 100 to 256), so no wildcard spans a path; control-api checks the run's owner first. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/agents/direct/turns/?/snapshot.json]",
    path: "hamh-direct-control/ControlApiRole",
    reason: "Statement SnapshotDownload allows s3:GetObject and s3:GetObjectVersion on the saved copies of a run's work that `ham pull --snapshot` downloads; each `?` is one character (turns 1 to 9, 10 to 99, 100 to 256), so no wildcard spans a path; control-api checks the run's owner first. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/agents/direct/turns/??/snapshot.bundle]",
    path: "hamh-direct-control/ControlApiRole",
    reason: "Statement SnapshotDownload allows s3:GetObject and s3:GetObjectVersion on the saved copies of a run's work that `ham pull --snapshot` downloads; each `?` is one character (turns 1 to 9, 10 to 99, 100 to 256), so no wildcard spans a path; control-api checks the run's owner first. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/agents/direct/turns/??/snapshot.json]",
    path: "hamh-direct-control/ControlApiRole",
    reason: "Statement SnapshotDownload allows s3:GetObject and s3:GetObjectVersion on the saved copies of a run's work that `ham pull --snapshot` downloads; each `?` is one character (turns 1 to 9, 10 to 99, 100 to 256), so no wildcard spans a path; control-api checks the run's owner first. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/agents/direct/turns/???/snapshot.bundle]",
    path: "hamh-direct-control/ControlApiRole",
    reason: "Statement SnapshotDownload allows s3:GetObject and s3:GetObjectVersion on the saved copies of a run's work that `ham pull --snapshot` downloads; each `?` is one character (turns 1 to 9, 10 to 99, 100 to 256), so no wildcard spans a path; control-api checks the run's owner first. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/agents/direct/turns/???/snapshot.json]",
    path: "hamh-direct-control/ControlApiRole",
    reason: "Statement SnapshotDownload allows s3:GetObject and s3:GetObjectVersion on the saved copies of a run's work that `ham pull --snapshot` downloads; each `?` is one character (turns 1 to 9, 10 to 99, 100 to 256), so no wildcard spans a path; control-api checks the run's owner first. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/agents/recovery/turns/?/recovery.bundle]",
    path: "hamh-direct-control/ControlApiRole",
    reason: "Statement SnapshotDownload allows s3:GetObject and s3:GetObjectVersion on the saved copies of a run's work that `ham pull --snapshot` downloads; each `?` is one character (turns 1 to 9, 10 to 99, 100 to 256), so no wildcard spans a path; control-api checks the run's owner first. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/agents/recovery/turns/??/recovery.bundle]",
    path: "hamh-direct-control/ControlApiRole",
    reason: "Statement SnapshotDownload allows s3:GetObject and s3:GetObjectVersion on the saved copies of a run's work that `ham pull --snapshot` downloads; each `?` is one character (turns 1 to 9, 10 to 99, 100 to 256), so no wildcard spans a path; control-api checks the run's owner first. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/agents/recovery/turns/???/recovery.bundle]",
    path: "hamh-direct-control/ControlApiRole",
    reason: "Statement SnapshotDownload allows s3:GetObject and s3:GetObjectVersion on the saved copies of a run's work that `ham pull --snapshot` downloads; each `?` is one character (turns 1 to 9, 10 to 99, 100 to 256), so no wildcard spans a path; control-api checks the run's owner first. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/deliverable/*]",
    path: "hamh-direct-control/ControlApiRole",
    reason: "Statement PresignArtifacts allows s3:GetObject under a run's deliverable/ or evidence/ folder, for the download URLs of /v1; control-api checks that the caller owns the run before it signs a URL. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/evidence/*]",
    path: "hamh-direct-control/ControlApiRole",
    reason: "Statement PresignArtifacts allows s3:GetObject under a run's deliverable/ or evidence/ folder, for the download URLs of /v1; control-api checks that the caller owns the run before it signs a URL. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/input/repo.bundle]",
    path: "hamh-direct-control/ControlApiRole",
    reason: "Statement SnapshotDownload allows s3:GetObject and s3:GetObjectVersion on the one key input/repo.bundle of a run, the bundle the run started from, which `ham pull --snapshot` reads beside a saved copy that leaves out what that bundle holds; control-api checks the run's owner first. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed name.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/input/request.json]",
    path: "hamh-direct-control/ControlApiRole",
    reason: "Statements RunRequests and ReadRunRequests allow s3:PutObject and s3:GetObject on the one key input/request.json of a run, the request control-api writes when a run starts. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/??????????????????????????/input/upload/*]",
    path: "hamh-direct-control/ControlApiRole",
    reason: "Statements UploadRunFiles and TagRunUploads allow the presigned upload of a user's files and their tags under input/upload/ of one run; the 26 `?` are the characters of a run id, and the file names are the user's.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:servicequotas:<region>:<account>:bedrock/*]",
    path: "hamh-direct-control/ControlApiRole",
    reason: "Statement ReadModelQuotas allows only servicequotas:GetServiceQuota, read only, on the Bedrock quotas of this account in one inference Region; a quota code exists per model and changes as models are added, so the code is a wildcard.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:servicequotas:<region-3>:<account>:bedrock/*]",
    path: "hamh-direct-control/ControlApiRole",
    reason: "Statement ReadModelQuotas allows only servicequotas:GetServiceQuota, read only, on the Bedrock quotas of this account in one inference Region; a quota code exists per model and changes as models are added, so the code is a wildcard.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:servicequotas:<region-2>:<account>:bedrock/*]",
    path: "hamh-direct-control/ControlApiRole",
    reason: "Statement ReadModelQuotas allows only servicequotas:GetServiceQuota, read only, on the Bedrock quotas of this account in one inference Region; a quota code exists per model and changes as models are added, so the code is a wildcard.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:ssm:<region>:<account>:parameter/hamh/direct/worker-python-instances-protocol/v*]",
    path: "hamh-direct-control/ControlApiRole",
    reason: "Statement ImageProtocols allows ssm:GetParameter, read only, on the protocol parameters of the worker runtime versions only, which control-api reads to judge a model switch of a run that records no protocol (issue 1391); the deploy writes one `v<N>` per runtime version it makes, so the version is a wildcard.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:ssm:<region>:<account>:parameter/hamh/direct/worker-python-protocol/v*]",
    path: "hamh-direct-control/ControlApiRole",
    reason: "Statement ImageProtocols allows ssm:GetParameter, read only, on the protocol parameters of the worker runtime versions only, which control-api reads to judge a model switch of a run that records no protocol (issue 1391); the deploy writes one `v<N>` per runtime version it makes, so the version is a wildcard.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:states:<region>:<account>:execution:hamh-direct-hold:*]",
    path: "hamh-direct-control/ControlApiRole",
    reason: "Statement CancelRun allows states:StopExecution on the executions of the stage's own run or hold machine only; an execution's name is made per run, so the name segment is a wildcard.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:states:<region>:<account>:execution:hamh-direct-run:*]",
    path: "hamh-direct-control/ControlApiRole",
    reason: "Statement CancelRun allows states:StopExecution on the executions of the stage's own run or hold machine only; an execution's name is made per run, so the name segment is a wildcard.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/deliverable/*]",
    path: "hamh-direct-control/DownloadSigner",
    reason: "Statement PresignArtifacts of the download signer (issue 54) allows only s3:GetObject under a run's deliverable/ or evidence/ folder: the role only signs the download links of a run's deliverables and evidence, which control-api serves after it checked the run's owner. The run segment is a wildcard because one role signs for every run of the stage, as for ControlApiRole's SnapshotDownload; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/evidence/*]",
    path: "hamh-direct-control/DownloadSigner",
    reason: "Statement PresignArtifacts of the download signer (issue 54) allows only s3:GetObject under a run's deliverable/ or evidence/ folder: the role only signs the download links of a run's deliverables and evidence, which control-api serves after it checked the run's owner. The run segment is a wildcard because one role signs for every run of the stage, as for ControlApiRole's SnapshotDownload; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-APIG2",
    path: "hamh-direct-control/InternalApi",
    reason: "The /internal routes are AWS_PROXY integrations whose bodies are JSON documents of many kinds; worker-api and research-api parse each body against its own type and answer 400 for one that does not fit, so an API Gateway request model would repeat that check.",
  },
  {
    id: "AwsSolutions-APIG1",
    path: "hamh-direct-control/InternalStage",
    reason: "Open: the private /internal stage has no API Gateway access log, because that needs the account-wide API Gateway CloudWatch role, an account setting the stage does not change; worker-api and research-api write one log line per request instead.",
  },
  {
    id: "AwsSolutions-APIG3",
    path: "hamh-direct-control/InternalStage",
    reason: "The /internal API is PRIVATE: it is reached only through the stage's execute-api interface endpoint in the private subnets, and its resource policy denies every other endpoint, so a WAF web ACL has no internet traffic to filter.",
  },
  {
    id: "AwsSolutions-APIG6",
    path: "hamh-direct-control/InternalStage",
    reason: "Open: the private /internal stage has no execution logging, because that needs the account-wide API Gateway CloudWatch role, an account setting the stage does not change; X-Ray tracing is on and the functions log each request.",
  },
  {
    id: "AwsSolutions-COG4",
    path: "hamh-direct-control/Post-creds",
    reason: "This method of the private /internal API authorizes with AWS_IAM (SigV4): the API's resource policy admits only the worker session role through the stage's execute-api endpoint (aws:SourceVpce), and the function reads the run and the agent from the caller's IAM session name (<run>.<agent>), so a Cognito user pool would add no caller identity.",
  },
  {
    id: "AwsSolutions-COG4",
    path: "hamh-direct-control/Post-events",
    reason: "This method of the private /internal API authorizes with AWS_IAM (SigV4): the API's resource policy admits only the worker session role through the stage's execute-api endpoint (aws:SourceVpce), and the function reads the run and the agent from the caller's IAM session name (<run>.<agent>), so a Cognito user pool would add no caller identity.",
  },
  {
    id: "AwsSolutions-COG4",
    path: "hamh-direct-control/Post-heartbeat",
    reason: "This method of the private /internal API authorizes with AWS_IAM (SigV4): the API's resource policy admits only the worker session role through the stage's execute-api endpoint (aws:SourceVpce), and the function reads the run and the agent from the caller's IAM session name (<run>.<agent>), so a Cognito user pool would add no caller identity.",
  },
  {
    id: "AwsSolutions-COG4",
    path: "hamh-direct-control/Post-message-claim",
    reason: "This method of the private /internal API authorizes with AWS_IAM (SigV4): the API's resource policy admits only the worker session role through the stage's execute-api endpoint (aws:SourceVpce), and the function reads the run and the agent from the caller's IAM session name (<run>.<agent>), so a Cognito user pool would add no caller identity.",
  },
  {
    id: "AwsSolutions-COG4",
    path: "hamh-direct-control/Post-message-history",
    reason: "This method of the private /internal API authorizes with AWS_IAM (SigV4): the API's resource policy admits only the worker session role through the stage's execute-api endpoint (aws:SourceVpce), and the function reads the run and the agent from the caller's IAM session name (<run>.<agent>), so a Cognito user pool would add no caller identity.",
  },
  {
    id: "AwsSolutions-COG4",
    path: "hamh-direct-control/Post-message-outcome",
    reason: "This method of the private /internal API authorizes with AWS_IAM (SigV4): the API's resource policy admits only the worker session role through the stage's execute-api endpoint (aws:SourceVpce), and the function reads the run and the agent from the caller's IAM session name (<run>.<agent>), so a Cognito user pool would add no caller identity.",
  },
  {
    id: "AwsSolutions-COG4",
    path: "hamh-direct-control/Post-message-seal",
    reason: "This method of the private /internal API authorizes with AWS_IAM (SigV4): the API's resource policy admits only the worker session role through the stage's execute-api endpoint (aws:SourceVpce), and the function reads the run and the agent from the caller's IAM session name (<run>.<agent>), so a Cognito user pool would add no caller identity.",
  },
  {
    id: "AwsSolutions-COG4",
    path: "hamh-direct-control/Post-message-session",
    reason: "This method of the private /internal API authorizes with AWS_IAM (SigV4): the API's resource policy admits only the worker session role through the stage's execute-api endpoint (aws:SourceVpce), and the function reads the run and the agent from the caller's IAM session name (<run>.<agent>), so a Cognito user pool would add no caller identity.",
  },
  {
    id: "AwsSolutions-COG4",
    path: "hamh-direct-control/Post-report-complete",
    reason: "This method of the private /internal API authorizes with AWS_IAM (SigV4): the API's resource policy admits only the worker session role through the stage's execute-api endpoint (aws:SourceVpce), and the function reads the run and the agent from the caller's IAM session name (<run>.<agent>), so a Cognito user pool would add no caller identity.",
  },
  {
    id: "AwsSolutions-COG4",
    path: "hamh-direct-control/Post-turn-complete",
    reason: "This method of the private /internal API authorizes with AWS_IAM (SigV4): the API's resource policy admits only the worker session role through the stage's execute-api endpoint (aws:SourceVpce), and the function reads the run and the agent from the caller's IAM session name (<run>.<agent>), so a Cognito user pool would add no caller identity.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/agents/direct/research/*]",
    path: "hamh-direct-control/Research/ApiRole",
    reason: "Statement ResearchObjects allows s3:GetObject and s3:PutObject under a run's agents/direct/research/ folder only, where research-api writes its results; the bucket policy statement WorkerSessionsCannotWriteResearchMaterial keeps the engine's session from writing there. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/agents/direct/research/*]",
    path: "hamh-direct-control/Research/JobRole",
    reason: "Statement ResearchObjects allows s3:GetObject and s3:PutObject under a run's agents/direct/research/ folder only, where research-job writes the repositories it downloads; the bucket policy statement WorkerSessionsCannotWriteResearchMaterial keeps the engine's session from writing there. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-COG4",
    path: "hamh-direct-control/Research/Post-fetch",
    reason: "This method of the private /internal API authorizes with AWS_IAM (SigV4): the API's resource policy admits only the worker session role through the stage's execute-api endpoint (aws:SourceVpce), and the function reads the run and the agent from the caller's IAM session name (<run>.<agent>), so a Cognito user pool would add no caller identity.",
  },
  {
    id: "AwsSolutions-COG4",
    path: "hamh-direct-control/Research/Post-job",
    reason: "This method of the private /internal API authorizes with AWS_IAM (SigV4): the API's resource policy admits only the worker session role through the stage's execute-api endpoint (aws:SourceVpce), and the function reads the run and the agent from the caller's IAM session name (<run>.<agent>), so a Cognito user pool would add no caller identity.",
  },
  {
    id: "AwsSolutions-COG4",
    path: "hamh-direct-control/Research/Post-limits",
    reason: "This method of the private /internal API authorizes with AWS_IAM (SigV4): the API's resource policy admits only the worker session role through the stage's execute-api endpoint (aws:SourceVpce), and the function reads the run and the agent from the caller's IAM session name (<run>.<agent>), so a Cognito user pool would add no caller identity.",
  },
  {
    id: "AwsSolutions-COG4",
    path: "hamh-direct-control/Research/Post-repo",
    reason: "This method of the private /internal API authorizes with AWS_IAM (SigV4): the API's resource policy admits only the worker session role through the stage's execute-api endpoint (aws:SourceVpce), and the function reads the run and the agent from the caller's IAM session name (<run>.<agent>), so a Cognito user pool would add no caller identity.",
  },
  {
    id: "AwsSolutions-COG4",
    path: "hamh-direct-control/Research/Post-search",
    reason: "This method of the private /internal API authorizes with AWS_IAM (SigV4): the API's resource policy admits only the worker session role through the stage's execute-api endpoint (aws:SourceVpce), and the function reads the run and the agent from the caller's IAM session name (<run>.<agent>), so a Cognito user pool would add no caller identity.",
  },
  {
    id: "AwsSolutions-DDB3",
    path: "hamh-direct-control/Research/Table",
    reason: "Open: the research table has no point-in-time recovery; every item carries a `ttl` and holds per-run state (the policy row, counters, jobs, seen URLs), while the research results themselves sit in the versioned harness bucket.",
  },
  {
    id: "AwsSolutions-SMG4",
    path: "hamh-direct-control/Research/TavilyApiKey",
    reason: "The secret holds a key issued by a third party (Tavily) that Secrets Manager cannot rotate; the stage creates it empty, the operator stores and replaces the key with scripts/research-key-put.py, and the key-age alarm (HAMH_TAVILY_KEY_MAX_AGE_DAYS, 30 days by default) says when it is old.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:bedrock-agentcore:<region>:<account>:gateway/hamh-direct-websearch-*]",
    path: "hamh-direct-control/Research/WebSearchGateway/Role",
    reason: "Statement GetGateway allows bedrock-agentcore:GetGateway on the stage's one web-search gateway; the role must exist before the gateway, so it cannot name the gateway's ARN (a CloudFormation cycle) and names it by the stage's gateway name plus the suffix the service adds.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:bedrock-agentcore:<region>:aws:tool/web-search.v1*]",
    path: "hamh-direct-control/Research/WebSearchGateway/Role",
    reason: "Statement InvokeWebSearch allows bedrock-agentcore:InvokeWebSearch on the service-owned Web Search tool (account `aws`) only; the trailing star is the form a working gateway used, and it also matches the documented exact ARN.",
  },
  {
    id: "AwsSolutions-COG4",
    path: "hamh-direct-control/V1Any",
    reason: "The one /v1 method authorizes with AWS_IAM (SigV4): `ham` signs every request with the user's own AWS credentials, the API's resource policy admits only principals of this account and denies the worker session role, and control-api reads the caller's IAM identity as the run owner, so a Cognito user pool would add a second identity.",
  },
  {
    id: "AwsSolutions-APIG2",
    path: "hamh-direct-control/V1Api",
    reason: "The /v1 API is one greedy AWS_PROXY route (ANY /v1/{proxy+}): control-api owns the route table and parses each body against its own type, answering 400 for one that does not fit, so an API Gateway request model would repeat that check.",
  },
  {
    id: "AwsSolutions-APIG1",
    path: "hamh-direct-control/V1Stage",
    reason: "Open: the public /v1 stage has no API Gateway access log, because that needs the account-wide API Gateway CloudWatch role, an account setting the stage does not change; control-api logs each request instead.",
  },
  {
    id: "AwsSolutions-APIG3",
    path: "hamh-direct-control/V1Stage",
    reason: "Open: the public /v1 stage has no WAF web ACL; every method is AWS_IAM (SigV4) and the API's resource policy admits only principals of this account (aws:PrincipalAccount), but no rate or IP rule stands in front of it.",
  },
  {
    id: "AwsSolutions-APIG6",
    path: "hamh-direct-control/V1Stage",
    reason: "Open: the public /v1 stage has no execution logging, because that needs the account-wide API Gateway CloudWatch role, an account setting the stage does not change; X-Ray tracing is on and control-api logs each request.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::*]",
    path: "hamh-direct-control/WorkerApiRole",
    reason: "Statement Tracing: the X-Ray actions it allows (PutTraceSegments, PutTelemetryRecords and, for a state machine, the sampling reads) take no resource ARN, so IAM accepts only `*`; they write this principal's own trace data and read nothing else.",
  },
  // hamh-direct-data
  {
    id: "AwsSolutions-S1",
    path: "hamh-direct-data/HarnessBucket",
    reason: "Open: the harness bucket has no S3 server access log; it blocks all public access, enforces bucket-owner ownership, requires TLS and is encrypted with the stage's data key, but no record of each object request is kept.",
  },
  // hamh-direct-delivery
  {
    id: "AwsSolutions-IAM5[Resource::*]",
    path: "hamh-direct-delivery/BundleValidatorRole",
    reason: "Statement Tracing: the X-Ray actions it allows (PutTraceSegments, PutTelemetryRecords and, for a state machine, the sampling reads) take no resource ARN, so IAM accepts only `*`; they write this principal's own trace data and read nothing else.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/agents/*/turns/*/bundle]",
    path: "hamh-direct-delivery/BundleValidatorRole",
    reason: "Statement ReadBundles allows s3:GetObject on the git bundles bundle-validator checks: the turn bundles, the saved copies, the recovery copies and the run's input bundle; the agent and turn segments are wildcards because a run has several sessions. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/agents/direct/research/items/*]",
    path: "hamh-direct-delivery/BundleValidatorRole",
    reason: "Statement ReadResearchItems allows s3:GetObject on the research items of a run only (agents/direct/research/items/), which the third-party copy rule of the delivery reads (each item's manifest and body), not the audit objects or the search records. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/agents/direct/turns/*/bundle]",
    path: "hamh-direct-delivery/BundleValidatorRole",
    reason: "Statement ReadPinnedBundleVersions allows s3:GetObjectVersion on the turn bundles only, so the validator reads the version agentd recorded and not a later write; the turn segment is a wildcard because a run has several sessions. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/agents/direct/turns/*/snapshot.bundle]",
    path: "hamh-direct-delivery/BundleValidatorRole",
    reason: "Statement ReadBundles allows s3:GetObject on the git bundles bundle-validator checks: the turn bundles, the saved copies, the recovery copies and the run's input bundle; the agent and turn segments are wildcards because a run has several sessions. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/agents/recovery/turns/*/recovery.bundle]",
    path: "hamh-direct-delivery/BundleValidatorRole",
    reason: "Statement ReadBundles allows s3:GetObject on the git bundles bundle-validator checks: the turn bundles, the saved copies, the recovery copies and the run's input bundle; the agent and turn segments are wildcards because a run has several sessions. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/deliverable/changes.json]",
    path: "hamh-direct-delivery/BundleValidatorRole",
    reason: "Statement WriteChangeRecord allows s3:PutObject on the one key deliverable/changes.json of a run. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/deliverable/export.json]",
    path: "hamh-direct-delivery/BundleValidatorRole",
    reason: "Statement WriteExportRecord allows s3:PutObject on the one key deliverable/export.json of a run. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/deliverable/keep-attempt.json]",
    path: "hamh-direct-delivery/BundleValidatorRole",
    reason: "Statement SecretSpansRecord allows s3:PutObject and s3:GetObject on the one key deliverable/keep-attempt.json of a run, the marker of a keep attempt after a secret repair (issue 1340). The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/deliverable/secret-spans.json]",
    path: "hamh-direct-delivery/BundleValidatorRole",
    reason: "Statement SecretSpansRecord allows s3:PutObject and s3:GetObject on the one key deliverable/secret-spans.json of a run (issue 1340). The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/deliverable/export.json]",
    path: "hamh-direct-delivery/PackagerRole",
    reason: "Statement ReadExportRecord allows s3:GetObject on the one key deliverable/export.json of a run (issue 1340). The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/deliverable/risk.json]",
    path: "hamh-direct-delivery/BundleValidatorRole",
    reason: "Statement WriteRiskRecord allows s3:PutObject on the one key deliverable/risk.json of a run. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/deliverable/verified.bundle*]",
    path: "hamh-direct-delivery/BundleValidatorRole",
    reason: "Statements ReadBundles and WriteVerifiedBundle allow the read and the write of the key deliverable/verified.bundle of a run and of the index of its pack beside it (issue 1527), the bundle bundle-validator accepts for delivery. The run segment is a wildcard because this one function serves every run of the stage; the last wildcard covers the index beside the bundle, `.<SHA-256 of the bundle>.idx`.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/input/repo.bundle]",
    path: "hamh-direct-delivery/BundleValidatorRole",
    reason: "Statement ReadBundles allows s3:GetObject on the git bundles bundle-validator checks: the turn bundles, the saved copies, the recovery copies and the run's input bundle; the agent and turn segments are wildcards because a run has several sessions. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::*]",
    path: "hamh-direct-delivery/PackagerRole",
    reason: "Statement Tracing: the X-Ray actions it allows (PutTraceSegments, PutTelemetryRecords and, for a state machine, the sampling reads) take no resource ARN, so IAM accepts only `*`; they write this principal's own trace data and read nothing else.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/agents/*/turns/*/bundle]",
    path: "hamh-direct-delivery/PackagerRole",
    reason: "Statement ReadBundleAndEvidence allows s3:GetObject on the verified bundle, the evidence and the per-turn records the packager puts into the delivered zip; the agent and turn segments are wildcards because a run has several sessions. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/agents/*/turns/*/gates-red-check.json]",
    path: "hamh-direct-delivery/PackagerRole",
    reason: "Statement ReadBundleAndEvidence allows s3:GetObject on the verified bundle, the evidence and the per-turn records the packager puts into the delivered zip; the agent and turn segments are wildcards because a run has several sessions. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/agents/*/turns/*/gates-session.json]",
    path: "hamh-direct-delivery/PackagerRole",
    reason: "Statement ReadBundleAndEvidence allows s3:GetObject on the verified bundle, the evidence and the per-turn records the packager puts into the delivered zip; the agent and turn segments are wildcards because a run has several sessions. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/agents/*/turns/*/gates-verify-r*.json]",
    path: "hamh-direct-delivery/PackagerRole",
    reason: "Statement ReadBundleAndEvidence allows s3:GetObject on the verified bundle, the evidence and the per-turn records the packager puts into the delivered zip; the agent and turn segments are wildcards because a run has several sessions. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/agents/*/turns/*/gates-verify.json]",
    path: "hamh-direct-delivery/PackagerRole",
    reason: "Statement ReadBundleAndEvidence allows s3:GetObject on the verified bundle, the evidence and the per-turn records the packager puts into the delivered zip; the agent and turn segments are wildcards because a run has several sessions. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/deliverable/*.zip]",
    path: "hamh-direct-delivery/PackagerRole",
    reason: "Statement WriteDeliverableZips allows s3:PutObject on the zip files and the bundles/ folder under a run's deliverable/ only, the files `ham pull` downloads. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/deliverable/bundles/*]",
    path: "hamh-direct-delivery/PackagerRole",
    reason: "Statement WriteDeliverableZips allows s3:PutObject on the zip files and the bundles/ folder under a run's deliverable/ only, the files `ham pull` downloads. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/deliverable/verified.bundle*]",
    path: "hamh-direct-delivery/PackagerRole",
    reason: "Statement ReadBundleAndEvidence allows s3:GetObject on the verified bundle and the index of its pack (issue 1527), the evidence and the per-turn records the packager puts into the delivered zip; the agent and turn segments are wildcards because a run has several sessions. The run segment is a wildcard because this one function serves every run of the stage; the last wildcard covers the index beside the bundle, `.<SHA-256 of the bundle>.idx`.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/evidence/*]",
    path: "hamh-direct-delivery/PackagerRole",
    reason: "Statement ReadBundleAndEvidence allows s3:GetObject on the verified bundle, the evidence and the per-turn records the packager puts into the delivered zip; the agent and turn segments are wildcards because a run has several sessions. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-CB4",
    path: "hamh-direct-delivery/PrCheck",
    reason: "Open: the PR check project names no customer managed KMS key, so CodeBuild uses the AWS managed key for S3; the project writes no artifacts (NO_ARTIFACTS) and its logs go to its own log group, so the AWS managed key covers what CodeBuild itself stores for a build.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::*]",
    path: "hamh-direct-delivery/PrCheckBuildRole",
    reason: "Statement EcrToken allows ecr:GetAuthorizationToken, which takes no resource ARN, so IAM accepts only `*`; the token pulls nothing by itself: statement PullMirror names the one repository prefix the build may pull from.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:codecommit:<region>:<account>:<earlier-repo-prefix>*]",
    path: "hamh-direct-delivery/PrCheckBuildRole",
    reason: "Statements ReadE2eRepositories and ApproveAndComment let the PR check read a pull request's repository and approve or comment on it; statement NeverOverrideMergeEditOrBuild denies every push, merge and rule change. The pattern is the stage's repository-name rule (lib/repo-names.ts, default `hamh-e2e-*`); the entry with the earlier repository prefix covers the repositories a stage made before the rename (lib/stacks/delivery.ts `grantedRepositoryNames`).",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:codecommit:<region>:<account>:hamh-e2e-*]",
    path: "hamh-direct-delivery/PrCheckBuildRole",
    reason: "Statements ReadE2eRepositories and ApproveAndComment let the PR check read a pull request's repository and approve or comment on it; statement NeverOverrideMergeEditOrBuild denies every push, merge and rule change. The pattern is the stage's repository-name rule (lib/repo-names.ts, default `hamh-e2e-*`); the entry with the earlier repository prefix covers the repositories a stage made before the rename (lib/stacks/delivery.ts `grantedRepositoryNames`).",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:ecr:<region>:<account>:repository/hamh-direct-ecr-public/*]",
    path: "hamh-direct-delivery/PrCheckBuildRole",
    reason: "Statement PullMirror allows the pulls of the stage's pull-through mirror of public.ecr.aws only (repository prefix hamh-direct-ecr-public/); the mirror makes one repository per upstream image on the first pull, so the image segment is a wildcard; nothing here pushes an image.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::*]",
    path: "hamh-direct-delivery/RepoGatewayRole",
    reason: "Statement Tracing: the X-Ray actions it allows (PutTraceSegments, PutTelemetryRecords and, for a state machine, the sampling reads) take no resource ARN, so IAM accepts only `*`; they write this principal's own trace data and read nothing else.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:codecommit:<region>:<account>:<earlier-repo-prefix>*]",
    path: "hamh-direct-delivery/RepoGatewayRole",
    reason: "Statements ReadE2eRepositories, PushHarnessBranches and PullRequests let repo-gateway read a run's repository, push the run's branch and open its pull request; the push is bound to refs/heads/harness/* by codecommit:References. The pattern is the stage's repository-name rule (lib/repo-names.ts, default `hamh-e2e-*`); the entry with the earlier repository prefix covers the repositories a stage made before the rename (lib/stacks/delivery.ts `grantedRepositoryNames`).",
  },
  {
    id: "AwsSolutions-SF1",
    path: "hamh-direct-delivery/PrCheckMachine",
    reason: "Open: the pull request check machine (issue 1471) logs no events to CloudWatch Logs; X-Ray tracing is on, the execution history of a Standard machine stays readable in Step Functions, repo-gateway writes one JSON line per pr-check answer after a failed build, and the build writes its own CodeBuild log.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::*]",
    path: "hamh-direct-delivery/PrCheckStartRole",
    reason: "Statement Tracing: the X-Ray actions it allows (PutTraceSegments, PutTelemetryRecords and, for a state machine, the sampling reads) take no resource ARN, so IAM accepts only `*`; they write this principal's own trace data and read nothing else.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:lambda:<region>:<account>:function:hamh-direct-repo-gateway:*]",
    path: "hamh-direct-delivery/PrCheckStartRole",
    reason: "Statement PlanThroughRepoGateway allows lambda:InvokeFunction on the repo-gateway function and its qualified ARNs (`:*` is a version or alias of that one function), because Step Functions invokes a qualified ARN when a task names one.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:codecommit:<region>:<account>:hamh-e2e-*]",
    path: "hamh-direct-delivery/RepoGatewayRole",
    reason: "Statements ReadE2eRepositories, PushHarnessBranches and PullRequests let repo-gateway read a run's repository, push the run's branch and open its pull request; the push is bound to refs/heads/harness/* by codecommit:References. The pattern is the stage's repository-name rule (lib/repo-names.ts, default `hamh-e2e-*`); the entry with the earlier repository prefix covers the repositories a stage made before the rename (lib/stacks/delivery.ts `grantedRepositoryNames`).",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:codecommit:<region>:<account>:hamh-e2e-new-*]",
    path: "hamh-direct-delivery/RepoGatewayRole",
    reason: "Statements CreateNewRepositories, NewRepositoryMain and NewRepositoryDefaultBranch cover the repositories `--new-repo` makes, whose names end in a date; the create needs the four project tags (aws:RequestTag, aws:TagKeys) and the branch create is bound to refs/heads/main by codecommit:References.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:codecommit:<region>:<account>:hamh-e2e-ntier-*]",
    path: "hamh-direct-delivery/RepoGatewayRole",
    reason: "Statements CreateNewRepositories, NewRepositoryMain and NewRepositoryDefaultBranch cover the repositories `--new-repo` makes, whose names end in a date; the create needs the four project tags (aws:RequestTag, aws:TagKeys) and the branch create is bound to refs/heads/main by codecommit:References.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/deliverable/verified.bundle*]",
    path: "hamh-direct-delivery/RepoGatewayRole",
    reason: "Statement ReadVerifiedBundle allows s3:GetObject on the key deliverable/verified.bundle of a run, the bundle repo-gateway pushes, and on the index of its pack beside it (issue 1527), whose name ends in the SHA-256 of the bundle and .idx. The run segment is a wildcard because this one function serves every run of the stage; the last wildcard covers the index beside the bundle, `.<SHA-256 of the bundle>.idx`.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/evidence/risk-model.json]",
    path: "hamh-direct-delivery/RepoGatewayFollowUpPolicy",
    reason: "Statement ReadRiskEvidence allows s3:GetObject on the one key evidence/risk-model.json of a run, which the risk report counts, for the one line of the report in the pull request description. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/evidence/test-report.json]",
    path: "hamh-direct-delivery/RepoGatewayFollowUpPolicy",
    reason: "Statement ReadRiskEvidence allows s3:GetObject on the one key evidence/test-report.json of a run, which the risk report counts, for the one line of the report in the pull request description. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/input/fetch-branches.json]",
    path: "hamh-direct-delivery/RepoGatewayFollowUpPolicy",
    reason: "Statement ReadFetchBranchList allows s3:GetObject on the one key input/fetch-branches.json of a run, the list of branches that run-session writes for the stage step (issue 1479), so the names stay out of the run machine's state. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/input/fetch/*.bundle]",
    path: "hamh-direct-delivery/RepoGatewayRole",
    reason: "Statement StageInputs allows s3:PutObject on the fixed input keys of a run that repo-gateway stages (the repository bundle, its tree, its modes, and the read and fetch bundles), which only that run's worker sessions read. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/input/read/*.bundle]",
    path: "hamh-direct-delivery/RepoGatewayRole",
    reason: "Statement StageInputs allows s3:PutObject on the fixed input keys of a run that repo-gateway stages (the repository bundle, its tree, its modes, and the read and fetch bundles), which only that run's worker sessions read. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/input/repo-modes.yaml]",
    path: "hamh-direct-delivery/RepoGatewayRole",
    reason: "Statement StageInputs allows s3:PutObject on the fixed input keys of a run that repo-gateway stages (the repository bundle, its tree, its modes, and the read and fetch bundles), which only that run's worker sessions read. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/input/repo.bundle]",
    path: "hamh-direct-delivery/RepoGatewayRole",
    reason: "Statement StageInputs allows s3:PutObject on the fixed input keys of a run that repo-gateway stages (the repository bundle, its tree, its modes, and the read and fetch bundles), which only that run's worker sessions read. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/input/tree.json]",
    path: "hamh-direct-delivery/RepoGatewayRole",
    reason: "Statement StageInputs allows s3:PutObject on the fixed input keys of a run that repo-gateway stages (the repository bundle, its tree, its modes, and the read and fetch bundles), which only that run's worker sessions read. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  // hamh-direct-network
  {
    id: "AwsSolutions-IAM4[Policy::arn:<AWS::Partition>:iam::aws:policy/service-role/AWSLambdaBasicExecutionRole]",
    path: "hamh-direct-network/AWS679f53fac002430cb0da5b7982bd2287/ServiceRole/Resource",
    reason: "This is the service role of the CDK's own AwsCustomResource provider function (the FirewallEndpoints read); the CDK attaches the managed policy AWSLambdaBasicExecutionRole, which allows only the function's own CloudWatch log writes, and the stack does not define this role.",
  },
  {
    id: "AwsSolutions-VPC7",
    path: "hamh-direct-network/Vpc",
    reason: "Open: the VPC has no VPC Flow Log; all egress passes the Network Firewall, whose alert and flow logs go to CloudWatch, and Route 53 Resolver query logging is on, but traffic that stays inside the VPC (to the interface endpoints) is not recorded.",
  },
  // hamh-direct-orchestration
  {
    id: "AwsSolutions-SF1",
    path: "hamh-direct-orchestration/Hold",
    reason: "Open: the hold machine logs no events to CloudWatch Logs; X-Ray tracing is on, the execution history of a Standard machine stays readable in Step Functions, and run-session, which its Check state invokes, writes its own JSON log.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::*]",
    path: "hamh-direct-orchestration/HoldRole",
    reason: "Statement Tracing: the X-Ray actions it allows (PutTraceSegments, PutTelemetryRecords and, for a state machine, the sampling reads) take no resource ARN, so IAM accepts only `*`; they write this principal's own trace data and read nothing else.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::<RunSessionFunction.Arn>:*]",
    path: "hamh-direct-orchestration/HoldRole",
    reason: "Statement LookThroughRunSession allows lambda:InvokeFunction on the function and its qualified ARNs (`:*` is a version or alias of that one function), because Step Functions invokes a qualified ARN when a task names one.",
  },
  {
    id: "AwsSolutions-SF1",
    path: "hamh-direct-orchestration/Run",
    reason: "Open: the run machine logs no events to CloudWatch Logs; X-Ray tracing is on, the execution history of a Standard machine stays readable in Step Functions, and the functions its states invoke write their own logs.",
  },
  {
    id: "AwsSolutions-SF1",
    path: "hamh-direct-orchestration/RunEndedMachine",
    reason: "Open: the run-ended machine logs no events to CloudWatch Logs; X-Ray tracing is on, the execution history of a Standard machine stays readable in Step Functions, and run-session, which its state invokes, writes its own JSON log.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::*]",
    path: "hamh-direct-orchestration/RunEndedRole",
    reason: "Statement Tracing: the X-Ray actions it allows (PutTraceSegments, PutTelemetryRecords and, for a state machine, the sampling reads) take no resource ARN, so IAM accepts only `*`; they write this principal's own trace data and read nothing else.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::<RunSessionFunction.Arn>:*]",
    path: "hamh-direct-orchestration/RunEndedRole",
    reason: "Statement RunSessionInvoke allows lambda:InvokeFunction on the function and its qualified ARNs (`:*` is a version or alias of that one function), because Step Functions invokes a qualified ARN when a task names one.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::*]",
    path: "hamh-direct-orchestration/RunRole",
    reason: "Statement Tracing: the X-Ray actions it allows (PutTraceSegments, PutTelemetryRecords and, for a state machine, the sampling reads) take no resource ARN, so IAM accepts only `*`; they write this principal's own trace data and read nothing else.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::<RunSessionFunction.Arn>:*]",
    path: "hamh-direct-orchestration/RunRole",
    reason: "Statement RunSteps allows lambda:InvokeFunction on the function and its qualified ARNs (`:*` is a version or alias of that one function), because Step Functions invokes a qualified ARN when a task names one. The functions are run-session, repo-gateway, bundle-validator and packager, each named exactly.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:lambda:<region>:<account>:function:hamh-direct-bundle-validator:*]",
    path: "hamh-direct-orchestration/RunRole",
    reason: "Statement RunSteps allows lambda:InvokeFunction on the function and its qualified ARNs (`:*` is a version or alias of that one function), because Step Functions invokes a qualified ARN when a task names one. The functions are run-session, repo-gateway, bundle-validator and packager, each named exactly.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:lambda:<region>:<account>:function:hamh-direct-packager:*]",
    path: "hamh-direct-orchestration/RunRole",
    reason: "Statement RunSteps allows lambda:InvokeFunction on the function and its qualified ARNs (`:*` is a version or alias of that one function), because Step Functions invokes a qualified ARN when a task names one. The functions are run-session, repo-gateway, bundle-validator and packager, each named exactly.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:lambda:<region>:<account>:function:hamh-direct-repo-gateway:*]",
    path: "hamh-direct-orchestration/RunRole",
    reason: "Statement RunSteps allows lambda:InvokeFunction on the function and its qualified ARNs (`:*` is a version or alias of that one function), because Step Functions invokes a qualified ARN when a task names one. The functions are run-session, repo-gateway, bundle-validator and packager, each named exactly.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::*]",
    path: "hamh-direct-orchestration/RunSessionRole",
    reason: "Two statements name `*`: PackageTokenBearer allows sts:GetServiceBearerToken, which takes no resource ARN, bounded by the condition sts:AWSServiceName = codeartifact.amazonaws.com, so this role mints the package token outside the microVM (root invariant 2); Tracing allows the X-Ray writes, which take only `*`.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/agents/direct/nonce.enc]",
    path: "hamh-direct-orchestration/RunSessionRole",
    reason: "Statement SessionNonce allows s3:PutObject and s3:GetObject on the one key agents/direct/nonce.enc of a run, the sealed refresh nonce of the run's session. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/agents/direct/turns/*/bundle]",
    path: "hamh-direct-orchestration/RunSessionRole",
    reason: "Statement PinnedAgentOutputs allows s3:GetObjectVersion on three end-of-run objects of a session only (bundle, summary.json, test-report.json), so run-session reads the version agentd recorded; the turn segment varies per session. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/agents/direct/turns/*/summary.json]",
    path: "hamh-direct-orchestration/RunSessionRole",
    reason: "Statement PinnedAgentOutputs allows s3:GetObjectVersion on three end-of-run objects of a session only (bundle, summary.json, test-report.json), so run-session reads the version agentd recorded; the turn segment varies per session. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/agents/direct/turns/*/test-report.json]",
    path: "hamh-direct-orchestration/RunSessionRole",
    reason: "Statement PinnedAgentOutputs allows s3:GetObjectVersion on three end-of-run objects of a session only (bundle, summary.json, test-report.json), so run-session reads the version agentd recorded; the turn segment varies per session. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/agents/direct/turns/*]",
    path: "hamh-direct-orchestration/RunSessionRole",
    reason: "Statement AgentOutputs allows s3:GetObject under agents/direct/turns/ of a run, the outputs agentd writes per session that run-session reads to end a run; the turn and file segments vary per session. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/agents/recovery/turns/*/recovery.bundle]",
    path: "hamh-direct-orchestration/RunSessionRole",
    reason: "Statement RecoveryCopies allows s3:GetObject on the recovery bundles of a run only, which a new session starts from after a lost one; the turn segment varies per session. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/deliverable/changes.json]",
    path: "hamh-direct-orchestration/RunSessionRole",
    reason: "Statement RiskRecords allows s3:GetObject on the two keys deliverable/risk.json and deliverable/changes.json of a run, which bundle-validator writes. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/deliverable/risk.json]",
    path: "hamh-direct-orchestration/RunSessionRole",
    reason: "Statement RiskRecords allows s3:GetObject on the two keys deliverable/risk.json and deliverable/changes.json of a run, which bundle-validator writes. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/evidence/direct.json]",
    path: "hamh-direct-orchestration/RunSessionRole",
    reason: "Statement Evidence allows s3:PutObject and s3:GetObject on the one key evidence/direct.json of a run. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/evidence/risk-model.json]",
    path: "hamh-direct-orchestration/RunSessionRole",
    reason: "Statement RiskModelRecord allows s3:PutObject on the one key evidence/risk-model.json of a run. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/evidence/test-report.json]",
    path: "hamh-direct-orchestration/RunSessionRole",
    reason: "Statement TestReportEvidence allows s3:PutObject and s3:GetObject on the one key evidence/test-report.json of a run. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/input/fetch-branches.json]",
    path: "hamh-direct-orchestration/RunSessionRole",
    reason: "Statement FetchBranchList allows s3:PutObject on the one key input/fetch-branches.json of a run, the list of branches prepare writes for the repo-gateway's stage step (issue 1479), so the names stay out of the run machine's state. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/input/request.json]",
    path: "hamh-direct-orchestration/RunSessionRole",
    reason: "Statements RunInputs and SeriesRequestCopy allow the read and the conditional write of the one key input/request.json of a run (the next run of a series is written by the hold's look). The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/*/slices/*]",
    path: "hamh-direct-orchestration/RunSessionRole",
    reason: "Statement SliceRecords allows s3:PutObject and s3:GetObject under slices/ of a run, the service's own record of each session of the run, outside the folder the microVM writes. The run segment is a wildcard because this one function serves every run of the stage; the rest of the key is one fixed shape.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/??????????????????????????/input/upload/*]",
    path: "hamh-direct-orchestration/RunSessionRole",
    reason: "Statement RemoveRunUploads allows s3:DeleteObject under input/upload/ of one run only, the user's uploaded files that run-session deletes at the run's end; the 26 `?` are the characters of a run id.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:ssm:<region>:<account>:parameter/hamh/direct/worker-python-instances-protocol/v*]",
    path: "hamh-direct-orchestration/RunSessionRole",
    reason: "Statement ImageProtocols allows ssm:GetParameter on the protocol parameters of the worker runtime versions only; the deploy writes one `v<N>` per runtime version it makes, so the version is a wildcard.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:ssm:<region>:<account>:parameter/hamh/direct/worker-python-protocol/v*]",
    path: "hamh-direct-orchestration/RunSessionRole",
    reason: "Statement ImageProtocols allows ssm:GetParameter on the protocol parameters of the worker runtime versions only; the deploy writes one `v<N>` per runtime version it makes, so the version is a wildcard.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::hamh-direct-runtimes:ExportsOutputFnGetAttWorkerPythonAgentRuntimeArn2DA714A7/runtime-endpoint/v*]",
    path: "hamh-direct-orchestration/RunSessionRole",
    reason: "Statement InvokeWorkers allows the invoke and stop of the worker runtime's endpoints: the runtime ARN is exact (imported from the runtimes stack) and `v*` is the numbered endpoint `v<N>` a run pins, which the deploy makes per runtime version.",
  },
  // hamh-direct-packages
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-gomod-<account>/*]",
    path: "hamh-direct-packages/GoModuleFillerRole",
    reason: "Statement PutAndReadStoreObjects allows s3:PutObject and s3:GetObject in the Go module store's own bucket only; the key is a module path chosen by the build that fills the store, and the bucket policy denies a write without If-None-Match and a write by any other principal.",
  },
  {
    id: "AwsSolutions-S1",
    path: "hamh-direct-packages/GoModuleStore",
    reason: "Open: the Go module store has no S3 server access log; it blocks all public access, admits reads only through the stage's S3 gateway endpoint (aws:SourceVpce) and writes only by its filler role, but no record of each object request is kept.",
  },
  {
    id: "AwsSolutions-S10",
    path: "hamh-direct-packages/GoModuleStorePolicy",
    reason: "The policy's first statement DenyInsecureTransport denies s3:* to every principal when aws:SecureTransport is false, on the bucket and its objects; the rule reports it because the policy names the bucket by its name and not by a reference the rule follows.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-toolchain-<account>/*]",
    path: "hamh-direct-packages/ToolchainFillerRole",
    reason: "Statement PutAndReadStoreObjects allows s3:PutObject and s3:GetObject in the toolchain store's own bucket only; the key is an archive name chosen by the build that fills the store, and the bucket policy denies a write without If-None-Match and a write by any other principal.",
  },
  {
    id: "AwsSolutions-S1",
    path: "hamh-direct-packages/ToolchainStore",
    reason: "Open: the toolchain store has no S3 server access log; it blocks all public access, admits reads only through the stage's S3 gateway endpoint (aws:SourceVpce) and writes only by its filler role, but no record of each object request is kept.",
  },
  {
    id: "AwsSolutions-S10",
    path: "hamh-direct-packages/ToolchainStorePolicy",
    reason: "The policy's first statement DenyInsecureTransport denies s3:* to every principal when aws:SecureTransport is false, on the bucket and its objects; the rule reports it because the policy names the bucket by its name and not by a reference the rule follows.",
  },
  // hamh-direct-runtimes
  {
    id: "AwsSolutions-IAM4[Policy::arn:<AWS::Partition>:iam::aws:policy/service-role/AWSLambdaBasicExecutionRole]",
    path: "hamh-direct-runtimes/AWS679f53fac002430cb0da5b7982bd2287/ServiceRole/Resource",
    reason: "This is the service role of the CDK's own AwsCustomResource provider function (the requireMMDSV2 update of the worker runtime); the CDK attaches the managed policy AWSLambdaBasicExecutionRole, which allows only the function's own CloudWatch log writes, and the stack does not define this role.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::*]",
    path: "hamh-direct-runtimes/BuildRole",
    reason: "Statement EcrToken allows ecr:GetAuthorizationToken, which takes no resource ARN, so IAM accepts only `*`; the pushes are bounded by statement PushHarnessImages, which names the two image repositories of the stage.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::<BuildLogs.Arn>:*]",
    path: "hamh-direct-runtimes/BuildRole",
    reason: "Statement OwnLogs allows logs:CreateLogStream and logs:PutLogEvents in the build's own log group only; `:*` covers the log streams CodeBuild creates per build in that group.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:codebuild:<region>:<account>:report-group/hamh-direct-*]",
    path: "hamh-direct-runtimes/BuildRole",
    reason: "Statement BuildReports allows the CodeBuild report actions on report groups whose names start with the stage prefix; CodeBuild names a report group after the project and the buildspec's group, so the end of the name varies.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/builds/out/*]",
    path: "hamh-direct-runtimes/BuildRole",
    reason: "Statement WriteBuildOutputs allows s3:PutObject and s3:GetObject under builds/out/ of the harness bucket only, the outputs each build writes.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/builds/source/*]",
    path: "hamh-direct-runtimes/BuildRole",
    reason: "Statement ReadBuildSources allows s3:GetObject and s3:GetObjectVersion under builds/source/ of the harness bucket only, the source archives the deploy uploads per build.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/engine/cline/*]",
    path: "hamh-direct-runtimes/BuildRole",
    reason: "Statement ReadPromotedCline allows s3:GetObject under engine/cline/ of the harness bucket only, the promoted engine artifact the image build copies in.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::*]",
    path: "hamh-direct-runtimes/WorkerPythonMmdsV2/CustomResourcePolicy/Resource",
    reason: "The third statement of this custom resource policy allows ec2:DescribeSubnets, ec2:DescribeSecurityGroups and ec2:DescribeVpcs, read-only actions that take no resource ARN, granted beside the runtime update whose configuration names the runtime's subnets and security group; the other two statements name the runtime and the passed role exactly.",
  },
  // hamh-direct-security
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:logs:<region>:<account>:log-group:/hamh/direct/bedrock-invocations:log-stream:*]",
    path: "hamh-direct-security/BedrockLoggingRole",
    reason: "Statement WriteInvocationLogs allows logs:CreateLogStream and logs:PutLogEvents in the stage's one invocation-log group only; the streams are created by Bedrock invocation logging, so the stream name is a wildcard.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::*]",
    path: "hamh-direct-security/E2eOtherPrincipalRole",
    reason: "Statement WhoAmI allows sts:GetCallerIdentity, which takes no resource ARN and needs no permission to succeed; the role is a stranger to every run and holds nothing else but its /v1 reads.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:execute-api:<region>:<account>:*/direct/GET/v1/*]",
    path: "hamh-direct-security/E2eOtherPrincipalRole",
    reason: "Statement ReadV1AsAStranger lets the test principal call the GET routes of /v1 and the artifact download route of the stage, which control-api must refuse with 403 for a run of another owner; the API id and the run ids are not known when the role is made.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:execute-api:<region>:<account>:*/direct/POST/v1/runs/*/artifacts/*/download-url]",
    path: "hamh-direct-security/E2eOtherPrincipalRole",
    reason: "Statement ReadV1AsAStranger lets the test principal call the GET routes of /v1 and the artifact download route of the stage, which control-api must refuse with 403 for a run of another owner; the API id and the run ids are not known when the role is made.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::*]",
    path: "hamh-direct-security/RuntimeBaseRole",
    reason: "Two statements name `*`: EcrToken allows ecr:GetAuthorizationToken, which takes no resource ARN (statement PullOwnImages names the one image repository); RuntimeMetrics allows cloudwatch:PutMetricData, bounded by cloudwatch:namespace = bedrock-agentcore.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:logs:<region>:<account>:log-group:/aws/bedrock-agentcore/runtimes/hamh_direct_*:log-stream:*]",
    path: "hamh-direct-security/RuntimeBaseRole",
    reason: "Statement OwnLogStreams allows logs:CreateLogStream and logs:PutLogEvents in the log groups of the stage's own runtimes only; AgentCore names the group after the runtime id and makes a stream per session.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:logs:<region>:<account>:log-group:/aws/bedrock-agentcore/runtimes/hamh_direct_*]",
    path: "hamh-direct-security/RuntimeBaseRole",
    reason: "Statement OwnLogGroups allows logs:CreateLogGroup and logs:DescribeLogStreams on the log groups of the stage's own runtimes only; AgentCore names the group after the runtime id it makes (hamh_direct_ plus a suffix).",
  },
  {
    id: "AwsSolutions-IAM5[Resource::*]",
    path: "hamh-direct-security/WorkerSessionRole",
    reason: "Statement InvokeMantleCeiling allows bedrock-mantle:CreateInference, which takes no resource ARN, bounded by aws:RequestedRegion to the three inference Regions; this role is a ceiling: the session policy each session gets (crates/dispatcher/src/policy.rs) grants it only for an aws-mantle model.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:bedrock:::foundation-model/*]",
    path: "hamh-direct-security/WorkerSessionRole",
    reason: "Statement InvokeModelsCeiling is the ceiling of the model invocations of every session; the session policy each session gets (crates/dispatcher/src/policy.rs, LeasedModel) narrows it to the leased model's inference profile and foundation models; the role also denies every call without the run and agent tags or from outside the worker network.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:bedrock:<region>::foundation-model/*]",
    path: "hamh-direct-security/WorkerSessionRole",
    reason: "Statement InvokeModelsCeiling is the ceiling of the model invocations of every session; the session policy each session gets (crates/dispatcher/src/policy.rs, LeasedModel) narrows it to the leased model's inference profile and foundation models; the role also denies every call without the run and agent tags or from outside the worker network.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:bedrock:<region>:<account>:application-inference-profile/*]",
    path: "hamh-direct-security/WorkerSessionRole",
    reason: "Statement InvokeModelsCeiling is the ceiling of the model invocations of every session; the session policy each session gets (crates/dispatcher/src/policy.rs, LeasedModel) narrows it to the leased model's inference profile and foundation models; the role also denies every call without the run and agent tags or from outside the worker network.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:bedrock:<region>:<account>:inference-profile/*]",
    path: "hamh-direct-security/WorkerSessionRole",
    reason: "Statement InvokeModelsCeiling is the ceiling of the model invocations of every session; the session policy each session gets (crates/dispatcher/src/policy.rs, LeasedModel) narrows it to the leased model's inference profile and foundation models; the role also denies every call without the run and agent tags or from outside the worker network.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:bedrock:<region-3>::foundation-model/*]",
    path: "hamh-direct-security/WorkerSessionRole",
    reason: "Statement InvokeModelsCeiling is the ceiling of the model invocations of every session; the session policy each session gets (crates/dispatcher/src/policy.rs, LeasedModel) narrows it to the leased model's inference profile and foundation models; the role also denies every call without the run and agent tags or from outside the worker network.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:bedrock:<region-3>:<account>:application-inference-profile/*]",
    path: "hamh-direct-security/WorkerSessionRole",
    reason: "Statement InvokeModelsCeiling is the ceiling of the model invocations of every session; the session policy each session gets (crates/dispatcher/src/policy.rs, LeasedModel) narrows it to the leased model's inference profile and foundation models; the role also denies every call without the run and agent tags or from outside the worker network.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:bedrock:<region-3>:<account>:inference-profile/*]",
    path: "hamh-direct-security/WorkerSessionRole",
    reason: "Statement InvokeModelsCeiling is the ceiling of the model invocations of every session; the session policy each session gets (crates/dispatcher/src/policy.rs, LeasedModel) narrows it to the leased model's inference profile and foundation models; the role also denies every call without the run and agent tags or from outside the worker network.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:bedrock:<region-2>::foundation-model/*]",
    path: "hamh-direct-security/WorkerSessionRole",
    reason: "Statement InvokeModelsCeiling is the ceiling of the model invocations of every session; the session policy each session gets (crates/dispatcher/src/policy.rs, LeasedModel) narrows it to the leased model's inference profile and foundation models; the role also denies every call without the run and agent tags or from outside the worker network.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:bedrock:<region-2>:<account>:application-inference-profile/*]",
    path: "hamh-direct-security/WorkerSessionRole",
    reason: "Statement InvokeModelsCeiling is the ceiling of the model invocations of every session; the session policy each session gets (crates/dispatcher/src/policy.rs, LeasedModel) narrows it to the leased model's inference profile and foundation models; the role also denies every call without the run and agent tags or from outside the worker network.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:bedrock:<region-2>:<account>:inference-profile/*]",
    path: "hamh-direct-security/WorkerSessionRole",
    reason: "Statement InvokeModelsCeiling is the ceiling of the model invocations of every session; the session policy each session gets (crates/dispatcher/src/policy.rs, LeasedModel) narrows it to the leased model's inference profile and foundation models; the role also denies every call without the run and agent tags or from outside the worker network.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:execute-api:<region>:<account>:*/*/POST/internal/*]",
    path: "hamh-direct-security/WorkerSessionRole",
    reason: "Statement InternalApi allows execute-api:Invoke on POST /internal/* only; that API is private, and its resource policy admits only this role through the stage's execute-api endpoint (aws:SourceVpce).",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/<aws:PrincipalTag/run>/agents/<aws:PrincipalTag/agent>/*]",
    path: "hamh-direct-security/WorkerSessionRole",
    reason: "Statement ReadWriteOwnAgentPrefix allows the read and write of the session's own folder only: the run and agent segments are the aws:PrincipalTag/run and aws:PrincipalTag/agent session tags, and a bucket policy Deny keeps it out of the research folder.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/<aws:PrincipalTag/run>/agents/direct/turns/*/snapshot.bundle]",
    path: "hamh-direct-security/WorkerSessionRole",
    reason: "Statement ReadRecoveryCopies allows s3:GetObject on the recovery copies and saved copies of the session's own run only: the run segment is the aws:PrincipalTag/run session tag, and the turn segment varies per session.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/<aws:PrincipalTag/run>/agents/recovery/*]",
    path: "hamh-direct-security/WorkerSessionRole",
    reason: "Statement ReadRecoveryCopies allows s3:GetObject under agents/recovery/ of the session's own run only, the files read back from the storage of a stopped session: the run segment is bound to the aws:PrincipalTag/run session tag, and the session policy of a read (crates/dispatcher/src/policy.rs, recovery_policy) narrows the credentials of that read to the few objects it names.",
  },
  {
    id: "AwsSolutions-IAM5[Resource::arn:aws:s3:::hamh-direct-harness-<account>/runs/<aws:PrincipalTag/run>/input/*]",
    path: "hamh-direct-security/WorkerSessionRole",
    reason: "Statement ReadRunInputs allows s3:GetObject under input/ of the session's own run only: the run segment is the aws:PrincipalTag/run session tag the minter sets.",
  },
];
