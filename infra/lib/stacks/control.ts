// Control stack: the private /internal
// REST API on the worker-VPC execute-api endpoint, backed by worker-api, and the public /v1 REST
// API (AWS_IAM, this account only, never a worker session), backed by control-api.
import { createHash } from "node:crypto";
import { CfnOutput, Stack, type StackProps } from "aws-cdk-lib";
import * as apigw from "aws-cdk-lib/aws-apigateway";
import * as iam from "aws-cdk-lib/aws-iam";
import * as lambda from "aws-cdk-lib/aws-lambda";
import * as logs from "aws-cdk-lib/aws-logs";
import * as assets from "aws-cdk-lib/aws-s3-assets";
import type { Construct } from "constructs";
import {
  ACCOUNT, CONTROLLER_PRINCIPALS, DEFAULT_ENGINE, DEFAULT_MODEL, ENGINE_POLICY_VERSION, OPENCODE_DEFAULT_MODEL, INFERENCE_REGIONS, names, OPERATOR_PRINCIPALS, REPO_NAMES, type ResearchAlarmSettings, type ResearchProvider, RUN_ENGINE, RUN_ENGINE_SET, type StageConfig,
} from "../config.ts";
import type { DataStack } from "./data.ts";
import type { NetworkStack } from "./network.ts";
import { RESEARCH_ROUTES, ResearchRoute } from "./research.ts";
import { TEST_AUTHORITY_LEVEL, TEST_AUTHORITY_VAR } from "../test-authority.ts";
import type { SecurityStack } from "./security.ts";

/**
 * The routes of the private /internal API. `report-complete` (issue 1527) ends the test report that runs after its turn-complete. Four are message control: agentd reports its session, claims a
 * message before it sends it, seals the run and reports the outcome. `message-history` is the read a worker asks at the start
 * of a session: the user's messages that were delivered in earlier sessions of the run. Flat names, one resource each, like the first
 * four. A new route needs no IAM statement: the worker-session role and the Lambda permission name `POST /internal/*`, and worker-api's
 * role already reads the table.
 */
export const INTERNAL_ROUTES = [
  "creds", "heartbeat", "turn-complete", "report-complete", "events",
  "message-session", "message-claim", "message-seal", "message-outcome", "message-history",
] as const;

/**
 * A deployment's logical ID, suffixed with a hash of what it snapshots (routes and resource policy):
 * API Gateway applies a changed resource policy only when the API is deployed again, so an edit must
 * make CloudFormation create a new deployment and repoint the stage.
 */
function deploymentId(stack: Stack, base: string, snapshot: { routes: string[]; policy: unknown }): string {
  return base + createHash("sha256").update(JSON.stringify(stack.resolve(snapshot))).digest("hex").slice(0, 8);
}

/** The resource of both API policies: a resource policy governs only its own API, so the API ID
 * wildcard names every stage, method and path of this API, as the `execute-api:/*` shorthand did
 * (Access Analyzer rejects the shorthand as MISSING_ARN_FIELD). */
const thisApi = (region: string) => `arn:aws:execute-api:${region}:${ACCOUNT}:*/*`;
/** A run id in an IAM pattern: a ULID is 26 characters, and `?` matches one (issue 1146). */
const RUN_ID = "?".repeat(26);

export interface ControlStackProps extends StackProps {
  cfg: StageConfig;
  network: NetworkStack;
  security: SecurityStack;
  data: DataStack;
  /** Directory holding `worker-api/bootstrap` (cargo lambda build output). */
  lambdaDir: string;
  /** The research route's search provider; already judged against the stage kind by `buildApp`. */
  researchProvider: ResearchProvider;
  /** The settings of the Tavily key alarms, resolved by `buildApp`. */
  researchAlarms: ResearchAlarmSettings;
  /** Issue 773: the stage's test-account authority, resolved by `buildApp` (lib/test-authority.ts `resolveTestAuthority`). Absent or false: no variable. */
  testAuthority?: boolean;
}

export class ControlStack extends Stack {
  readonly internalApiId: string;
  /** Base URL agentd calls: https://<api>.execute-api.<region>.amazonaws.com/<stage> */
  readonly internalApiUrl: string;
  /** Base URL ham calls: https://<api>.execute-api.<region>.amazonaws.com/<stage> (routes under /v1). */
  readonly v1ApiUrl: string;

