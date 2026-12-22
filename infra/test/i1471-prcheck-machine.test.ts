import { readFileSync } from "node:fs";
import { describe, expect, test } from "vitest";
import { ACCOUNT, DEFAULT_PR_CHECK_THROTTLE_WAIT_S, MAX_PR_CHECK_THROTTLE_WAIT_S, REGION, resolveStageSettings, stageConfig } from "../lib/config.ts";
import { entryOptions } from "../lib/entry.ts";
import { repositoryArns } from "./earlier-names.ts";
import { phase2Images, resourcesOf, template } from "./helpers.ts";

// Issue 1471: the rule hamh-<stage>-prcheck starts the Standard machine hamh-<stage>-prcheck (statemachines/prcheck.asl.json, in the delivery
// stack beside the project) in place of the CodeBuild project. The machine asks repo-gateway's op pr-check whether the source commit has a
// root buildspec.yml, starts the build and waits for it, and tries a build whose source fetch the endpoint throttled again, within
// HAMH_PR_CHECK_THROTTLE_WAIT_S seconds of pauses (default 480). The project, its build role and the approval rule are unchanged.
const E2E = repositoryArns(REGION, ACCOUNT);
const ASL = new URL("../../statemachines/prcheck.asl.json", import.meta.url);
const GATEWAY_ARN = `arn:aws:lambda:${REGION}:${ACCOUNT}:function:hamh-direct-repo-gateway`;
const PROJECT_ARN = `arn:aws:codebuild:${REGION}:${ACCOUNT}:project/hamh-direct-prcheck`;
const MANAGED_RULE = `arn:aws:events:${REGION}:${ACCOUNT}:rule/StepFunctionsGetEventForCodeBuildStartBuildRule`;
const FIXTURE_LAMBDA_DIR = new URL("./fixtures/lambda", import.meta.url).pathname;
const ENV = { HAMH_LAMBDA_DIR: FIXTURE_LAMBDA_DIR };

type T = ReturnType<typeof template>;
const props = (t: T, type: string) => Object.values(resourcesOf(t, type)).map((r) => r.Properties as any);
const role = (t: T, name: string) => {
  const found = props(t, "AWS::IAM::Role").filter((p) => p.RoleName === name);
  expect(found, name).toHaveLength(1);
  return found[0];
};
const stmts = (r: any) => r.Policies.flatMap((p: any) => p.PolicyDocument.Statement);
const theRule = (t: T) => {
  const rules = props(t, "AWS::Events::Rule");
  expect(rules).toHaveLength(1);
  return rules[0];
};
/** The input template with the event's placeholders filled, as EventBridge sends it. */
const filled = (target: any) => JSON.parse(String(target.InputTransformer.InputTemplate)
  .replace("<prId>", "7").replace("<revId>", "rev-7").replace(/<src>/g, "s".repeat(40))
  .replace("<dst>", "d".repeat(40)).replace(/<repo>/g, "hamh-e2e-python-calc"));
const pr = { repository: "hamh-e2e-python-calc", pullRequestId: "7", revisionId: "rev-7", sourceCommit: "s".repeat(40), destinationCommit: "d".repeat(40) };

