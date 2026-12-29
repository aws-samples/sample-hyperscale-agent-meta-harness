import { createHash } from "node:crypto";
import { readFileSync } from "node:fs";
import { describe, expect, test } from "vitest";
import { resourcesOf, synth, template } from "./helpers.ts";
import { ACCOUNT, names, REGION, stageConfig } from "../lib/config.ts";

// The private /internal API: IAM auth, worker-api Lambda.
// `message-history` is the read of the run's delivered messages that a worker asks at the start of a session.
const ROUTES = ["creds", "heartbeat", "turn-complete", "report-complete", "events", "message-session", "message-claim", "message-seal", "message-outcome", "message-history"];
// The research route adds a `research` resource and five more POST routes below it (infra/test/research.test.ts).
const RESEARCH_ROUTES = ["search", "fetch", "repo", "job", "limits"];

describe("control stack", () => {
  const t = template("direct", "control");

  const apiIds = () => {
    const ids: Record<string, string> = {};
    for (const [id, r] of Object.entries(resourcesOf(t, "AWS::ApiGateway::RestApi"))) ids[(r.Properties as any).Name] = id;
    return ids;
  };
  const onApi = (type: string, name: string) =>
    Object.values(resourcesOf(t, type)).map((r) => r.Properties as any).filter((p) => p.RestApiId?.Ref === apiIds()[name]);

  test("two REST APIs: the private /internal one and the public /v1 one", () => {
    expect(Object.keys(apiIds()).sort()).toEqual(["hamh-direct-internal", "hamh-direct-v1"]);
  });

  test("a private REST API reachable only through the worker-VPC execute-api endpoint", () => {
    const apis = Object.values(resourcesOf(t, "AWS::ApiGateway::RestApi")).map((r) => r.Properties as any)
      .filter((a) => a.Name === "hamh-direct-internal");
    expect(apis).toHaveLength(1);
    const api = apis[0];
    expect(api.Name).toBe("hamh-direct-internal");
    expect(api.EndpointConfiguration.Types).toEqual(["PRIVATE"]);
    expect(api.EndpointConfiguration.VpcEndpointIds).toHaveLength(1);
    const stmts = api.Policy.Statement;
    const allow = stmts.find((s: any) => s.Effect === "Allow");
    const deny = stmts.find((s: any) => s.Effect === "Deny");
    expect(allow.Action).toBe("execute-api:Invoke");
    expect(JSON.stringify(allow.Condition)).toContain("aws:SourceVpce");
    expect(JSON.stringify(allow.Condition)).toContain("aws:PrincipalArn");
    expect(JSON.stringify(allow.Condition)).toContain("harness-worker-session");
    expect(Object.keys(deny.Condition)).toEqual(["StringNotEquals"]);
    expect(JSON.stringify(deny.Condition)).toContain("aws:SourceVpce");
  });

  test("fifteen POST routes under /internal with IAM auth and Lambda proxy integration", () => {
    const resources = onApi("AWS::ApiGateway::Resource", "hamh-direct-internal").map((p) => p.PathPart);
    expect(resources.sort()).toEqual(["internal", ...ROUTES, "research", ...RESEARCH_ROUTES].sort());
    const methods = onApi("AWS::ApiGateway::Method", "hamh-direct-internal");
    expect(methods).toHaveLength(ROUTES.length + RESEARCH_ROUTES.length);
    for (const m of methods) {
      expect(m.HttpMethod).toBe("POST");
      expect(m.AuthorizationType).toBe("AWS_IAM");
      expect(m.Integration.Type).toBe("AWS_PROXY");
      expect(m.Integration.IntegrationHttpMethod).toBe("POST");
    }
  });

  test("a deployment stage named after the stage with tracing and no account-level logging", () => {
    // API Gateway access and execution logs need the account-wide CloudWatch role, an account
    // setting forbids changing; worker-api writes its own access line instead.
    for (const name of ["hamh-direct-internal", "hamh-direct-v1"]) {
      const stages = onApi("AWS::ApiGateway::Stage", name);
      expect(stages, name).toHaveLength(1);
      expect(stages[0].StageName).toBe("direct");
      expect(stages[0].TracingEnabled).toBe(true);
      expect(stages[0].AccessLogSetting).toBeUndefined();
      expect(stages[0].MethodSettings).toBeUndefined();
      expect(onApi("AWS::ApiGateway::Deployment", name), name).toHaveLength(1);
    }
    t.resourceCountIs("AWS::ApiGateway::Account", 0);
  });

  // Access Analyzer ValidatePolicy rejects the `execute-api:/*` shorthand as
  // MISSING_ARN_FIELD (ERROR). A resource policy only governs its own API, so the API ID wildcard of
  // the full ARN matches exactly what the shorthand did: every stage, method and path of this API.
  test("both resource policies name their API by the full execute-api ARN", () => {
    for (const name of ["hamh-direct-internal", "hamh-direct-v1"]) {
      const api = Object.values(resourcesOf(t, "AWS::ApiGateway::RestApi")).map((r) => r.Properties as any).find((a) => a.Name === name);
      expect(api.Policy.Statement.length, name).toBe(2);
      for (const st of api.Policy.Statement) {
        expect(st.Resource, `${name} ${st.Sid}`).toBe(`arn:aws:execute-api:${REGION}:${ACCOUNT}:*/*`);
      }
    }
    expect(JSON.stringify(t.toJSON())).not.toContain("execute-api:/");
  });

  // API Gateway applies a changed resource policy only when the API is deployed again, so each
  // deployment's logical ID carries a hash of its API's policy (and routes): a policy edit makes
  // CloudFormation create a new deployment and repoint the stage.
  test("each API's deployment logical ID changes with its resource policy", () => {
    const hash = (x: unknown) => createHash("sha256").update(JSON.stringify(x)).digest("hex").slice(0, 8);
    const deploymentOf = (tpl: ReturnType<typeof template>, name: string) => {
      const apiId = Object.entries(resourcesOf(tpl, "AWS::ApiGateway::RestApi")).find(([, r]) => (r.Properties as any).Name === name)![0];
      const ids = Object.entries(resourcesOf(tpl, "AWS::ApiGateway::Deployment"))
        .filter(([, r]) => (r.Properties as any).RestApiId?.Ref === apiId).map(([id]) => id);
      expect(ids, name).toHaveLength(1);
      return { apiId, id: ids[0], policy: (resourcesOf(tpl, "AWS::ApiGateway::RestApi")[apiId].Properties as any).Policy };
    };
    const v1 = deploymentOf(t, "hamh-direct-v1");
    expect(v1.id).toBe(`V1Deployment${hash({ routes: ["ANY /v1/{proxy+}"], policy: v1.policy })}`);
    const internal = deploymentOf(t, "hamh-direct-internal");
    expect(internal.id).toMatch(/^InternalDeployment[0-9a-f]{8}$/);
    // The stages point at those deployments.
    for (const [name, d] of [["hamh-direct-v1", v1], ["hamh-direct-internal", internal]] as const) {
      const stages = onApi("AWS::ApiGateway::Stage", name);
      expect(stages[0].DeploymentId, name).toEqual({ Ref: d.id });
    }
  });

  test("worker-api: arm64 provided.al2023 Lambda with the role the worker session trusts", () => {
    const fns = Object.values(resourcesOf(t, "AWS::Lambda::Function")).map((r) => r.Properties as any);
    expect(fns.map((x) => x.FunctionName).sort()).toEqual(["hamh-direct-control-api", "hamh-direct-research-api", "hamh-direct-research-job", "hamh-direct-worker-api"]);
    const f = fns.find((x) => x.FunctionName === "hamh-direct-worker-api");
    expect(f.FunctionName).toBe("hamh-direct-worker-api");
    expect(f.Runtime).toBe("provided.al2023");
    expect(f.Architectures).toEqual(["arm64"]);
    expect(f.Handler).toBe("bootstrap");
    expect(Object.keys(f.Environment.Variables).sort()).toEqual(["HARNESS_BUCKET", "TABLE_NAME", "WORKER_SESSION_ROLE_ARN", "WORKER_SESSION_ROLE_NAME"]);
    expect(f.Environment.Variables.TABLE_NAME).toBe("hamh-direct-harness");
    // worker-api compares a turn-complete's bundle with the harness bucket's turn-bundle key (sweep SW-67).
    expect(f.Environment.Variables.HARNESS_BUCKET).toBe(`hamh-direct-harness-${ACCOUNT}`);
    expect(f.Environment.Variables.WORKER_SESSION_ROLE_NAME).toBe("hamh-direct-harness-worker-session");
    const roles = Object.values(resourcesOf(t, "AWS::IAM::Role")).map((r) => r.Properties as any);
    const role = roles.find((r) => r.RoleName === "hamh-direct-worker-api");
    expect(role).toBeDefined();
    const stmts = role.Policies.flatMap((p: any) => p.PolicyDocument.Statement);
    const allows = stmts.flatMap((s: any) => (Array.isArray(s.Action) ? s.Action : [s.Action]));
    // Query: /internal/events reads the agent's CTRL# items.
    for (const a of ["dynamodb:GetItem", "dynamodb:UpdateItem", "dynamodb:BatchWriteItem", "dynamodb:Query", "sts:AssumeRole",
      "sts:TagSession", "sts:SetSourceIdentity"]) {
      expect(allows, a).toContain(a);
    }
    for (const a of allows) expect(a).not.toMatch(/^(dynamodb|sts|iam|s3):\*$|^\*$/);
    const text = JSON.stringify(stmts);
    expect(text).toContain("table/hamh-direct-harness");
    expect(text).toContain("role/hamh-direct-harness-worker-session");
    expect(text).toContain("kms:ViaService");
    // Dispatched turns: the token decrypts only under a turn's context, and only this state
    // machine's tasks can be completed or kept alive.
    for (const a of ["states:SendTaskSuccess", "states:SendTaskHeartbeat", "kms:Decrypt"]) expect(allows, a).toContain(a);
    // The run machine dispatches the turn with its own task token, and it is the only machine of the stage.
    const callbacks = stmts.find((x: any) => x.Sid === "TurnCallbacks");
    expect(callbacks.Resource).toEqual([`arn:aws:states:${REGION}:${ACCOUNT}:stateMachine:hamh-direct-run`]);
    expect(text).not.toContain("worker-goal-loop");
    expect(text).not.toContain("hidden-admission");
    expect(text).toContain("kms:EncryptionContextKeys");
  });

  // i479: the worker-api role's DynamoDB actions, exactly. Issue 309: worker-api's code stores the run's events through the
  // shard's append point, a TransactWriteItems whose puts IAM authorizes as PutItem, on the event partitions only (the EventAppend
  // statement, infra/test/i309-event-seq.test.ts); BatchWriteItem, which can put and delete items in a batch, stays for this release
  // because a worker-api of the earlier release stores events with it until the deploy replaces it. infra/AGENTS.md states the same list
  // in the sentence "worker-api's table actions are ...": a new action fails here until the role and that sentence agree.
  test("i479: the worker-api role holds exactly GetItem, UpdateItem, BatchWriteItem, Query and PutItem on the table", () => {
    const roles = Object.values(resourcesOf(t, "AWS::IAM::Role")).map((r) => r.Properties as any);
    const stmts = roles.find((r) => r.RoleName === "hamh-direct-worker-api").Policies.flatMap((p: any) => p.PolicyDocument.Statement);
    const dynamo = stmts.flatMap((s: any) => [s.Action].flat()).filter((a: string) => a.startsWith("dynamodb:")).sort();
    expect(dynamo).toEqual(["dynamodb:BatchWriteItem", "dynamodb:GetItem", "dynamodb:PutItem", "dynamodb:Query", "dynamodb:UpdateItem"]);
    const listOf = (text: string) => {
      const m = /worker-api's table actions are ([A-Za-z:`, ]+)\./.exec(text);
      return m === null ? null : m[1].split(/,? and |, /).map((a) => `dynamodb:${a.replace(/`/g, "").replace(/^dynamodb:/, "")}`).sort();
    };
    // The forms a document may give the same list: code spans, the `dynamodb:` prefix, a serial comma.
    for (const s of ["worker-api's table actions are `GetItem`, `UpdateItem`, `BatchWriteItem` and `Query`.",
      "worker-api's table actions are `dynamodb:GetItem`, `dynamodb:UpdateItem`, `dynamodb:BatchWriteItem` and `dynamodb:Query`.",
      "worker-api's table actions are GetItem, UpdateItem, BatchWriteItem, and Query."]) {
      expect(listOf(s), s).toEqual(["dynamodb:BatchWriteItem", "dynamodb:GetItem", "dynamodb:Query", "dynamodb:UpdateItem"]);
    }
    const doc = readFileSync(new URL("../AGENTS.md", import.meta.url), "utf8").replace(/\s+/g, " ");
    const stated = listOf(doc);
    expect(stated, "infra/AGENTS.md states worker-api's table actions").not.toBeNull();
    expect(stated).toEqual(dynamo);
  });

  // Message control. The ledger writes with UpdateItem (worker-api, run-session) and PutItem (control-api creates a
  // message and the owner's counter). worker-api's role has PutItem on the event partitions only
  // and no DeleteItem statement; its BatchWriteItem (the i479 case above) can put and delete items in a batch, and the code of the
  // earlier release uses it only to store the run's events. What keeps the agent's side from making a message is that no worker-api
  // route creates a message item, which this case cannot see: it checks the statements only.
  test("message control: worker-api has PutItem on the event partitions only and no DeleteItem statement, control-api writes messages only where it must", () => {
    const roles = Object.values(resourcesOf(t, "AWS::IAM::Role")).map((r) => r.Properties as any);
    const statements = (name: string) =>
      roles.find((r) => r.RoleName === name).Policies.flatMap((p: any) => p.PolicyDocument.Statement);
    const actions = (s: any) => (Array.isArray(s.Action) ? s.Action : [s.Action]);
    const worker = statements("hamh-direct-worker-api");
    const workerActions = worker.flatMap(actions);
    for (const a of ["dynamodb:GetItem", "dynamodb:UpdateItem", "dynamodb:Query"]) expect(workerActions, a).toContain(a);
    // PutItem makes an item and DeleteItem removes one. worker-api needs PutItem only for the events and DeleteItem not at
    // all: the first write of the control item is an UpdateItem guarded by attribute_not_exists(PK).
    const workerPuts = worker.filter((s: any) => actions(s).includes("dynamodb:PutItem"));
    expect(workerPuts.map((s: any) => s.Sid)).toEqual(["EventAppend"]);
    for (const s of workerPuts) {
      expect(actions(s)).toEqual(["dynamodb:PutItem"]);
      expect(s.Condition).toEqual({ "ForAllValues:StringLike": { "dynamodb:LeadingKeys": ["EVT#*"] } });
    }
    expect(workerActions).not.toContain("dynamodb:DeleteItem");
    const control = statements("hamh-direct-control-api");
    const writes = (action: string) => control.filter((s: any) => actions(s).includes(action));
    // A message and the owner's counter are made with PutItem.
    expect(writes("dynamodb:PutItem").length).toBeGreaterThan(0);
    // Every UpdateItem (a withdrawal, a confirmation's superseded original, the control item) is on a named partition; DeleteItem only
    // on the allowlist's.
    for (const s of writes("dynamodb:UpdateItem")) {
      const keys: string[] = s.Condition?.["ForAllValues:StringLike"]?.["dynamodb:LeadingKeys"] ?? [];
      expect(keys.length, s.Sid).toBeGreaterThan(0);
      // OWNER# is the run index; the messages need only RUN#. QUEUE# is the stage's queue of starts during an update, one item.
      // EVT# is the shard head of the events' append point.
      for (const k of keys) expect(["RUN#", "OWNER#", "REPOALLOW#", "HEALTH#", "QUEUE#", "EVT#"].some((p) => k.startsWith(p)), `${s.Sid}: ${k}`).toBe(true);
    }
    for (const s of writes("dynamodb:DeleteItem")) {
      expect(s.Condition["ForAllValues:StringLike"]["dynamodb:LeadingKeys"], s.Sid).toEqual(["REPOALLOW#*"]);
    }
    // The message items and their control item are in the run's partition, which the RunControl statement covers.
    const runControl = control.find((s: any) => s.Sid === "RunControl");
    expect(runControl.Condition["ForAllValues:StringLike"]["dynamodb:LeadingKeys"]).toEqual(["RUN#*"]);
  });

  test("API Gateway may invoke each function only from its own API", () => {
    const perms = Object.values(resourcesOf(t, "AWS::Lambda::Permission")).map((r) => r.Properties as any);
    // worker-api and control-api, and research-api for the five research routes (infra/test/research.test.ts).
    expect(perms).toHaveLength(3);
    const ids = apiIds();
    for (const p of perms) {
      expect(p.Principal).toBe("apigateway.amazonaws.com");
      expect(JSON.stringify(p.SourceArn)).toContain("execute-api");
    }
    const byApi = (name: string) => perms.filter((p) => JSON.stringify(p.SourceArn).includes(ids[name]));
    expect(byApi("hamh-direct-internal")).toHaveLength(2);
    expect(byApi("hamh-direct-internal").map((p) => JSON.stringify(p.SourceArn).match(/\/POST\/internal\/(research\/)?\*/)?.[0]).sort())
      .toEqual(["/POST/internal/*", "/POST/internal/research/*"]);
    expect(byApi("hamh-direct-v1")).toHaveLength(1);
    expect(JSON.stringify(byApi("hamh-direct-v1")[0].SourceArn)).toContain("/*/v1/*");
  });

  // The human API. IAM auth on every method, callers from
  // this account only, and an explicit Deny for harness-worker-session, whose sessions run agents.
  test("the public /v1 API: regional, IAM only, this account, never a worker session", () => {
    const api = Object.values(resourcesOf(t, "AWS::ApiGateway::RestApi")).map((r) => r.Properties as any)
      .find((a) => a.Name === "hamh-direct-v1");
    expect(api.EndpointConfiguration.Types).toEqual(["REGIONAL"]);
    const stmts = api.Policy.Statement;
    const allow = stmts.find((x: any) => x.Effect === "Allow");
    expect(allow.Action).toBe("execute-api:Invoke");
    expect(allow.Condition).toEqual({ StringEquals: { "aws:PrincipalAccount": `${ACCOUNT}` } });
    const deny = stmts.find((x: any) => x.Effect === "Deny");
    expect(deny.Action).toBe("execute-api:Invoke");
    expect(deny.Condition).toEqual({ ArnEquals: { "aws:PrincipalArn": `arn:aws:iam::${ACCOUNT}:role/hamh-direct-harness-worker-session` } });
    const resources = onApi("AWS::ApiGateway::Resource", "hamh-direct-v1").map((p) => p.PathPart).sort();
    expect(resources).toEqual(["v1", "{proxy+}"].sort());
    const methods = onApi("AWS::ApiGateway::Method", "hamh-direct-v1");
    expect(methods).toHaveLength(1);
    expect(methods[0].HttpMethod).toBe("ANY");
    expect(methods[0].AuthorizationType).toBe("AWS_IAM");
    expect(methods[0].Integration.Type).toBe("AWS_PROXY");
    const fnId = Object.entries(resourcesOf(t, "AWS::Lambda::Function"))
      .find(([, r]) => (r.Properties as any).FunctionName === "hamh-direct-control-api")?.[0];
    expect(JSON.stringify(methods[0].Integration.Uri)).toContain(`"Fn::GetAtt":["${fnId}","Arn"]`);
  });

  test("control-api: arm64 Lambda that starts the run execution and writes only run inputs", () => {
    const f = Object.values(resourcesOf(t, "AWS::Lambda::Function")).map((r) => r.Properties as any)
      .find((x) => x.FunctionName === "hamh-direct-control-api");
    expect(f.Runtime).toBe("provided.al2023");
    expect(f.Architectures).toEqual(["arm64"]);
    expect(f.Handler).toBe("bootstrap");
    const env = f.Environment.Variables;
    expect(Object.keys(env).sort()).toEqual(["ACCOUNT_ID", "BUCKET_NAME", "DEPLOYMENT_PARAMETER_PREFIX", "DOWNLOAD_SIGNER_ROLE_ARN", "ENGINE",
      "ENGINE_POLICY_VERSION", "ENGINE_ROUTING", "ENGINE_SET", "HAMH_REPO_NAMES", "METRICS_NAMESPACE", "OPERATOR_PRINCIPALS", "REPO_GATEWAY_FUNCTION", "ROUTE_LADDER",
      "ROUTE_LADDER_KEY", "RUN_SESSION_FUNCTION", "RUN_STATE_MACHINE_ARN", "TABLE_NAME"]);
    // The direct stage routes every session to the run engine (no engine-policy route); the ladder switch is off.
    expect(env.ENGINE_ROUTING).toBe("run");
    expect(env.ROUTE_LADDER).toBe("off");
    expect(env.METRICS_NAMESPACE).toBe("HAMH/direct");
    // The repository names an operator may allow: the default rule when the account file names none (test/repo-names.test.ts).
    expect(env.HAMH_REPO_NAMES).toBe("hamh-e2e-*");
    // ham-admin: only the Admin role reaches /v1/admin/*.
    expect(env.OPERATOR_PRINCIPALS).toBe(`arn:aws:sts::${ACCOUNT}:assumed-role/Admin/*`);
    // Each new Run item names the deployment it runs on, read fresh from SSM.
    expect(env.DEPLOYMENT_PARAMETER_PREFIX).toBe("/hamh/direct");
    // ENGINE is the fallback where no policy route covers a role and model: Cline, and ENGINE_SET is the engines
    // a start request may name.
    expect(env.ENGINE).toBe("cline");
    expect(env.ENGINE_SET).toBe("cline,opencode");
    expect(env.TABLE_NAME).toBe("hamh-direct-harness");
    expect(env.BUCKET_NAME).toBe(`hamh-direct-harness-${ACCOUNT}`);
    expect(env.ACCOUNT_ID).toBe(`${ACCOUNT}`);
    expect(env.RUN_STATE_MACHINE_ARN).toBe(`arn:aws:states:${REGION}:${ACCOUNT}:stateMachine:hamh-direct-run`);
    // The function that prompt help invokes, by its name.
    expect(env.RUN_SESSION_FUNCTION).toBe("hamh-direct-run-session");
    // Issue 1336: the function the start check reads a base branch through, by its name.
    expect(env.REPO_GATEWAY_FUNCTION).toBe("hamh-direct-repo-gateway");
    // Issue 54: the role the download links are signed with (test/i54-download-signer.test.ts).
    expect(env.DOWNLOAD_SIGNER_ROLE_ARN).toBe(`arn:aws:iam::${ACCOUNT}:role/hamh-direct-download-signer`);
    expect(env.ENGINE_POLICY_VERSION).toMatch(/^\d+$/);
    const role = Object.values(resourcesOf(t, "AWS::IAM::Role")).map((r) => r.Properties as any)
      .find((r) => r.RoleName === "hamh-direct-control-api");
    const stmts = role.Policies.flatMap((p: any) => p.PolicyDocument.Statement);
    const actions = stmts.flatMap((x: any) => (Array.isArray(x.Action) ? x.Action : [x.Action]));
    for (const a of ["dynamodb:PutItem", "dynamodb:GetItem", "dynamodb:Query", "s3:PutObject", "states:StartExecution"]) {
      expect(actions, a).toContain(a);
    }
    for (const a of actions) expect(a).not.toMatch(/^(dynamodb|s3|states|kms|iam):\*$|^\*$/);
    const allow = stmts.find((x: any) => x.Sid === "RepositoryAllowlist");
    expect([allow.Action].flat().sort()).toEqual(["dynamodb:BatchGetItem", "dynamodb:DeleteItem", "dynamodb:UpdateItem"]);
    expect(allow.Condition).toEqual({ "ForAllValues:StringLike": { "dynamodb:LeadingKeys": ["REPOALLOW#*"] } });
    const text = JSON.stringify(stmts);
    expect(text).toContain("table/hamh-direct-harness/index/GSI1");
    expect(text).toContain(`arn:aws:s3:::hamh-direct-harness-${ACCOUNT}/runs/*/input/request.json`);
    expect(text).toContain("stateMachine:hamh-direct-run");
    // ham cancel: StopExecution on the run machine's executions only (`?discard=true`); no child execution exists to list or stop.
    const stop = stmts.filter((x: any) => [x.Action].flat().includes("states:StopExecution"));
    expect(stop).toHaveLength(1);
    expect(stop[0].Sid).toBe("CancelRun");
    expect([stop[0].Action].flat()).toEqual(["states:StopExecution"]);
    // Issue 1145: and on the hold machine's, so a cancel of a held run stops its hold.
    expect(stop[0].Resource).toEqual([
      `arn:aws:states:${REGION}:${ACCOUNT}:execution:hamh-direct-run:*`, `arn:aws:states:${REGION}:${ACCOUNT}:execution:hamh-direct-hold:*`]);
    expect(stmts.filter((x: any) => [x.Action].flat().includes("states:ListExecutions"))).toEqual([]);
    // Run control updates only the fields it owns on run items (a whole-item Put erased run-tasks'
    // run machine on 2026-09-27); cancel clears the run's task goals the same way.
    const upd = stmts.find((x: any) => x.Sid === "RunControl");
    expect([upd.Action].flat()).toEqual(["dynamodb:UpdateItem"]);
    expect(upd.Resource).toBe(`arn:aws:dynamodb:${REGION}:${ACCOUNT}:table/hamh-direct-harness`);
    expect(upd.Condition).toEqual({ "ForAllValues:StringLike": { "dynamodb:LeadingKeys": ["RUN#*"] } });
    expect(text).toContain("kms:ViaService");
    const ssm = stmts.filter((x: any) => JSON.stringify(x.Action).includes("ssm:"));
    // Four SSM statements: the deployment words every new Run item records, the Instances runtime ARN, the stage's deploy lock and
    // (issue 1391) the image protocols of the worker runtime versions, below.
    expect(ssm.map((x: any) => x.Sid).sort()).toEqual(["DeployLockParameter", "DeploymentParameters", "ImageProtocols", "InstancesRuntimeArnParameter"]);
    const deployment = ssm.find((x: any) => x.Sid === "DeploymentParameters");
    expect(deployment.Action).toEqual(["ssm:GetParameters"]);
    // The same read grant covers the stage's release label (`release-version`), which control-api reads beside `deployed-source-tree` to report the version of a
    // release that deployed no file of the stage. Read only: the label is written by setup and by the deploy, never by the API.
    expect(deployment.Resource).toEqual([
      `arn:aws:ssm:${REGION}:${ACCOUNT}:parameter/hamh/direct/deployment-digest`,
      `arn:aws:ssm:${REGION}:${ACCOUNT}:parameter/hamh/direct/deployed-source-tree`,
      `arn:aws:ssm:${REGION}:${ACCOUNT}:parameter/hamh/direct/release-version`,
    ]);
    expect(JSON.stringify(stmts.filter((x: any) => JSON.stringify(x.Resource ?? "").includes("release-version")).map((x: any) => x.Action))).not.toMatch(/Put|Delete|AddTags/);
  });

  // A request that names `--compute instances` makes control-api ask whether the stage has an Instances worker runtime, by reading that runtime's ARN
  // parameter with GetParameter (singular; the deployment words above are read with GetParameters). An absent parameter answers ParameterNotFound, which
  // control-api turns into a 422 the user can act on; a role without this grant answers AccessDenied, which is a stage that is set up wrongly. So the grant is
  // there whether or not the stage has the Instances part: it does not depend on `HAMH_COMPUTE_INSTANCES` (the control template is the same for off and on).
  test("control-api may read the Instances runtime ARN parameter with GetParameter, that one parameter only, whatever the Instances setting", () => {
    for (const computeInstances of [undefined, "on"]) {
      const control = synth("direct", { ...(computeInstances ? { computeInstances } : {}) }).templates.get("hamh-direct-control")!;
      const role = Object.values(resourcesOf(control, "AWS::IAM::Role")).map((r) => r.Properties as any)
        .find((r) => r.RoleName === "hamh-direct-control-api");
      const stmts = role.Policies.flatMap((p: any) => p.PolicyDocument.Statement);
      const grant = stmts.find((x: any) => x.Sid === "InstancesRuntimeArnParameter");
      expect(grant, String(computeInstances)).toEqual({
        Sid: "InstancesRuntimeArnParameter", Effect: "Allow", Action: ["ssm:GetParameter"],
        Resource: `arn:aws:ssm:${REGION}:${ACCOUNT}:parameter/hamh/direct/worker-python-instances-runtime-arn`,
      });
      // It is the parameter the runtimes stack writes and control-api reads (`{DEPLOYMENT_PARAMETER_PREFIX}/worker-python-instances-runtime-arn`).
      const fn = Object.values(resourcesOf(control, "AWS::Lambda::Function")).map((r) => r.Properties as any).find((f) => f.FunctionName === "hamh-direct-control-api");
      expect(`${fn.Environment.Variables.DEPLOYMENT_PARAMETER_PREFIX}/worker-python-instances-runtime-arn`).toBe(names.runtimeArnParameter(stageConfig("direct"), "worker-python-instances"));
    }
  });

  // A stage that is being updated starts no new runs. control-api reads the stage's deploy lock, the SSM parameter that setup and deploy create before
  // they change the stage and delete at the end, right before it creates a run. The grant is GetParameter on that one parameter: the role can neither write nor
  // delete it, and no SSM statement of the role names a wildcard but `ImageProtocols` (issue 1391), whose version cannot be named in advance.
  test("b804_admit: control-api may read the stage's deploy lock with GetParameter, that one parameter only", () => {
    const role = Object.values(resourcesOf(t, "AWS::IAM::Role")).map((r) => r.Properties as any)
      .find((r) => r.RoleName === "hamh-direct-control-api");
    const stmts = role.Policies.flatMap((p: any) => p.PolicyDocument.Statement);
    expect(stmts.find((x: any) => x.Sid === "DeployLockParameter")).toEqual({
      Sid: "DeployLockParameter", Effect: "Allow", Action: ["ssm:GetParameter"],
      Resource: `arn:aws:ssm:${REGION}:${ACCOUNT}:parameter/hamh/direct/deploy-lock`,
    });
    // It is the parameter control-api reads (`{DEPLOYMENT_PARAMETER_PREFIX}/deploy-lock`) and the one the deploy writes (scripts/lib/deploy.py LOCK_PARAM).
    const fn = Object.values(resourcesOf(t, "AWS::Lambda::Function")).map((r) => r.Properties as any).find((f) => f.FunctionName === "hamh-direct-control-api");
    expect(`${fn.Environment.Variables.DEPLOYMENT_PARAMETER_PREFIX}/deploy-lock`).toBe("/hamh/direct/deploy-lock");
    const ssm = stmts.filter((x: any) => JSON.stringify(x.Action).includes("ssm:"));
    for (const s of ssm) {
      expect([s.Action].flat().filter((a: string) => a !== "ssm:GetParameter" && a !== "ssm:GetParameters"), s.Sid).toEqual([]);
    }
    // Issue 1391: `ImageProtocols` names a version wildcard, because no version number is known in advance; the i1391 test below pins it.
    for (const s of ssm.filter((x: any) => x.Sid !== "ImageProtocols")) {
      expect(JSON.stringify(s.Resource), s.Sid).not.toContain("*");
    }
  });

  // A start that arrives while a deploy holds the stage and asks to wait goes to the end of the stage's queue: one UpdateItem of the queue's one
  // item, which answers with the run queued before it. The grant is that one partition; the role reads no other run's item through it.
  test("b1053: control-api may put a start at the end of the stage's queue, UpdateItem of that one partition only", () => {
    const role = Object.values(resourcesOf(t, "AWS::IAM::Role")).map((r) => r.Properties as any)
      .find((r) => r.RoleName === "hamh-direct-control-api");
    const stmts = role.Policies.flatMap((p: any) => p.PolicyDocument.Statement);
    expect(stmts.find((x: any) => x.Sid === "UpdateQueue")).toEqual({
      Sid: "UpdateQueue", Effect: "Allow", Action: ["dynamodb:UpdateItem"],
      Resource: `arn:aws:dynamodb:${REGION}:${ACCOUNT}:table/hamh-direct-harness`,
      Condition: { "ForAllValues:StringLike": { "dynamodb:LeadingKeys": ["QUEUE#stage-update"] } },
    });
  });

  // A download URL carries control-api's permissions, so the role reads the deliverable and
  // evidence objects it presigns, and never the hidden acceptance tests (verifier only). The transcript route adds one more read,
  // the chunk objects of the direct agent's first turn, in a statement of its own.
  test("control-api reads only the deliverable and evidence prefixes, to presign them", () => {
    const role = Object.values(resourcesOf(t, "AWS::IAM::Role")).map((r) => r.Properties as any)
      .find((r) => r.RoleName === "hamh-direct-control-api");
    const stmts = role.Policies.flatMap((p: any) => p.PolicyDocument.Statement);
    const reads = stmts.filter((x: any) => [x.Action].flat().includes("s3:GetObject") && x.Sid === "PresignArtifacts");
    expect(reads).toHaveLength(1);
    expect(reads[0].Sid).toBe("PresignArtifacts");
    expect(reads[0].Effect).toBe("Allow");
    expect([reads[0].Action].flat()).toEqual(["s3:GetObject"]);
    expect([reads[0].Resource].flat().sort()).toEqual([
      `arn:aws:s3:::hamh-direct-harness-${ACCOUNT}/runs/*/deliverable/*`,
      `arn:aws:s3:::hamh-direct-harness-${ACCOUNT}/runs/*/evidence/*`,
    ]);
    const text = JSON.stringify(stmts);
    expect(text).not.toContain("/hidden");
    expect(text).not.toMatch(new RegExp(`runs/\\*"|runs/\\*/\\*"|harness-${ACCOUNT}/\\*"`));
  });

  // The engine can write the same prefix, so nothing wider and nothing that writes.
  test("control-api reads transcript chunks and lists only inside the transcript prefix", () => {
    const role = Object.values(resourcesOf(t, "AWS::IAM::Role")).map((r) => r.Properties as any)
      .find((r) => r.RoleName === "hamh-direct-control-api");
    const stmts = role.Policies.flatMap((p: any) => p.PolicyDocument.Statement);
    const bucket = `arn:aws:s3:::hamh-direct-harness-${ACCOUNT}`;
    const read = stmts.find((x: any) => x.Sid === "ReadTranscriptChunks");
    expect(read).toEqual({
      Sid: "ReadTranscriptChunks", Effect: "Allow", Action: ["s3:GetObject"],
      Resource: `${bucket}/runs/*/agents/direct/turns/1/transcript/*`,
    });
    // The follow-up run's listing has its own test below; this one pins the transcript's.
    const list = stmts.filter((x: any) => [x.Action].flat().includes("s3:ListBucket") && !["ListDeliveredHead", "ListSnapshot", "ListRunUploads"].includes(x.Sid));
    expect(list).toEqual([{
      Sid: "ListTranscriptPrefix", Effect: "Allow", Action: ["s3:ListBucket"], Resource: bucket,
      Condition: { StringLike: { "s3:prefix": ["runs/*/agents/direct/turns/1/transcript/*"] } },
    }]);
    // The role holds no S3 write, no delete, no version read and no other bucket-wide grant.
    const s3 = stmts.filter((x: any) => JSON.stringify(x.Action ?? "").includes("s3:"));
    const actions = s3.flatMap((x: any) => [x.Action].flat()).sort();
    // The presign statement, this one, the snapshot download, the read of a stored request, the request upload and
    // the uploaded files of a run (issue 1146) and their tag, read and written (issue 1176); four ListBucket, the transcript's, the follow-up
    // run's, the snapshot's and the uploads'. Issue 1393: one more PutObject, the failure text of a message's stage at its bundle key
    // (FailedStageText, test/i1393-gateway-async.test.ts), and one more GetObject in the same statement: a failure record delivered again reads the
    // first bytes of that one key.
    expect(actions).toEqual(["s3:GetObject", "s3:GetObject", "s3:GetObject", "s3:GetObject", "s3:GetObject", "s3:GetObjectTagging", "s3:GetObjectVersion", "s3:ListBucket", "s3:ListBucket", "s3:ListBucket", "s3:ListBucket", "s3:PutObject", "s3:PutObject", "s3:PutObject", "s3:PutObjectTagging"]);
    expect(stmts.find((x: any) => [x.Action].flat().includes("s3:PutObject")).Resource).toBe(`${bucket}/runs/*/input/request.json`);
    // Version reads belong to the snapshot download alone; nothing else in S3 may delete, read versions, list versions or touch the bucket.
    for (const x of s3.filter((y: any) => y.Sid !== "SnapshotDownload")) {
      expect(JSON.stringify(x)).not.toMatch(/Delete|GetObjectVersion|ListBucketVersions|PutBucket|"s3:\*"/);
    }
  });

  // Issue 1146 (protocol 1.74.0): a file of `--attach` that does not fit in one request is PUT through a URL control-api presigns, so the PUT
  // carries this role's permission. The role may write one file under a run's own input and list that one prefix, by the shape of a run id
  // (26 characters, one `?` each, where `*` would also match a slash); it may not read the files, delete them or write anywhere else of the input.
  test("i1146 control-api may put and list only the uploaded files of a run, by the shape of a run id", () => {
    const role = Object.values(resourcesOf(t, "AWS::IAM::Role")).map((r) => r.Properties as any)
      .find((r) => r.RoleName === "hamh-direct-control-api");
    const stmts = role.Policies.flatMap((p: any) => p.PolicyDocument.Statement);
    const bucket = `arn:aws:s3:::hamh-direct-harness-${ACCOUNT}`;
    const id = "?".repeat(26);
    expect("01K6A0000000000000000000S7".length).toBe(id.length);
    expect(stmts.find((x: any) => x.Sid === "UploadRunFiles")).toEqual({
      Sid: "UploadRunFiles", Effect: "Allow", Action: ["s3:PutObject"], Resource: `${bucket}/runs/${id}/input/upload/*`,
    });
    expect(stmts.find((x: any) => x.Sid === "ListRunUploads")).toEqual({
      Sid: "ListRunUploads", Effect: "Allow", Action: ["s3:ListBucket"], Resource: bucket,
      Condition: { StringLike: { "s3:prefix": [`runs/${id}/input/upload/`] } },
    });
    // No read of an uploaded file: the route lists the prefix and never opens the user's file. Review of issue 1176: GetObjectTagging reads
    // the tag set alone, never the bytes, and only TagRunUploads holds it (below).
    const reads = stmts.filter((x: any) => [x.Action].flat().some((a: string) => a.startsWith("s3:Get") && a !== "s3:GetObjectTagging"));
    expect(JSON.stringify(reads)).not.toMatch(/upload/);
    expect(stmts.filter((x: any) => [x.Action].flat().includes("s3:GetObjectTagging")).map((x: any) => x.Sid)).toEqual(["TagRunUploads"]);
    // Nothing that names the uploads deletes or reads versions. Issue 1176: one statement of its own may set their tag (TagRunUploads, the
    // same keys as the PUT), so the bucket's rule removes the files of a start that keeps waiting and keeps those of a run that started.
    const named = stmts.filter((x: any) => JSON.stringify(x).includes("input/upload"));
    expect(named.map((x: any) => x.Sid).sort()).toEqual(["ListRunUploads", "TagRunUploads", "UploadRunFiles"]);
    expect(JSON.stringify(named)).not.toMatch(/Delete|Version|\*\/input/);
    expect(JSON.stringify(named.filter((x: any) => x.Sid !== "TagRunUploads"))).not.toMatch(/Tagging/);
    expect(stmts.find((x: any) => x.Sid === "TagRunUploads")).toEqual({
      Sid: "TagRunUploads", Effect: "Allow", Action: ["s3:GetObjectTagging", "s3:PutObjectTagging"], Resource: `${bucket}/runs/${id}/input/upload/*`,
    });
  });

  // `ham continue` reads the first bytes of the source run's verified bundle. A GET of an absent key is 403 (not 404) for a role that may
  // not list the bucket, so a run that delivered nothing would look like an outage. control-api therefore asks for the key by a listing whose
  // prefix is the key itself, and the role may list only prefixes of that one key.
  test("control-api may list the bucket only by the exact key of a delivered head", () => {
    const role = Object.values(resourcesOf(t, "AWS::IAM::Role")).map((r) => r.Properties as any)
      .find((r) => r.RoleName === "hamh-direct-control-api");
    const stmts = role.Policies.flatMap((p: any) => p.PolicyDocument.Statement);
    const list = stmts.find((x: any) => x.Sid === "ListDeliveredHead");
    expect(list, "the statement exists").toBeDefined();
    expect(list.Effect).toBe("Allow");
    expect([list.Action].flat()).toEqual(["s3:ListBucket"]);
    // The bucket itself (ListBucket is a bucket-level action), narrowed by the prefix the listing carries.
    expect(list.Resource).toBe(`arn:aws:s3:::hamh-direct-harness-${ACCOUNT}`);
    expect(list.Condition).toEqual({ StringLike: { "s3:prefix": ["runs/*/deliverable/verified.bundle"] } });
    // The other listings are the transcript route's and the snapshot route's (each has its own test), and none reads the hidden tests.
    expect(stmts.filter((x: any) => [x.Action].flat().includes("s3:ListBucket")).map((x: any) => x.Sid).sort()).toEqual(["ListDeliveredHead", "ListRunUploads", "ListSnapshot", "ListTranscriptPrefix"]);
    expect(JSON.stringify(list)).not.toMatch(/hidden|agents/);
  });

  // The snapshot route asks whether a copy of a run's work exists by a listing whose prefix is the key itself, for the reason
  // ListDeliveredHead exists: a GET of an absent key is 403 for a role that may not list the bucket, so a run without a copy, and a run whose
  // newest session has saved none yet, would answer 503 and never "no copy". The role may list the prefixes of exactly the keys it may read.
  test("b823 control-api may list the bucket by the exact keys of a snapshot, so a run without a copy is not an outage", () => {
    const role = Object.values(resourcesOf(t, "AWS::IAM::Role")).map((r) => r.Properties as any)
      .find((r) => r.RoleName === "hamh-direct-control-api");
    const stmts = role.Policies.flatMap((p: any) => p.PolicyDocument.Statement);
    const list = stmts.find((x: any) => x.Sid === "ListSnapshot");
    expect(list, "the statement exists").toBeDefined();
    expect(list.Effect).toBe("Allow");
    expect([list.Action].flat()).toEqual(["s3:ListBucket"]);
    expect(list.Resource).toBe(`arn:aws:s3:::hamh-direct-harness-${ACCOUNT}`);
    // The keys the role may read (SnapshotDownload), as listing prefixes: nothing else under agents/ becomes listable.
    const read = stmts.find((x: any) => x.Sid === "SnapshotDownload");
    // The bundle a run started from is one of them. The route asks whether it is there by the same listing, so that a base that is gone
    // is "no base" (the copy is then served alone) and not an outage.
    const all = [read.Resource].flat().map((r: string) => r.replace(`arn:aws:s3:::hamh-direct-harness-${ACCOUNT}/`, "")).sort();
    expect(all).toContain("runs/*/input/repo.bundle");
    const keys = all.filter((k: string) => k !== "runs/*/input/repo.bundle");
    // Six keys of the saved copies and three of the files read back from a stopped session's storage.
    expect(keys).toHaveLength(9);
    expect(keys.filter((k: string) => k.includes("agents/recovery/"))).toEqual([
      "runs/*/agents/recovery/turns/?/recovery.bundle",
      "runs/*/agents/recovery/turns/??/recovery.bundle",
      "runs/*/agents/recovery/turns/???/recovery.bundle",
    ]);
    expect([...list.Condition.StringLike["s3:prefix"]].sort()).toEqual(all);
    expect(Object.keys(list.Condition)).toEqual(["StringLike"]);
    expect(JSON.stringify(list)).not.toMatch(/agents\/\*|turns\/\*|\/hidden|transcript|summary/);
    // Three listings in all, each by the keys of one route.
    expect(stmts.filter((x: any) => [x.Action].flat().includes("s3:ListBucket")).map((x: any) => x.Sid).sort())
      .toEqual(["ListDeliveredHead", "ListRunUploads", "ListSnapshot", "ListTranscriptPrefix"]);
  });

  // `POST /v1/runs/{runId}/retry` starts a blocked run again with the request it was started with, so the role reads the stored request
  // object of a run (control-api checks that the caller owns the run before it reads). The role already writes this key; it reads that key and
  // no other new one, and the statement has no condition that a plain GET would not carry.
  test("control-api may read the stored request of a run, to start a blocked run again", () => {
    const role = Object.values(resourcesOf(t, "AWS::IAM::Role")).map((r) => r.Properties as any)
      .find((r) => r.RoleName === "hamh-direct-control-api");
    const stmts = role.Policies.flatMap((p: any) => p.PolicyDocument.Statement);
    const bucket = `arn:aws:s3:::hamh-direct-harness-${ACCOUNT}`;
    const read = stmts.find((x: any) => x.Sid === "ReadRunRequests");
    expect(read, "the statement exists").toBeDefined();
    expect(read).toEqual({
      Sid: "ReadRunRequests", Effect: "Allow", Action: ["s3:GetObject"], Resource: `${bucket}/runs/*/input/request.json`,
    });
    // It reads the key the role writes, and the write of the request stays one statement; the other writes are the uploaded files' (issue 1146)
    // and the failure text of a message's stage (issue 1393).
    const write = stmts.filter((x: any) => [x.Action].flat().includes("s3:PutObject"));
    expect(write.map((x: any) => x.Sid)).toEqual(["RunRequests", "UploadRunFiles", "FailedStageText"]);
    expect(write[0].Resource).toBe(read.Resource);
    // Nothing else of the input prefix and nothing of the hidden tests.
    expect(JSON.stringify(read)).not.toMatch(/hidden|input\/\*|agents|deliverable|evidence/);
  });

  // The download of the work in progress. The route reads the record and the first bytes of the bundle and presigns the
  // bundle, so the role may get these two objects of the direct agent and nothing else under agents/ (the transcript, the summary,
  // the stop digests, the nonce and the final bundle stay closed to it).
  // The files the service read back from a stopped session's storage are one more object per session, under a prefix of their own
  // (agents/recovery/). The same route serves them, chosen or not, so the same statement names them, with the same three patterns.
  test("control-api may get the snapshot bundle and its record of the direct agent and the bundle read back from a session, and nothing else under agents/", () => {
    const role = Object.values(resourcesOf(t, "AWS::IAM::Role")).map((r) => r.Properties as any)
      .find((r) => r.RoleName === "hamh-direct-control-api");
    const stmts = role.Policies.flatMap((p: any) => p.PolicyDocument.Statement);
    // Review of issue 1176: s3:GetObjectTagging reads a tag set and no byte of an object; its one statement, TagRunUploads, is pinned in the
    // i1146 test above and in test/i1176-waiting-uploads.test.ts. FailedStageText reads the first bytes of its one bundle key
    // (test/i1393-gateway-async.test.ts pins the statement).
    const reads = stmts.filter((x: any) => [x.Action].flat().some((a: string) => a.startsWith("s3:Get") && a !== "s3:GetObjectTagging"));
    expect(reads.map((x: any) => x.Sid).sort()).toEqual(["FailedStageText", "PresignArtifacts", "ReadRunRequests", "ReadTranscriptChunks", "SnapshotDownload"]);
    const snap = reads.find((x: any) => x.Sid === "SnapshotDownload");
    expect(snap.Effect).toBe("Allow");
    // GetObjectVersion on the same two keys only: the URL is pinned to the version whose header the route checked.
    expect([snap.Action].flat().sort()).toEqual(["s3:GetObject", "s3:GetObjectVersion"]);
    expect([snap.Resource].flat().sort()).toEqual([
      `arn:aws:s3:::hamh-direct-harness-${ACCOUNT}/runs/*/agents/direct/turns/?/snapshot.bundle`,
      `arn:aws:s3:::hamh-direct-harness-${ACCOUNT}/runs/*/agents/direct/turns/?/snapshot.json`,
      `arn:aws:s3:::hamh-direct-harness-${ACCOUNT}/runs/*/agents/direct/turns/??/snapshot.bundle`,
      `arn:aws:s3:::hamh-direct-harness-${ACCOUNT}/runs/*/agents/direct/turns/??/snapshot.json`,
      `arn:aws:s3:::hamh-direct-harness-${ACCOUNT}/runs/*/agents/direct/turns/???/snapshot.bundle`,
      `arn:aws:s3:::hamh-direct-harness-${ACCOUNT}/runs/*/agents/direct/turns/???/snapshot.json`,
      `arn:aws:s3:::hamh-direct-harness-${ACCOUNT}/runs/*/agents/recovery/turns/?/recovery.bundle`,
      `arn:aws:s3:::hamh-direct-harness-${ACCOUNT}/runs/*/agents/recovery/turns/??/recovery.bundle`,
      `arn:aws:s3:::hamh-direct-harness-${ACCOUNT}/runs/*/agents/recovery/turns/???/recovery.bundle`,
      // The bundle a run started from, which a saved copy may need (its own test is below).
      `arn:aws:s3:::hamh-direct-harness-${ACCOUNT}/runs/*/input/repo.bundle`,
    ]);
    // The role reads what a session and the worker of a read wrote; it writes nothing there.
    expect(JSON.stringify(stmts.filter((x: any) => JSON.stringify(x.Resource ?? "").includes("agents/")).flatMap((x: any) => [x.Action].flat())))
      .not.toMatch(/Put|Delete/);
    expect(snap.Condition).toBeUndefined();
    expect(stmts.filter((x: any) => [x.Action].flat().includes("s3:GetObjectVersion")).map((x: any) => x.Sid)).toEqual(["SnapshotDownload"]);
    // The listings are the transcript route's (inside the transcript prefix), the follow-up run's (the exact key of a delivered head) and this route's
    // own; each has its own test.
    expect(stmts.filter((x: any) => [x.Action].flat().includes("s3:ListBucket")).map((x: any) => x.Sid).sort()).toEqual(["ListDeliveredHead", "ListRunUploads", "ListSnapshot", "ListTranscriptPrefix"]);
    expect(JSON.stringify(snap)).not.toMatch(/agents\/\*|turns\/\*|\/hidden/);
  });

  // A saved copy of a run's work may leave out what the bundle the run started from holds. The download route then signs a second
  // GET, of that one object and pinned to the version it read, for a client that takes both parts. That is one more resource in the
  // statement that already carries the route's version reads: no new statement, no listing, and nothing else under input/.
  test("b860 the snapshot download grant names the bundle a run started from, and nothing else changes", () => {
    const role = Object.values(resourcesOf(t, "AWS::IAM::Role")).map((r) => r.Properties as any)
      .find((r) => r.RoleName === "hamh-direct-control-api");
    const stmts = role.Policies.flatMap((p: any) => p.PolicyDocument.Statement);
    const base = `arn:aws:s3:::hamh-direct-harness-${ACCOUNT}/runs/*/input/repo.bundle`;
    const snap = stmts.find((x: any) => x.Sid === "SnapshotDownload");
    expect([snap.Resource].flat()).toContain(base);
    expect([snap.Resource].flat()).toHaveLength(10);
    expect([snap.Action].flat().sort()).toEqual(["s3:GetObject", "s3:GetObjectVersion"]);
    // The listing statement of the route names the same one key as a prefix, so the route can ask whether the base is there (a GET of an absent key
    // is 403 for a role that may not list the bucket). No other statement of the role names the object, and nothing else under input/ is listable.
    expect(stmts.filter((x: any) => JSON.stringify(x).includes("input/repo.bundle")).map((x: any) => x.Sid).sort()).toEqual(["ListSnapshot", "SnapshotDownload"]);
    const list = stmts.find((x: any) => x.Sid === "ListSnapshot");
    expect([list.Condition.StringLike["s3:prefix"]].flat().filter((k: string) => k.includes("input/"))).toEqual(["runs/*/input/repo.bundle"]);
    // The role has the statements it had: the list of their ids is pinned by the run index test below.
  });

  // POST /v1/prompt-help asks the helper model through the run-session function. The grant for it is one statement:
  // an invoke of that one function, by the ARN built from the stage's names. No grant on a model comes with it. Issue 1336: the start
  // check reads one ref through the repo-gateway, the role's one other Lambda grant: an invoke of that one function.
  test("prompt help adds one grant: an invoke of the run-session function and of nothing else", () => {
    const role = Object.values(resourcesOf(t, "AWS::IAM::Role")).map((r) => r.Properties as any)
      .find((r) => r.RoleName === "hamh-direct-control-api");
    const stmts = role.Policies.flatMap((p: any) => p.PolicyDocument.Statement);
    const lambdaGrants = stmts.filter((x: any) => [x.Action].flat().some((a: string) => a.toLowerCase().startsWith("lambda:")));
    expect(lambdaGrants).toEqual([{
      Sid: "HelpPromptThroughRunSession", Effect: "Allow", Action: ["lambda:InvokeFunction"],
      Resource: `arn:aws:lambda:${REGION}:${ACCOUNT}:function:hamh-direct-run-session`,
    }, {
      Sid: "BaseRefThroughRepoGateway", Effect: "Allow", Action: ["lambda:InvokeFunction"],
      Resource: `arn:aws:lambda:${REGION}:${ACCOUNT}:function:hamh-direct-repo-gateway`,
    }]);
    // The role names no model action: the helper call runs in the run-session function's role.
    for (const x of stmts) for (const a of [x.Action].flat()) expect(a, `${x.Sid}: ${a}`).not.toMatch(/^bedrock:/i);
  });

  // Issue 1212: control-api reads the tokens-per-minute quota of a run's model in the stage's own account before it creates the run and for the
  // model list: GetServiceQuota on the quota resources of service bedrock, in each inference Region, read only. GetAWSDefaultServiceQuota takes no
  // resource and is not granted.
  test("the control-api role may read the Bedrock quotas of its own account with GetServiceQuota and nothing else of Service Quotas", () => {
    const role = Object.values(resourcesOf(t, "AWS::IAM::Role")).map((r) => r.Properties as any)
      .find((r) => r.RoleName === "hamh-direct-control-api");
    const stmts = role.Policies.flatMap((p: any) => p.PolicyDocument.Statement);
    const quota = stmts.filter((x: any) => [x.Action].flat().some((a: string) => a.startsWith("servicequotas:")));
    // Issue 1283 adds the second statement, the two AgentCore session quotas by their codes (test/i1283-limits-grants.test.ts).
    expect(quota.map((x: any) => x.Sid)).toEqual(["ReadModelQuotas", "ReadSessionQuotas"]);
    for (const q of quota) expect([q.Action].flat(), q.Sid).toEqual(["servicequotas:GetServiceQuota"]);
    expect(quota[0].Effect).toBe("Allow");
    expect([quota[0].Action].flat()).toEqual(["servicequotas:GetServiceQuota"]);
    expect([quota[0].Resource].flat().sort()).toEqual(
      ["us-east-1", "us-east-2", "us-west-2"].map((r) => `arn:aws:servicequotas:${r}:${ACCOUNT}:bedrock/*`),
    );
    expect(quota[0].Condition).toBeUndefined();
  });

  // The run index lives in the harness table under OWNER#<hash of the caller>, written by control-api (the start and the
  // backfill, both an UpdateItem that keeps the fields already there) and updated by run-session at the end of a run (it holds a
  // table-wide UpdateItem already). Reads and the page join use the table-wide GetItem and Query. The statement set of control-api is
  // pinned: a new grant is a decision.
  test("the run index adds one DynamoDB grant: UpdateItem on the OWNER# partition only", () => {
    const role = Object.values(resourcesOf(t, "AWS::IAM::Role")).map((r) => r.Properties as any)
      .find((r) => r.RoleName === "hamh-direct-control-api");
    const stmts = role.Policies.flatMap((p: any) => p.PolicyDocument.Statement);
    expect(stmts.map((x: any) => x.Sid).sort()).toEqual([
      "AssumeDownloadSigner", "BaseRefThroughRepoGateway", "CancelRun", "DataKeyThroughDynamoDbAndS3", "DeployLockParameter", "DeploymentParameters", "EndPause", "EventHead", "FailedStageText", "HarnessTable", "HelpPromptThroughRunSession", "ImageProtocols", "InstancesRuntimeArnParameter", "ListDeliveredHead", "ListRunUploads", "ListSnapshot", "ListTranscriptPrefix", "OperatorRunList", "OwnLogs",
      "PresignArtifacts", "ReadModelQuotas", "ReadQuotaUse", "ReadRunRequests", "ReadSessionQuotas", "ReadTranscriptChunks", "RepositoryAllowlist", "RouteHealthRead", "RouteHealthReset", "RunControl", "RunIndex", "RunRequests",
      "RunsByOwner", "SnapshotDownload", "StartRun", "TagRunUploads", "Tracing", "UpdateQueue", "UploadRunFiles", "VerifyRouteLadder",
    ]);
    const index = stmts.find((x: any) => x.Sid === "RunIndex");
    expect(index.Effect).toBe("Allow");
    expect([index.Action].flat()).toEqual(["dynamodb:UpdateItem"]);
    expect(index.Resource).toBe(`arn:aws:dynamodb:${REGION}:${ACCOUNT}:table/hamh-direct-harness`);
    expect(index.Condition).toEqual({ "ForAllValues:StringLike": { "dynamodb:LeadingKeys": ["OWNER#*"] } });
    const table = stmts.find((x: any) => x.Sid === "HarnessTable");
    // The page join (a Query of the owner partition), the backfill's reads and the run list's own reads use these three.
    expect([table.Action].flat().sort()).toEqual(["dynamodb:GetItem", "dynamodb:PutItem", "dynamodb:Query"]);
    // No batch read outside the two partitions that already had one, and no delete anywhere.
    const batch = stmts.filter((x: any) => [x.Action].flat().includes("dynamodb:BatchGetItem"));
    expect(batch.map((x: any) => x.Sid).sort()).toEqual(["RepositoryAllowlist", "RouteHealthRead"]);
    expect(stmts.filter((x: any) => [x.Action].flat().includes("dynamodb:DeleteItem")).map((x: any) => x.Sid)).toEqual(["RepositoryAllowlist"]);
    // Every UpdateItem is scoped to a partition family; none is table-wide.
    for (const x of stmts.filter((y: any) => [y.Action].flat().includes("dynamodb:UpdateItem"))) {
      expect(x.Condition?.["ForAllValues:StringLike"]?.["dynamodb:LeadingKeys"], x.Sid).toBeDefined();
    }
  });

  // The answer of the download route holds a presigned URL, a bearer capability. The API Gateway stage logs no request or
  // response body: no data trace and no execution log, and no access log.
  test("the /v1 stage logs no bodies: no data trace, no logging level, no access log", () => {
    const stages = Object.values(resourcesOf(t, "AWS::ApiGateway::Stage")).map((r) => r.Properties as any);
    const v1 = stages.filter((s) => JSON.stringify(s.RestApiId).includes("V1Api"));
    expect(v1).toHaveLength(1);
    expect(v1[0].AccessLogSetting).toBeUndefined();
    for (const m of v1[0].MethodSettings ?? []) {
      expect(m.DataTraceEnabled ?? false).toBe(false);
      expect(m.LoggingLevel ?? "OFF").toBe("OFF");
    }
  });

  test("log groups have a retention", () => {
    const lgs = Object.values(resourcesOf(t, "AWS::Logs::LogGroup")).map((r) => r.Properties as any);
    expect(lgs.length).toBeGreaterThanOrEqual(1);
    for (const lg of lgs) expect(lg.RetentionInDays).toBeGreaterThan(0);
  });
});

describe("control stack outputs", () => {
  test("the internal API id and URL are stack outputs for the dispatcher and agentd", () => {
    const outs = template("direct", "control").toJSON().Outputs ?? {};
    expect(Object.keys(outs)).toEqual(expect.arrayContaining(["InternalApiId", "InternalApiUrl", "V1ApiUrl"]));
    expect(JSON.stringify(outs.InternalApiUrl.Value)).toContain(`.execute-api.${REGION}.amazonaws.com/direct`);
    expect(JSON.stringify(outs.V1ApiUrl.Value)).toContain(`.execute-api.${REGION}.amazonaws.com/direct`);
  });
});