  constructor(scope: Construct, id: string, props: ControlStackProps) {
    super(scope, id, props);
    const { cfg, network, security, data } = props;
    const p = cfg.prefix;
    const region = this.region;
    const workerSessionRoleName = names.role(cfg, "harness-worker-session");
    // By naming convention: no cross-stack reference, and the template names the role it trusts.
    const workerSessionRoleArn = `arn:aws:iam::${ACCOUNT}:role/${workerSessionRoleName}`;

    const fnName = `${p}-worker-api`;
    const fnLogs = new logs.CfnLogGroup(this, "WorkerApiLogs", { logGroupName: `/aws/lambda/${fnName}`, retentionInDays: cfg.logRetentionDays });
    const role = new iam.CfnRole(this, "WorkerApiRole", {
      roleName: names.role(cfg, "worker-api"),
      assumeRolePolicyDocument: {
        Version: "2012-10-17",
        Statement: [{ Effect: "Allow", Principal: { Service: "lambda.amazonaws.com" }, Action: "sts:AssumeRole" }],
      },
      policies: [{
        policyName: "worker-api",
        policyDocument: {
          Version: "2012-10-17",
          Statement: [
            { Sid: "HarnessTable", Effect: "Allow", Action: ["dynamodb:GetItem", "dynamodb:UpdateItem", "dynamodb:BatchWriteItem", "dynamodb:Query"],
              Resource: `arn:aws:dynamodb:${region}:${ACCOUNT}:table/${names.table(cfg)}` },
            // Issue 309: the events go through the shard's one append point, a TransactWriteItems whose event puts IAM authorizes as PutItem:
            // on the event partitions only. A run on an older worker image has a behind event stored with one create-only PutItem, in the
            // same partitions. BatchWriteItem above stays for this release: a worker-api of the earlier release writes events with it until
            // the deploy replaces it.
            { Sid: "EventAppend", Effect: "Allow", Action: ["dynamodb:PutItem"],
              Resource: `arn:aws:dynamodb:${region}:${ACCOUNT}:table/${names.table(cfg)}`,
              Condition: { "ForAllValues:StringLike": { "dynamodb:LeadingKeys": ["EVT#*"] } } },
            { Sid: "DataKeyThroughDynamoDb", Effect: "Allow", Action: ["kms:Decrypt", "kms:GenerateDataKey", "kms:DescribeKey"],
              Resource: security.dataKeyArn, Condition: { StringEquals: { "kms:ViaService": `dynamodb.${region}.amazonaws.com` } } },
            { Sid: "MintWorkerSessions", Effect: "Allow", Action: ["sts:AssumeRole", "sts:TagSession", "sts:SetSourceIdentity"],
              Resource: workerSessionRoleArn },
            { Sid: "OwnLogs", Effect: "Allow", Action: ["logs:CreateLogStream", "logs:PutLogEvents"], Resource: `${fnLogs.attrArn}` },
            { Sid: "Tracing", Effect: "Allow", Action: ["xray:PutTraceSegments", "xray:PutTelemetryRecords"], Resource: "*" },
            // Dispatched turns: run-session encrypts each task token under {run, agent, turn}.
            { Sid: "TurnTokens", Effect: "Allow", Action: ["kms:Decrypt"], Resource: security.dataKeyArn,
              Condition: { "ForAllValues:StringEquals": { "kms:EncryptionContextKeys": ["run", "agent", "turn"] } } },
            // The turn is dispatched by the one machine `run`.
            { Sid: "TurnCallbacks", Effect: "Allow", Action: ["states:SendTaskSuccess", "states:SendTaskHeartbeat"],
              Resource: ["run"].map((m) => `arn:aws:states:${region}:${ACCOUNT}:stateMachine:${names.stateMachine(cfg, m)}`) },
          ],
        },
      }],
    });

    const code = new assets.Asset(this, "WorkerApiCode", { path: `${props.lambdaDir}/worker-api` });
    const fn = new lambda.CfnFunction(this, "WorkerApi", {
      functionName: fnName, runtime: "provided.al2023", architectures: ["arm64"], handler: "bootstrap",
      role: role.attrArn, memorySize: 256, timeout: 28,
      code: { s3Bucket: code.s3BucketName, s3Key: code.s3ObjectKey },
      tracingConfig: { mode: "Active" },
      loggingConfig: { logGroup: fnLogs.ref, logFormat: "JSON" },
      environment: { variables: {
        TABLE_NAME: data.tableName, WORKER_SESSION_ROLE_ARN: workerSessionRoleArn, WORKER_SESSION_ROLE_NAME: workerSessionRoleName,
        // A turn-complete may name only the caller's own turn bundle in this bucket (sweep SW-67).
        HARNESS_BUCKET: data.bucketName,
      } },
    });

    const internalPolicy = {
      Version: "2012-10-17",
      Statement: [
        { Sid: "WorkerSessionsThroughTheWorkerEndpoint", Effect: "Allow", Principal: "*", Action: "execute-api:Invoke",
          Resource: thisApi(region),
          Condition: {
            StringEquals: { "aws:SourceVpce": network.executeApiEndpointId },
            ArnEquals: { "aws:PrincipalArn": workerSessionRoleArn },
          } },
        { Sid: "NothingFromOtherEndpoints", Effect: "Deny", Principal: "*", Action: "execute-api:Invoke", Resource: thisApi(region),
          Condition: { StringNotEquals: { "aws:SourceVpce": network.executeApiEndpointId } } },
      ],
    };
    const api = new apigw.CfnRestApi(this, "InternalApi", {
      name: `${p}-internal`,
      description: `${p} private /internal API for agentd (creds, heartbeat, turn-complete, events, message-session, message-claim, message-seal, message-outcome, message-history, research)`,
      endpointConfiguration: { types: ["PRIVATE"], vpcEndpointIds: [network.executeApiEndpointId] },
      policy: internalPolicy,
    });
    this.internalApiId = api.ref;

    const internal = new apigw.CfnResource(this, "Internal", { restApiId: api.ref, parentId: api.attrRootResourceId, pathPart: "internal" });
    const methods = INTERNAL_ROUTES.map((route) => {
      const res = new apigw.CfnResource(this, `Route-${route}`, { restApiId: api.ref, parentId: internal.ref, pathPart: route });
      return new apigw.CfnMethod(this, `Post-${route}`, {
        restApiId: api.ref, resourceId: res.ref, httpMethod: "POST", authorizationType: "AWS_IAM",
        integration: {
          type: "AWS_PROXY", integrationHttpMethod: "POST",
          uri: `arn:aws:apigateway:${region}:lambda:path/2015-03-31/functions/${fn.attrArn}/invocations`,
        },
      });
    });

    new lambda.CfnPermission(this, "ApiInvokesWorkerApi", {
      action: "lambda:InvokeFunction", functionName: fn.ref, principal: "apigateway.amazonaws.com",
      sourceArn: `arn:aws:execute-api:${region}:${ACCOUNT}:${api.ref}/*/POST/internal/*`,
    });

    // Five more routes below /internal/research/, served by research-api (not worker-api); their resources, functions, table
    // and secret are a construct of this stack (infra/lib/stacks/research.ts).
    const research = new ResearchRoute(this, "Research", {
      cfg, security, data, lambdaDir: props.lambdaDir, provider: props.researchProvider, alarms: props.researchAlarms, workerSessionRoleName, api, internal,
    });
    const deployment = new apigw.CfnDeployment(this, deploymentId(this, "InternalDeployment", {
      routes: [...INTERNAL_ROUTES.map((r) => `POST /internal/${r}`), ...RESEARCH_ROUTES.map((r) => `POST /internal/research/${r}`)],
      policy: internalPolicy,
    }), { restApiId: api.ref, description: "internal routes" });
    for (const m of [...methods, ...research.methods]) deployment.addResourceDependency(m);
    // No access or execution logs here: both need the account-wide API Gateway CloudWatch role, an
    // account setting forbids changing. worker-api writes one access line per request.
    const stage = new apigw.CfnStage(this, "InternalStage", {
      restApiId: api.ref, deploymentId: deployment.ref, stageName: cfg.stage, tracingEnabled: true,
    });
    this.internalApiUrl = `https://${api.ref}.execute-api.${region}.amazonaws.com/${stage.stageName}`;
    new CfnOutput(this, "InternalApiId", { value: api.ref, description: "private /internal REST API id" });
    new CfnOutput(this, "InternalApiUrl", { value: this.internalApiUrl, description: "base URL agentd posts /internal/* to" });

    this.v1ApiUrl = this.publicApi(props, workerSessionRoleArn);
    new CfnOutput(this, "V1ApiUrl", { value: this.v1ApiUrl, description: "base URL ham signs /v1/* requests to" });
    new CfnOutput(this, "RepoNames", { value: REPO_NAMES.join(","), description: "the repository names a run may open a pull request in (setup.sh reads this rule to preserve it during an update)" });
    if (DEFAULT_MODEL) {
      new CfnOutput(this, "DefaultModel", { value: DEFAULT_MODEL, description: "the stage's own default model (setup.sh reads it to keep it during an update)" });
    }
    if (CONTROLLER_PRINCIPALS) {
      new CfnOutput(this, "ControllerPrincipals", { value: CONTROLLER_PRINCIPALS, description: "the stage's controller roles (setup.sh reads them to keep them during an update)" });
    }
    if (DEFAULT_ENGINE) {
      new CfnOutput(this, "DefaultEngine", { value: DEFAULT_ENGINE, description: "the stage's own default engine (setup.sh reads it to keep it during an update)" });
    }
    if (OPENCODE_DEFAULT_MODEL) {
      new CfnOutput(this, "OpenCodeDefaultModel", {
        value: OPENCODE_DEFAULT_MODEL,
        description: "the stage's own default model for OpenCode (setup.sh reads it to keep it during an update)",
      });
    }
  }