describe("i1471 the pull request check starts through the machine hamh-direct-prcheck", () => {
  const t = template("direct", "delivery");

  test("i1471 the rule keeps its event pattern and its one target is the machine, with the five fields and the first counts", () => {
    const r = theRule(t);
    expect(r.Name).toBe("hamh-direct-prcheck");
    expect(r.EventPattern).toEqual({
      source: ["aws.codecommit"],
      "detail-type": ["CodeCommit Pull Request State Change"],
      resources: E2E.map((arn) => ({ prefix: arn.slice(0, -1) })),
      detail: {
        event: ["pullRequestCreated", "pullRequestSourceBranchUpdated"],
        pullRequestStatus: ["Open"],
        destinationReference: ["refs/heads/main"],
        sourceReference: [{ prefix: "refs/heads/harness/" }],
      },
    });
    expect(r.Targets).toHaveLength(1);
    const target = r.Targets[0];
    expect(target.Arn).toEqual({ Ref: "PrCheckMachine" });
    expect(target.RoleArn).toEqual({ "Fn::GetAtt": ["PrCheckEventsRole", "Arn"] });
    expect(target.InputTransformer.InputPathsMap).toEqual({
      prId: "$.detail.pullRequestId", revId: "$.detail.revisionId", src: "$.detail.sourceCommit",
      dst: "$.detail.destinationCommit", repo: "$.detail.repositoryNames[0]",
    });
    expect(filled(target)).toEqual({ pr, tries: 0, pausedS: 0, budgetS: 480, failure: null });
  });

  test("i1471 the machine is Standard, named hamh-direct-prcheck, and its definition is the file with the function and the project bound", () => {
    const ms = props(t, "AWS::StepFunctions::StateMachine");
    expect(ms).toHaveLength(1);
    const m = ms[0];
    expect(m.StateMachineName).toBe("hamh-direct-prcheck");
    expect(m.StateMachineType).toBe("STANDARD");
    expect(m.RoleArn).toEqual({ "Fn::GetAtt": ["PrCheckStartRole", "Arn"] });
    const text = readFileSync(ASL, "utf8");
    expect(m.DefinitionString).toBe(text);
    expect(m.DefinitionSubstitutions).toEqual({ RepoGatewayArn: GATEWAY_ARN, ProjectName: "hamh-direct-prcheck" });
    expect(m.TracingConfiguration).toEqual({ Enabled: true });
    // Every placeholder is a quoted string, so the file parses as JSON; the machine sets no TimeoutSeconds of its own.
    expect([...text.matchAll(/\$\{([A-Za-z]+)\}/g)].map((x) => x[1]).sort()).toEqual(["ProjectName", "RepoGatewayArn"]);
    expect(text).not.toMatch(/[^"]\$\{/);
    expect(JSON.parse(text).TimeoutSeconds).toBeUndefined();
  });

  test("i1471 the events role may only start the machine", () => {
    const r = role(t, "hamh-direct-prcheck-events");
    expect(stmts(r)).toEqual([{ Sid: "StartThePrCheckMachine", Effect: "Allow", Action: "states:StartExecution", Resource: { Ref: "PrCheckMachine" } }]);
    expect(JSON.stringify(stmts(r))).not.toContain("codebuild:");
  });

  test("i1471 the machine role may invoke the gateway, run builds of the project and keep the managed rule of startBuild.sync, nothing else", () => {
    const r = role(t, "hamh-direct-prcheck-start");
    expect(r.AssumeRolePolicyDocument.Statement).toEqual([
      { Effect: "Allow", Principal: { Service: "states.amazonaws.com" }, Action: "sts:AssumeRole",
        Condition: { StringEquals: { "aws:SourceAccount": ACCOUNT } } },
    ]);
    expect(stmts(r)).toEqual([
      { Sid: "PlanThroughRepoGateway", Effect: "Allow", Action: "lambda:InvokeFunction", Resource: [GATEWAY_ARN, `${GATEWAY_ARN}:*`] },
      { Sid: "RunThePrCheckBuild", Effect: "Allow", Action: ["codebuild:StartBuild", "codebuild:StopBuild", "codebuild:BatchGetBuilds"], Resource: PROJECT_ARN },
      { Sid: "WaitForTheBuild", Effect: "Allow", Action: ["events:PutTargets", "events:PutRule", "events:DescribeRule"], Resource: MANAGED_RULE },
      { Sid: "Tracing", Effect: "Allow", Action: ["xray:PutTraceSegments", "xray:PutTelemetryRecords", "xray:GetSamplingRules", "xray:GetSamplingTargets"], Resource: "*" },
    ]);
  });

  test("i1471 the project has no AutoRetryLimit and its build role gains nothing", () => {
    const projects = props(t, "AWS::CodeBuild::Project");
    expect(projects).toHaveLength(1);
    expect(projects[0].AutoRetryLimit).toBeUndefined();
    expect(projects[0].Source.GitCloneDepth).toBe(1);
    const build = role(t, "hamh-direct-prcheck-build");
    const allowed = stmts(build).filter((s: any) => s.Effect === "Allow").flatMap((s: any) => [s.Action].flat()).sort();
    expect(allowed).toEqual([
      "codecommit:GetFile", "codecommit:GetPullRequest", "codecommit:GitPull", "codecommit:PostCommentForPullRequest", "codecommit:UpdatePullRequestApprovalState",
      "ecr:BatchCheckLayerAvailability", "ecr:BatchGetImage", "ecr:BatchImportUpstreamImage", "ecr:CreateRepository", "ecr:GetAuthorizationToken",
      "ecr:GetDownloadUrlForLayer", "ecr:TagResource", "logs:CreateLogStream", "logs:PutLogEvents", "s3:GetBucketAcl", "s3:GetBucketLocation",
      "s3:GetObject", "s3:GetObjectVersion",
    ]);
  });

  test("i1471 repo-gateway may list a folder of the stage's repositories", () => {
    const r = role(t, "hamh-direct-repo-gateway");
    const read = stmts(r).find((s: any) => s.Sid === "ReadE2eRepositories");
    expect([read.Action].flat().sort()).toEqual(["codecommit:GetFolder", "codecommit:GetRepository", "codecommit:GitPull"]);
    expect(read.Resource).toEqual(E2E);
  });
});

describe("i1471 HAMH_PR_CHECK_THROTTLE_WAIT_S, the seconds one pull request check may pause between tries of a busy source fetch", () => {
  const budget = (settings?: Record<string, string>) =>
    filled(theRule(template("direct", "delivery", { ...phase2Images("direct"), ...(settings === undefined ? {} : { settings }) })).Targets[0]).budgetS;

  test("i1471 the input template's budgetS is 480 by default, a number the CDK writes", () => {
    expect(DEFAULT_PR_CHECK_THROTTLE_WAIT_S).toBe(480);
    expect(MAX_PR_CHECK_THROTTLE_WAIT_S).toBe(28_800);
    expect(budget()).toBe(480);
    expect(stageConfig("direct").prCheck.throttleWaitS).toBe(480);
  });

  test("i1471 a set value reaches the input template, 0 and 28800 at the ends", () => {
    expect(budget({ prCheckThrottleWaitS: "120" })).toBe(120);
    expect(budget({ prCheckThrottleWaitS: "0" })).toBe(0);
    expect(budget({ prCheckThrottleWaitS: " 28800 " })).toBe(28_800);
    expect(resolveStageSettings({ prCheckThrottleWaitS: "480" }).prCheck.throttleWaitS).toBe(480);
  });

  test("i1471 a value out of range stops the synth with one sentence that names the setting", () => {
    for (const bad of ["28801", "-1", "1.5", "eight minutes", "0480", "480s"]) {
      expect(() => resolveStageSettings({ prCheckThrottleWaitS: bad }), bad)
        .toThrow(/^HAMH_PR_CHECK_THROTTLE_WAIT_S=".*" is not a whole number of seconds from 0 to 28800 \(unset or empty means 480\)$/);
    }
    expect(() => entryOptions({ ...ENV, HAMH_PR_CHECK_THROTTLE_WAIT_S: "28801" })).toThrow(/HAMH_PR_CHECK_THROTTLE_WAIT_S="28801"/);
    expect(entryOptions({ ...ENV, HAMH_PR_CHECK_THROTTLE_WAIT_S: "60" }).settings).toEqual({ prCheckThrottleWaitS: "60" });
  });
});
