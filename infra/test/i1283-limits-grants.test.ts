// Issue 1283: control-api reads the limits that can stop work with the stage's own role, and only those reads. Three grants, each one action:
// - `ReadSessionQuotas`: GetServiceQuota of the two AgentCore session quotas (active sessions, the rate of new runtime sessions) of this account in the
//   stage's Region, by their quota codes; no other code and no other service.
// - `ReadQuotaUse`: GetMetricData, the measured use of a model's tokens-per-minute quota (EstimatedTPMQuotaUsage) and the sessions in use
//   (AgentCore's ActiveSessionCount). The action takes no resource and no condition key, so its resource is `*`; it reads metrics only.
// The role still lists no execution (the cancel test of control.test.ts holds that): the sessions in use come from the metric.
import { describe, expect, test } from "vitest";
import { resourcesOf, template } from "./helpers.ts";
import { ACCOUNT, REGION } from "../lib/config.ts";

describe("issue 1283: the grants of the limits", () => {
  const t = template("direct", "control");
  const role = Object.values(resourcesOf(t, "AWS::IAM::Role")).map((r) => r.Properties as any)
    .find((r) => r.RoleName === "hamh-direct-control-api");
  const stmts: any[] = role.Policies.flatMap((p: any) => p.PolicyDocument.Statement);
  const bySid = (sid: string) => stmts.find((x) => x.Sid === sid);

  test("the session quotas of AgentCore are read by their two codes in the stage's Region", () => {
    expect(bySid("ReadSessionQuotas")).toEqual({
      Sid: "ReadSessionQuotas", Effect: "Allow", Action: ["servicequotas:GetServiceQuota"],
      Resource: ["L-3E5722B2", "L-8EE2AEA2"].map((c) => `arn:aws:servicequotas:${REGION}:${ACCOUNT}:bedrock-agentcore/${c}`),
    });
  });

  test("the sessions in use are read from a metric: the role lists no execution", () => {
    expect(stmts.filter((x) => [x.Action].flat().includes("states:ListExecutions"))).toEqual([]);
  });

  test("the measured use is GetMetricData and nothing else of CloudWatch", () => {
    expect(bySid("ReadQuotaUse")).toEqual({
      Sid: "ReadQuotaUse", Effect: "Allow", Action: ["cloudwatch:GetMetricData"], Resource: "*",
    });
    const cloudwatch = stmts.filter((x) => [x.Action].flat().some((a: string) => a.startsWith("cloudwatch:")));
    expect(cloudwatch.map((x) => x.Sid)).toEqual(["ReadQuotaUse"]);
    // No write, no list of metrics, no alarm and no dashboard.
    for (const x of stmts) for (const a of [x.Action].flat()) expect(a, `${x.Sid}: ${a}`).not.toMatch(/^cloudwatch:(Put|Delete|Set|List|Describe)/);
  });

  test("the role reads no limit with a wildcard action", () => {
    for (const sid of ["ReadSessionQuotas", "ReadQuotaUse"]) {
      for (const a of [bySid(sid)?.Action ?? []].flat()) expect(a, sid).not.toContain("*");
    }
  });
});

// Issue 1283: the quota of new AgentCore runtime sessions is L-8EE2AEA2 ("Rate of new Runtime session creation");
// L-0B3AF7ED names no quota, so a grant of it covered nothing that exists.
describe("dnew-r48fix: the grant names the session-creation quota that exists", () => {
  const t = template("direct", "control");
  const role = Object.values(resourcesOf(t, "AWS::IAM::Role")).map((r) => r.Properties as any)
    .find((r) => r.RoleName === "hamh-direct-control-api");
  const stmts: any[] = role.Policies.flatMap((p: any) => p.PolicyDocument.Statement);
  const grant = stmts.find((x) => x.Sid === "ReadSessionQuotas");

  test("dnew_r48fix_the_session_quotas_grant_is_l_3e5722b2_and_l_8ee2aea2", () => {
    expect(grant.Resource).toEqual(["L-3E5722B2", "L-8EE2AEA2"].map((c) => `arn:aws:servicequotas:${REGION}:${ACCOUNT}:bedrock-agentcore/${c}`));
    expect(JSON.stringify(stmts)).not.toContain("L-0B3AF7ED");
  });
});