  /** The /v1 API and control-api; returns the stage base URL. */
  private publicApi(props: ControlStackProps, workerSessionRoleArn: string): string {
    const { cfg, security } = props;
    const p = cfg.prefix;
    const region = this.region;
    const table = `arn:aws:dynamodb:${region}:${ACCOUNT}:table/${names.table(cfg)}`;
    const bucket = names.bucket(cfg);
    // By naming convention, like the worker-session role: the orchestration stack creates it.
    const runStateMachineArn = `arn:aws:states:${region}:${ACCOUNT}:stateMachine:${names.stateMachine(cfg, "run")}`;
    // The helper function, by naming convention like the state machine above: the orchestration stack creates it.
    const runSessionFunction = `${p}-run-session`;
    const runSessionFunctionArn = `arn:aws:lambda:${region}:${ACCOUNT}:function:${runSessionFunction}`;
    // Issue 1336: the repo-gateway that the start check reads a base branch through, by the delivery stack's naming convention (`<prefix>-<name>`,
    // the ARN the orchestration stack passes the run machine).
    const repoGatewayFunction = `${p}-repo-gateway`;
    const repoGatewayFunctionArn = `arn:aws:lambda:${region}:${ACCOUNT}:function:${repoGatewayFunction}`;
    const healthPartitions = {
      "ForAllValues:StringLike": { "dynamodb:LeadingKeys": INFERENCE_REGIONS.map((r) => `HEALTH#${r}#*`) },
    };
    const fnName = `${p}-control-api`;
    // Issue 54: the role the download links of a run's deliverables and evidence are signed with. The Lambda environment's credentials report
    // no expiry, so a link signed with them cannot say when it stops working; control-api assumes this role for an hour (the most role chaining
    // allows), keeps the credentials and names their expiry in the answer (crates/control-api/src/signer.rs). Only the control-api role may
    // assume it, by the ARN of the role this stack makes below. IAM refuses a trust whose principal role does not exist yet, and an ARN string
    // orders nothing, so the signer depends on the control-api role (the control-api role names the signer only as a string). Its one read is the presigning grant; control-api reads the same prefixes itself (the head, `ham continue`), so its own role keeps
    // PresignArtifacts too.
    const controlRoleArn = `arn:aws:iam::${ACCOUNT}:role/${names.role(cfg, "control-api")}`;
    const signerRoleName = names.role(cfg, "download-signer");
    const signerRoleArn = `arn:aws:iam::${ACCOUNT}:role/${signerRoleName}`;
    const presignArtifacts = { Sid: "PresignArtifacts", Effect: "Allow", Action: ["s3:GetObject"],
      Resource: [`arn:aws:s3:::${bucket}/runs/*/deliverable/*`, `arn:aws:s3:::${bucket}/runs/*/evidence/*`] };
    const signer = new iam.CfnRole(this, "DownloadSigner", {
      roleName: signerRoleName,
      maxSessionDuration: 3600,
      assumeRolePolicyDocument: {
        Version: "2012-10-17",
        Statement: [{ Effect: "Allow", Principal: { AWS: controlRoleArn }, Action: "sts:AssumeRole" }],
      },
      policies: [{
        policyName: "download-signer",
        policyDocument: {
          Version: "2012-10-17",
          Statement: [
            presignArtifacts,
            // The bucket is encrypted with the data key: a GET through a presigned URL decrypts with the signer's permission.
            { Sid: "DataKeyThroughS3", Effect: "Allow", Action: ["kms:Decrypt"], Resource: security.dataKeyArn,
              Condition: { StringEquals: { "kms:ViaService": `s3.${region}.amazonaws.com` } } },
          ],
        },
      }],
    });
    const fnLogs = new logs.CfnLogGroup(this, "ControlApiLogs", { logGroupName: `/aws/lambda/${fnName}`, retentionInDays: cfg.logRetentionDays });
    const role = new iam.CfnRole(this, "ControlApiRole", {
      roleName: names.role(cfg, "control-api"),
      assumeRolePolicyDocument: {
        Version: "2012-10-17",
        Statement: [{ Effect: "Allow", Principal: { Service: "lambda.amazonaws.com" }, Action: "sts:AssumeRole" }],
      },
      policies: [{
        policyName: "control-api",
        policyDocument: {
          Version: "2012-10-17",
          Statement: [
            // PutItem covers the idempotency claim and each item of the run-start transaction.
            { Sid: "HarnessTable", Effect: "Allow", Action: ["dynamodb:PutItem", "dynamodb:GetItem", "dynamodb:Query"], Resource: table },
            { Sid: "RunsByOwner", Effect: "Allow", Action: ["dynamodb:Query"], Resource: `${table}/index/GSI1` },
            // Issue 1361: `GET /v1/admin/runs` (ham-admin runs list, operator principals only) reads the runs of every owner with one Scan of
            // GSI1. The index holds only Run items, which the role already reads one by one with GetItem: no new data. No Scan of the table.
            { Sid: "OperatorRunList", Effect: "Allow", Action: ["dynamodb:Scan"], Resource: `${table}/index/GSI1` },
            // ham-admin repos allow|deny and ham doctor: the entries and their listing.
            { Sid: "RepositoryAllowlist", Effect: "Allow", Action: ["dynamodb:UpdateItem", "dynamodb:DeleteItem", "dynamodb:BatchGetItem"],
              Resource: table, Condition: { "ForAllValues:StringLike": { "dynamodb:LeadingKeys": ["REPOALLOW#*"] } } },
            { Sid: "RunRequests", Effect: "Allow", Action: ["s3:PutObject"], Resource: `arn:aws:s3:::${bucket}/runs/*/input/request.json` },
            // `POST /v1/runs/{runId}/retry` starts a blocked run again with the request it was started with. That object is the one full
            // copy of the request, and the role wrote it but could not read it. The route checks that the caller owns the run before it reads
            // (IAM cannot name the caller's runs). The same key as RunRequests, a read only: no other object of the input prefix.
            { Sid: "ReadRunRequests", Effect: "Allow", Action: ["s3:GetObject"], Resource: `arn:aws:s3:::${bucket}/runs/*/input/request.json` },
            // Whether the source run delivered a bundle is asked by a listing whose prefix is the key itself. A GET of an
            // absent key is 403 for a role that may not list the bucket (404 only for one that may), so a run that delivered nothing would look
            // like an outage. The condition lets the role list the prefixes of that one key and nothing else; the read of the key stays
            // under PresignArtifacts.
            { Sid: "ListDeliveredHead", Effect: "Allow", Action: ["s3:ListBucket"], Resource: `arn:aws:s3:::${bucket}`,
              Condition: { StringLike: { "s3:prefix": ["runs/*/deliverable/verified.bundle"] } } },
            // Issue 1146 (protocol 1.74.0): the files of `--attach` that do not fit in one request. `ham` PUTs each one through a URL this role
            // presigns, so the PUT carries this role's permission: one file under a run's own input, and nothing else of the input prefix. A run
            // id is a ULID of 26 characters, so 26 `?` fix the shape of the path where `*` would also match a slash. The route checks that the
            // caller owns the run (IAM cannot name the caller's runs) and signs each PUT's length, SHA-256 and `If-None-Match: *`.
            { Sid: "UploadRunFiles", Effect: "Allow", Action: ["s3:PutObject"], Resource: `arn:aws:s3:::${bucket}/runs/${RUN_ID}/input/upload/*` },
            // Issue 1176: the PUT of a start that still waits signs the tag hamh-upload=waiting, and the route sets hamh-upload=started on each file
            // before the run starts; a PUT with x-amz-tagging and the tagging call both need PutObjectTagging. Review of issue 1176: a 202 reads the
            // tag set of the files that are there (GetObjectTagging reads no byte of the file) and gives the waiting tag to the files a stage before
            // issue 1176 took with none. The same keys as UploadRunFiles.
            { Sid: "TagRunUploads", Effect: "Allow", Action: ["s3:GetObjectTagging", "s3:PutObjectTagging"], Resource: `arn:aws:s3:::${bucket}/runs/${RUN_ID}/input/upload/*` },
            // Protocol 1.90.0 (issue 1393): the on-failure destination of the repo-gateway's asynchronous invoke (crates/control-api/src/stage_failed.rs)
            // writes the failure text at the bundle key of the message whose branch the gateway could not stage, only where no object is, the
            // object agentd reads. One key shape: a run id and a message id are ULIDs of 26 characters. GetObject on the same one key: a failure
            // record delivered again reads the first bytes of the object there (`Blobs::read_prefix`), its own text of an earlier delivery or the
            // gateway's bundle.
            { Sid: "FailedStageText", Effect: "Allow", Action: ["s3:PutObject", "s3:GetObject"], Resource: `arn:aws:s3:::${bucket}/runs/${RUN_ID}/input/fetch/m-${RUN_ID}.bundle` },
            // Whether each file is there, with its size, is asked by one listing of that prefix: the route never reads the user's file.
            { Sid: "ListRunUploads", Effect: "Allow", Action: ["s3:ListBucket"], Resource: `arn:aws:s3:::${bucket}`,
              Condition: { StringLike: { "s3:prefix": [`runs/${RUN_ID}/input/upload/`] } } },
            // A presigned download URL carries the permissions of the role that signs it; never runs/*/hidden/*. The download links of
            // the deliverables and the evidence are signed by DownloadSigner (issue 54); this role keeps the read for its own reads of them
            // (the head, `ham continue`) and for a stage whose function names no signer.
            presignArtifacts,
            // Issue 54: the one role this role may assume, the signer of the download links.
            { Sid: "AssumeDownloadSigner", Effect: "Allow", Action: ["sts:AssumeRole"], Resource: signerRoleArn },
            // The transcript route reads the stored conversation of a run its caller owns. The chunks sit in a prefix the
            // worker's engine can also write, so the grant is exactly the direct agent's first-turn transcript prefix: GetObject on its chunk
            // objects, and ListBucket only for a prefix inside it (the route lists with StartAfter; any other prefix is refused). No write,
            // no delete, no version read. The route checks ownership before it reads (IAM cannot name the caller's runs).
            { Sid: "ReadTranscriptChunks", Effect: "Allow", Action: ["s3:GetObject"],
              Resource: `arn:aws:s3:::${bucket}/runs/*/agents/direct/turns/1/transcript/*` },
            { Sid: "ListTranscriptPrefix", Effect: "Allow", Action: ["s3:ListBucket"], Resource: `arn:aws:s3:::${bucket}`,
              Condition: { StringLike: { "s3:prefix": ["runs/*/agents/direct/turns/1/transcript/*"] } } },
            // The work in progress. POST /v1/runs/{runId}/snapshot/download-url reads the snapshot record and the first bytes
            // of the bundle and presigns the bundle, so the role may get these two objects of the direct agent and nothing else under
            // agents/ (the summary, the stop digests, the nonce, the final bundle and a future transcript stay closed to it).
            // s3:GetObjectVersion on the same two keys: the URL is pinned to the version whose header the route checked, so a bundle
            // agentd overwrites meanwhile (every 15 seconds by default while the files change) does not break a slow download; the bucket keeps noncurrent versions 30 days.
            { Sid: "SnapshotDownload", Effect: "Allow", Action: ["s3:GetObject", "s3:GetObjectVersion"],
              // Each session of a run keeps its own snapshot under turns/n/, and the route reads the newest one. `?` is one
              // character: the turns 1 to 9, 10 to 99 and 100 to 256 need one pattern each, with no wildcard that spans a path (the test
              // `b776w_the_snapshot_download_grant_names_every_turn_number_up_to_the_session_count` reads the digit count of MAX_SLICES).
              Resource: [`arn:aws:s3:::${bucket}/runs/*/agents/direct/turns/?/snapshot.bundle`,
                `arn:aws:s3:::${bucket}/runs/*/agents/direct/turns/?/snapshot.json`,
                `arn:aws:s3:::${bucket}/runs/*/agents/direct/turns/??/snapshot.bundle`,
                `arn:aws:s3:::${bucket}/runs/*/agents/direct/turns/??/snapshot.json`,
                `arn:aws:s3:::${bucket}/runs/*/agents/direct/turns/???/snapshot.bundle`,
                `arn:aws:s3:::${bucket}/runs/*/agents/direct/turns/???/snapshot.json`,
                // The files the service read back from the storage of a stopped session, one object per session, written once
                // by the worker of the read. The same route serves them: as the run's newest copy when the service chose them, and
                // by the number of their session (`?readBack=<n>`) whether it used them or not. The same three patterns, for the
                // same reason (`b854_the_recovery_download_grant_names_every_turn_number`); nothing else under agents/recovery/.
                `arn:aws:s3:::${bucket}/runs/*/agents/recovery/turns/?/recovery.bundle`,
                `arn:aws:s3:::${bucket}/runs/*/agents/recovery/turns/??/recovery.bundle`,
                `arn:aws:s3:::${bucket}/runs/*/agents/recovery/turns/???/recovery.bundle`,
                // A saved copy may hold what the run changed and leave out what the bundle the run started from holds. For a
                // client that takes both parts the route reads the first byte of that one object (its size, ETag and version) and signs a
                // GET of that version beside the copy's. ListSnapshot below names the key too: the route asks whether the base is there by
                // a listing, and serves the copy alone when it is not (`b860 the snapshot download grant names the bundle a run started from`).
                `arn:aws:s3:::${bucket}/runs/*/input/repo.bundle`] },
            // Whether a snapshot object exists is asked by a listing whose prefix is the key itself (`Blobs::exists`), as for the
            // delivered head above: a GET of an absent key is 403 for a role that may not list the bucket, so a run without a copy of its work, and
            // a run whose newest session has saved none yet, would answer 503 and never "no copy". The role may list the prefixes of exactly the
            // keys SnapshotDownload lets it read, and nothing else under agents/.
            { Sid: "ListSnapshot", Effect: "Allow", Action: ["s3:ListBucket"], Resource: `arn:aws:s3:::${bucket}`,
              Condition: { StringLike: { "s3:prefix": [`runs/*/agents/direct/turns/?/snapshot.bundle`,
                `runs/*/agents/direct/turns/?/snapshot.json`,
                `runs/*/agents/direct/turns/??/snapshot.bundle`,
                `runs/*/agents/direct/turns/??/snapshot.json`,
                `runs/*/agents/direct/turns/???/snapshot.bundle`,
                `runs/*/agents/direct/turns/???/snapshot.json`,
                `runs/*/agents/recovery/turns/?/recovery.bundle`,
                `runs/*/agents/recovery/turns/??/recovery.bundle`,
                `runs/*/agents/recovery/turns/???/recovery.bundle`,
                // The bundle a run started from, by its exact key. Every run has it for its whole life and no rule removes it, but a
                // base that a hand removed must read as "no base", so that the copy that needs it is still served, and never as an outage.
                `runs/*/input/repo.bundle`] } } },
            { Sid: "DataKeyThroughDynamoDbAndS3", Effect: "Allow", Action: ["kms:Decrypt", "kms:GenerateDataKey", "kms:DescribeKey"],
              Resource: security.dataKeyArn,
              Condition: { StringEquals: { "kms:ViaService": [`dynamodb.${region}.amazonaws.com`, `s3.${region}.amazonaws.com`] } } },
            // Issue 1145: a held run starts its hold machine's execution in place of the run machine's; the hold starts the run machine.
            { Sid: "StartRun", Effect: "Allow", Action: ["states:StartExecution"],
              Resource: [runStateMachineArn, `arn:aws:states:${region}:${ACCOUNT}:stateMachine:${names.stateMachine(cfg, "hold")}`] },
            // POST /v1/prompt-help asks the helper model through the run-session function (its op `help-prompt`), in that
            // function's role; this role gets no grant on a model. IAM cannot hold an invoke to one op, so the grant is the function, and the
            // adapter sends two ops: `help-prompt` (help_prompt_payload, a synchronous invoke) and, after a tag edit that added tags, `tag-synonyms`.
            // The ARN is
            // unqualified: the adapter names no version.
            { Sid: "HelpPromptThroughRunSession", Effect: "Allow", Action: ["lambda:InvokeFunction"], Resource: runSessionFunctionArn },
            // Issue 1336 (option A of the issue's design note): POST /v1/direct/runs/check asks whether a base branch exists through the
            // repo-gateway's read-only operation `base-exists`, which reads the repository under the gateway's own GitPull grant; this role gets
            // no CodeCommit permission. IAM cannot hold an invoke to one operation, so the grant is the function. The adapter sends
            // `base-exists` (crates/control-api/src/aws.rs, base_exists_payload) and, for a message that brings in a branch (issue 1393),
            // `base-exists` for the branch's ref and then `stage-message-branch` asynchronously (stage_message_branch_payload), the same
            // invoke of the same function. The ARN is unqualified: the adapter names no version.
            { Sid: "BaseRefThroughRepoGateway", Effect: "Allow", Action: ["lambda:InvokeFunction"], Resource: repoGatewayFunctionArn },
            // A cancel stops the run's execution (named after the run) only for `?discard=true`; there is no child execution to list or
            // stop (SfnExecution::stop_children answers an empty list). Issue 1145: a cancel of a held run stops its hold's execution too.
            { Sid: "CancelRun", Effect: "Allow", Action: ["states:StopExecution"],
              Resource: ["run", "hold"].map((m) => `arn:aws:states:${region}:${ACCOUNT}:execution:${names.stateMachine(cfg, m)}:*`) },
            // Issue 1420 (the callback pause): a keep-the-work cancel ends the pause a run waits in before a new session, the run
            // machine's callback task `PauseCheck`, with the named error `RunSessionCancelled` (crates/control-api/src/controls.rs `end_pause`).
            // SendTaskFailure alone, on the run machine alone: no SendTaskSuccess, no heartbeat, no other machine. It follows worker-api's
            // `TurnCallbacks`, which grants SendTaskSuccess and SendTaskHeartbeat on the same ARN and which every live session's heartbeat uses.
            { Sid: "EndPause", Effect: "Allow", Action: ["states:SendTaskFailure"], Resource: runStateMachineArn },
            // The run index. The start and the backfill write the start fields of a run's search item with an UpdateItem that
            // keeps every field already set (the outcome and the end time are run-session's). The item sits under OWNER#<hash of the
            // caller>, outside the run partitions and outside GSI1 (it has no ownerPrincipalArn); reads use the table-wide GetItem and Query.
            // Issue 309: run.created, the cancel and the status update put their event through shard 0's one append point: the update of
            // the shard head (#HEAD in EVT#<run>#00) joins each transaction. The event partitions only.
            { Sid: "EventHead", Effect: "Allow", Action: ["dynamodb:UpdateItem"],
              Resource: table, Condition: { "ForAllValues:StringLike": { "dynamodb:LeadingKeys": ["EVT#*"] } } },
            { Sid: "RunIndex", Effect: "Allow", Action: ["dynamodb:UpdateItem"],
              Resource: table, Condition: { "ForAllValues:StringLike": { "dynamodb:LeadingKeys": ["OWNER#*"] } } },
            // Run control updates only the fields it owns on run items (status, version, budget, cancelRequestedAt, and the
            // watchAcks of POST /v1/runs/{runId}/watch/ack, issue 1245), never a whole-item Put. Issue 1281: it also sets `deliveredAt` of a
            // `switchModel` control (CTRL#, in the run's RUN# partition) that it takes back for a message the ledger refused or does not hold
            // (crates/control-api/src/aws.rs `retire_control`).
            { Sid: "RunControl", Effect: "Allow", Action: ["dynamodb:UpdateItem"],
              Resource: table, Condition: { "ForAllValues:StringLike": { "dynamodb:LeadingKeys": ["RUN#*"] } } },
            // A start that arrives while a deploy holds the stage and asks to wait goes to the end of the stage's queue: one UpdateItem of the
            // queue's one item, which answers with the run queued before it (crates/control-api/src/aws.rs `queue_for_update`).
            { Sid: "UpdateQueue", Effect: "Allow", Action: ["dynamodb:UpdateItem"],
              Resource: table, Condition: { "ForAllValues:StringLike": { "dynamodb:LeadingKeys": ["QUEUE#stage-update"] } } },
            // StartRun pins the newest ladder that verifies, and GET /v1/routes shows what it
            // would pin. The ROUTELADDER items are read with the table-wide GetItem and Query above; the
            // signature is checked with the engine-policy key.
            { Sid: "VerifyRouteLadder", Effect: "Allow", Action: ["kms:Verify"], Resource: security.signingKeyArn },
            // And D8: GET /v1/routes reads the ladder's route health with one BatchGetItem, and
            // `ham-admin route-health reset` closes a route with one conditional UpdateItem. Both carry the
            // LeadingKeys condition of the goal-step role's health grants, so neither reaches another partition.
            { Sid: "RouteHealthRead", Effect: "Allow", Action: ["dynamodb:BatchGetItem"], Resource: table, Condition: healthPartitions },
            { Sid: "RouteHealthReset", Effect: "Allow", Action: ["dynamodb:UpdateItem"], Resource: table, Condition: healthPartitions },
            // Each new Run item names the deployment it runs on. The same read grant covers the release label, which every answer's version
            // header is read from beside deployed-source-tree (crates/control-api/src/version.rs): a release that deploys no file of the stage reports its VERSION through it.
            { Sid: "DeploymentParameters", Effect: "Allow", Action: ["ssm:GetParameters"],
              Resource: ["deployment-digest", "deployed-source-tree", "release-version"].map((n) => `arn:aws:ssm:${region}:${ACCOUNT}:parameter/hamh/${cfg.stage}/${n}`) },
            // A request that names `--compute instances` is refused up front when the stage has no Instances worker runtime. control-api asks by reading that runtime's
            // ARN parameter with GetParameter (the one the runtimes stack writes with `HAMH_COMPUTE_INSTANCES=on`). The grant does not depend on the setting: an absent parameter
            // answers ParameterNotFound, a 422 the user can act on, whereas a role without the grant would answer AccessDenied for a stage that merely leaves Instances off.
            { Sid: "InstancesRuntimeArnParameter", Effect: "Allow", Action: ["ssm:GetParameter"],
              Resource: `arn:aws:ssm:${region}:${ACCOUNT}:parameter${names.runtimeArnParameter(cfg, "worker-python-instances")}` },
            // A stage that is being updated starts no new runs. Right before it creates a run, control-api reads the stage's deploy lock with GetParameter:
            // the parameter that setup and deploy create before they change the stage, write again while they work and delete at the end. While a deploy holds it the
            // start is a 409 `stage-updating`. The grant is this one parameter, read only. An absent parameter answers ParameterNotFound, the normal case; a role
            // without the grant (a function that is newer than its role) answers AccessDenied, and control-api then lets the run start and logs one line.
            { Sid: "DeployLockParameter", Effect: "Allow", Action: ["ssm:GetParameter"],
              Resource: `arn:aws:ssm:${region}:${ACCOUNT}:parameter/hamh/${cfg.stage}/deploy-lock` },
            // Issue 1391: a message that names a model, to a run pinned to `v<N>` whose Run item records no `imageProtocol` (a run pinned before the record,
            // until its next session start), is judged by the protocol the deploy recorded for version N: control-api reads `<runtime>-protocol/v<N>` with
            // GetParameter (crates/control-api/src/pinned_protocol.rs). The same names as run-session's `ImageProtocols`, read only; the version is the one
            // wildcard, because no version number is known in advance. A role without the grant answers AccessDenied, and the message is judged as before.
            { Sid: "ImageProtocols", Effect: "Allow", Action: ["ssm:GetParameter"], Resource: [
              `arn:aws:ssm:${region}:${ACCOUNT}:parameter${names.protocolParameterPrefix(cfg, "worker-python")}v*`,
              `arn:aws:ssm:${region}:${ACCOUNT}:parameter${names.protocolParameterPrefix(cfg, "worker-python-instances")}v*`,
            ] },
            // Issue 1212: a run whose model has a tokens-per-minute quota of 0 in this account would be throttled on every call. Right before it creates a run,
            // and for GET /v1/direct/models, control-api reads the quota of the model's row (its `tpmQuotaCode` in engine/catalog/models.json, service code
            // bedrock) with GetServiceQuota in the row's Region; a 0 is a 422 `model-quota-zero`. The grant is the quota resources of service bedrock in this
            // account, read only, in each inference Region. GetAWSDefaultServiceQuota takes no resource and is not granted; a role without this grant answers
            // AccessDenied, and control-api then lets the run start and logs one line.
            { Sid: "ReadModelQuotas", Effect: "Allow", Action: ["servicequotas:GetServiceQuota"],
              Resource: INFERENCE_REGIONS.map((r) => `arn:aws:servicequotas:${r}:${ACCOUNT}:bedrock/*`) },
            // Issue 1283: GET /v1/limits names the limits that can stop work. The session quotas of AgentCore in this account and Region (active
            // sessions, L-3E5722B2: one run is one session, so it caps the runs that work at once; the rate of new runtime sessions, L-8EE2AEA2,
            // "Rate of new Runtime session creation", whose period is the quota's own) are read by their two codes, read only.
            { Sid: "ReadSessionQuotas", Effect: "Allow", Action: ["servicequotas:GetServiceQuota"],
              Resource: ["L-3E5722B2", "L-8EE2AEA2"].map((c) => `arn:aws:servicequotas:${region}:${ACCOUNT}:bedrock-agentcore/${c}`) },
            // Issue 1283: the measured use of a model's tokens-per-minute quota is the CloudWatch metric EstimatedTPMQuotaUsage (AWS/Bedrock, the
            // model id), read with GetMetricData in the row's Region, and the sessions in use beside the session quota are AgentCore's
            // ActiveSessionCount (AWS/Bedrock-AgentCore, Service AgentCore.Runtime) in the stage's Region. The action takes no resource and no
            // condition key, so its resource is `*`; it reads metrics only.
            { Sid: "ReadQuotaUse", Effect: "Allow", Action: ["cloudwatch:GetMetricData"], Resource: "*" },
            { Sid: "OwnLogs", Effect: "Allow", Action: ["logs:CreateLogStream", "logs:PutLogEvents"], Resource: `${fnLogs.attrArn}` },
            { Sid: "Tracing", Effect: "Allow", Action: ["xray:PutTraceSegments", "xray:PutTelemetryRecords"], Resource: "*" },
          ],
        },
      }],
    });
    const code = new assets.Asset(this, "ControlApiCode", { path: `${props.lambdaDir}/control-api` });
    const fn = new lambda.CfnFunction(this, "ControlApi", {
      functionName: fnName, runtime: "provided.al2023", architectures: ["arm64"], handler: "bootstrap",
      role: role.attrArn, memorySize: 256, timeout: 28,
      code: { s3Bucket: code.s3BucketName, s3Key: code.s3ObjectKey },
      tracingConfig: { mode: "Active" },
      loggingConfig: { logGroup: fnLogs.ref, logFormat: "JSON" },
      environment: { variables: {
        TABLE_NAME: names.table(cfg), BUCKET_NAME: bucket, RUN_STATE_MACHINE_ARN: runStateMachineArn,
        // The function that prompt help invokes (crates/control-api/src/main.rs); without the variable the route answers `off`.
        RUN_SESSION_FUNCTION: runSessionFunction,
        // Issue 54: the role the download links of the deliverables and the evidence are signed with (crates/control-api/src/signer.rs).
        DOWNLOAD_SIGNER_ROLE_ARN: signerRoleArn,
        // Issue 1336: the function the start check reads a base branch through (crates/control-api/src/main.rs); without it no base is read.
        REPO_GATEWAY_FUNCTION: repoGatewayFunction,
        // New Run items record the newest signed engine-policy version under policy routing,
        // the bootstrap version when the table holds none.
        ACCOUNT_ID: ACCOUNT, ENGINE_POLICY_VERSION: String(ENGINE_POLICY_VERSION), ENGINE_ROUTING: cfg.engineRouting,
        DEPLOYMENT_PARAMETER_PREFIX: `/hamh/${cfg.stage}`,
        // The fallback engine where no policy route covers a role and model; GET /v1/models and /v1/pools
        // list a model's rows on the engines its roles are routed to, this one only for those roles.
        // Cline is the default engine and OpenCode the second; ENGINE_SET is the engines StartRun admits, named here so no
        // default decides it: a request whose explicit models would start a session elsewhere is refused.
        ENGINE: RUN_ENGINE, ENGINE_SET: RUN_ENGINE_SET.join(","),
        // /v1/admin/* and TDD-qualification runs: the operator principals.
        OPERATOR_PRINCIPALS,
        // Issue 1396: the stage's controller roles from the account file, which may use every run route on any run of the stage; absent, none.
        ...(CONTROLLER_PRINCIPALS ? { CONTROLLER_PRINCIPALS } : {}),
        // The CodeCommit repository names an operator may allow (the stage's rule from the account file; lib/repo-names.ts). The delivery functions get the same list.
        HAMH_REPO_NAMES: REPO_NAMES.join(","),
        // Issue 859, point 4: the limit of the release-label read in milliseconds (HAMH_RELEASE_LABEL_READ_MS, 100 to 5,000); absent, control-api's own 500.
        ...(cfg.releaseLabelReadMs === undefined ? {} : { RELEASE_LABEL_READ_MS: String(cfg.releaseLabelReadMs) }),
        // Issue 1319: the stage's setting HAMH_DELIVERY_WORKFLOW_FILES, only when it is on (crates/control-api/src/direct.rs `workflow_files_from_lookup`); off, the variable is absent.
        ...(cfg.deliveryWorkflowFiles ? { HAMH_DELIVERY_WORKFLOW_FILES: "on" } : {}),
        // Issue 773: the stage's test-account authority, only when the entry has `testAuthority` on a stage stated as test (lib/test-authority.ts); absent, the
        // variable is absent and control-api answers a start that asks for it 422 (crates/control-api/src/test_account.rs).
        ...(props.testAuthority ? { [TEST_AUTHORITY_VAR]: TEST_AUTHORITY_LEVEL } : {}),
        // Issue 1065: the stage's own default model from the account file, which GET /v1/direct/models serves; absent, the list's own default.
        ...(DEFAULT_MODEL ? { HAMH_DEFAULT_MODEL: DEFAULT_MODEL } : {}),
        // Issue 1065: the stage's own default engine from the account file, which GET /v1/direct/models serves as defaultEngine; absent, none.
        ...(DEFAULT_ENGINE ? { HAMH_DEFAULT_ENGINE: DEFAULT_ENGINE } : {}),
        // Point 10: the stage's own default model for OpenCode from the account file, the OpenCode row GET /v1/direct/models marks default; absent, OpenCode's own.
        ...(OPENCODE_DEFAULT_MODEL ? { HAMH_OPENCODE_DEFAULT_MODEL: OPENCODE_DEFAULT_MODEL } : {}),
        // The key that verifies a route ladder (set: the stage reads and verifies ladders, so
        // GET /v1/routes works), the switch that makes StartRun pin one (off until an operator has published
        // and activated a ladder), and the namespace that counts the versions a walk skipped.
        ROUTE_LADDER_KEY: names.enginePolicyKeyAlias(cfg), ROUTE_LADDER: cfg.routeLadder,
        METRICS_NAMESPACE: names.metricsNamespace(cfg),
      } },
    });
    // Issue 54: the principal of the signer's trust exists before the signer, and the signer before the first link is signed.
    signer.addResourceDependency(role);
    fn.addResourceDependency(signer);

    const v1Policy = {
      Version: "2012-10-17",
      Statement: [
        { Sid: "CallersFromThisAccount", Effect: "Allow", Principal: "*", Action: "execute-api:Invoke", Resource: thisApi(region),
          Condition: { StringEquals: { "aws:PrincipalAccount": ACCOUNT } } },
        { Sid: "NeverAWorkerSession", Effect: "Deny", Principal: "*", Action: "execute-api:Invoke", Resource: thisApi(region),
          Condition: { ArnEquals: { "aws:PrincipalArn": workerSessionRoleArn } } },
      ],
    };
    const api = new apigw.CfnRestApi(this, "V1Api", {
      name: `${p}-v1`,
      description: `${p} public /v1 API for ham (AWS_IAM)`,
      endpointConfiguration: { types: ["REGIONAL"] },
      policy: v1Policy,
    });
    const v1 = new apigw.CfnResource(this, "V1", { restApiId: api.ref, parentId: api.attrRootResourceId, pathPart: "v1" });
    const proxy = new apigw.CfnResource(this, "V1Proxy", { restApiId: api.ref, parentId: v1.ref, pathPart: "{proxy+}" });
    // One greedy route: control-api owns the route table, 404 and 405.
    const method = new apigw.CfnMethod(this, "V1Any", {
      restApiId: api.ref, resourceId: proxy.ref, httpMethod: "ANY", authorizationType: "AWS_IAM",
      integration: {
        type: "AWS_PROXY", integrationHttpMethod: "POST",
        uri: `arn:aws:apigateway:${region}:lambda:path/2015-03-31/functions/${fn.attrArn}/invocations`,
      },
    });
    new lambda.CfnPermission(this, "ApiInvokesControlApi", {
      action: "lambda:InvokeFunction", functionName: fn.ref, principal: "apigateway.amazonaws.com",
      sourceArn: `arn:aws:execute-api:${region}:${ACCOUNT}:${api.ref}/*/*/v1/*`,
    });
    const deployment = new apigw.CfnDeployment(this, deploymentId(this, "V1Deployment", { routes: ["ANY /v1/{proxy+}"], policy: v1Policy }),
      { restApiId: api.ref, description: "v1 proxy route" });
    deployment.addResourceDependency(method);
    // No access or execution logs; control-api logs each request.
    const stage = new apigw.CfnStage(this, "V1Stage", {
      restApiId: api.ref, deploymentId: deployment.ref, stageName: cfg.stage, tracingEnabled: true,
    });
    return `https://${api.ref}.execute-api.${region}.amazonaws.com/${stage.stageName}`;
  }
}
