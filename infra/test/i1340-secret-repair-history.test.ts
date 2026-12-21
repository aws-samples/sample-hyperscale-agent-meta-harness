import { describe, expect, test } from "vitest";
import { ACCOUNT, resolveStageSettings, stageConfig } from "../lib/config.ts";
import { entryOptions } from "../lib/entry.ts";
import { phase2Images, resourcesOf, template } from "./helpers.ts";

// Issue 1340: the stage setting HAMH_SECRET_REPAIR_HISTORY says what a delivery after a secret repair does with the run's commits: `keep`, the
// default, keeps them with each flagged string replaced when it can; `flatten` delivers the final tree as one new commit. The bundle
// validator reads it as the variable of the same name (crates/delivery/src/lambda.rs `Config::from_lookup`); the CDK app gives the
// function the variable only when it is flatten, so keep leaves it out of that function's environment. The record grants of the kept history
// (`SecretSpansRecord`, `ReadExportRecord`, tested below) are part of every stage's template.
const FIXTURE_LAMBDA_DIR = new URL("./fixtures/lambda", import.meta.url).pathname;
const ENV = { HAMH_LAMBDA_DIR: FIXTURE_LAMBDA_DIR };

const deliveryEnvs = (settings?: { secretRepairHistory?: string }) => {
  const t = template("direct", "delivery", { ...phase2Images("direct"), ...(settings === undefined ? {} : { settings }) });
  const out: Record<string, Record<string, unknown>> = {};
  for (const p of Object.values(resourcesOf(t, "AWS::Lambda::Function")).map((r) => r.Properties as any)) {
    out[p.FunctionName] = p.Environment.Variables as Record<string, unknown>;
  }
  return out;
};

describe("i1340: HAMH_SECRET_REPAIR_HISTORY, the run's commits after a secret repair", () => {
  test("unset and keep, no delivery function gets the variable, so the validator keeps the commits", () => {
    for (const envs of [deliveryEnvs(), deliveryEnvs({ secretRepairHistory: "keep" })]) {
      expect(Object.keys(envs).sort()).toEqual(["hamh-direct-bundle-validator", "hamh-direct-packager", "hamh-direct-repo-gateway"]);
      for (const vars of Object.values(envs)) expect(vars).not.toHaveProperty("HAMH_SECRET_REPAIR_HISTORY");
    }
    expect(resolveStageSettings({}).secretRepairHistory).toBeUndefined();
    expect(stageConfig("direct", resolveStageSettings({ secretRepairHistory: "keep" })).secretRepairHistory).toBeUndefined();
  });

  test("flatten, the bundle-validator function alone carries the word flatten", () => {
    const envs = deliveryEnvs({ secretRepairHistory: "flatten" });
    expect(envs["hamh-direct-bundle-validator"]).toHaveProperty("HAMH_SECRET_REPAIR_HISTORY", "flatten");
    expect(envs["hamh-direct-repo-gateway"]).not.toHaveProperty("HAMH_SECRET_REPAIR_HISTORY");
    expect(envs["hamh-direct-packager"]).not.toHaveProperty("HAMH_SECRET_REPAIR_HISTORY");
    expect(stageConfig("direct", resolveStageSettings({ secretRepairHistory: " FLATTEN " })).secretRepairHistory).toBe("flatten");
  });

  test("keep or flatten in any letter case; any other word throws at synth and names the variable", () => {
    for (const bad of ["yes", "on", "squash", "flat", "default"]) {
      expect(() => resolveStageSettings({ secretRepairHistory: bad }), bad).toThrow(/HAMH_SECRET_REPAIR_HISTORY=".*" is not one of keep, flatten/);
    }
  });

  test("the entry reads the variable of the deploy", () => {
    expect(entryOptions({ ...ENV, HAMH_SECRET_REPAIR_HISTORY: " flatten " }).settings).toEqual({ secretRepairHistory: "flatten" });
  });
});

// Issue 1340, review: the record of where the flagged strings are (crates/delivery/src/rewrite.rs `spans_key`) is written by the bundle validator
// at the first refusal and read by it at the flatten call; the packager reads the delivery record (`export.json`) for the counts and the reason of
// EVIDENCE.md. Without these grants a deployed stage never keeps a run's commits.
describe("i1340: the delivery roles reach the records of a kept or flattened history", () => {
  const t = template("direct", "delivery");
  const RUN = "01M4HA6ZFWNP2PFSF6CBJ2MYC9";
  const statementsOf = (roleName: string): any[] => {
    const roles = Object.entries(resourcesOf(t, "AWS::IAM::Role")).filter(([, r]) => (r.Properties as any).RoleName === roleName);
    expect(roles, roleName).toHaveLength(1);
    const [roleId, role] = roles[0];
    const attached = Object.values(resourcesOf(t, "AWS::IAM::ManagedPolicy")).map((r) => r.Properties as any)
      .filter((p) => (p.Roles ?? []).some((x: unknown) => JSON.stringify(x) === JSON.stringify({ Ref: roleId })));
    return [...(role.Properties as any).Policies.flatMap((p: any) => p.PolicyDocument.Statement), ...attached.flatMap((p) => p.PolicyDocument.Statement)];
  };
  const list = (v: unknown): string[] => (v === undefined ? [] : Array.isArray(v) ? v : [v as string]);
  const match = (pattern: string, value: string) =>
    new RegExp(`^${pattern.replace(/[.+^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*").replace(/\?/g, ".")}$`).test(value);
  const allows = (st: any[], action: string, key: string) => {
    const hits = (s: any) => list(s.Action).some((a) => match(a, action)) && list(s.Resource).some((r) => typeof r === "string" && match(r, key));
    return st.some((s) => s.Effect === "Allow" && s.Condition === undefined && hits(s)) && !st.some((s) => s.Effect === "Deny" && hits(s));
  };
  const arn = (rel: string) => `arn:aws:s3:::hamh-direct-harness-${ACCOUNT}/runs/${RUN}/${rel}`;
  const role = (n: string) => statementsOf(`hamh-direct-${n}`);

  test("the bundle validator writes and reads the record of the flagged places, and no other role reaches it", () => {
    const key = arn("deliverable/secret-spans.json");
    for (const action of ["s3:PutObject", "s3:GetObject"]) {
      expect(allows(role("bundle-validator"), action, key), action).toBe(true);
      expect(allows(role("packager"), action, key), action).toBe(false);
      expect(allows(role("repo-gateway"), action, key), action).toBe(false);
    }
    expect(allows(role("bundle-validator"), "s3:PutObject", arn("deliverable/secret-spans.json.bak"))).toBe(false);
  });

  test("the packager reads the delivery record and still cannot write it", () => {
    const key = arn("deliverable/export.json");
    expect(allows(role("packager"), "s3:GetObject", key)).toBe(true);
    expect(allows(role("packager"), "s3:PutObject", key)).toBe(false);
    expect(allows(role("packager"), "s3:GetObject", arn("deliverable/secret-spans.json"))).toBe(false);
  });
});

// Review of issue 1340: before the rewrite starts the bundle validator writes the marker of a keep attempt beside the record of the flagged places
// (crates/delivery/src/rewrite.rs `attempt_key`: the head and the start time, never a value) and reads it at the next validation, which flattens at
// once when an attempt for the same head did not finish. The same statement grants both keys; no other role reaches the marker.
describe("d1340qfix: the bundle validator writes and reads the marker of a keep attempt", () => {
  const t = template("direct", "delivery");
  const RUN = "01M4HA6ZFWNP2PFSF6CBJ2MYC9";
  const arn = (rel: string) => `arn:aws:s3:::hamh-direct-harness-${ACCOUNT}/runs/${RUN}/${rel}`;
  const statementsOf = (roleName: string): any[] => {
    const role = Object.values(resourcesOf(t, "AWS::IAM::Role")).find((r) => (r.Properties as any).RoleName === roleName);
    return ((role?.Properties as any)?.Policies ?? []).flatMap((p: any) => p.PolicyDocument.Statement);
  };
  const list = (v: unknown): string[] => (v === undefined ? [] : Array.isArray(v) ? v : [v as string]);
  const match = (pattern: string, value: string) =>
    new RegExp(`^${pattern.replace(/[.+^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*").replace(/\?/g, ".")}$`).test(value);
  const allows = (st: any[], action: string, key: string) =>
    st.some((s) => s.Effect === "Allow" && s.Condition === undefined && list(s.Action).some((a) => match(a, action))
      && list(s.Resource).some((r) => typeof r === "string" && match(r, key)));

  test("SecretSpansRecord grants the marker beside the record, to the bundle validator alone", () => {
    const spans = statementsOf("hamh-direct-bundle-validator").find((s) => s.Sid === "SecretSpansRecord");
    expect(list(spans.Resource).map((r) => r.split("/runs/")[1]).sort()).toEqual(["*/deliverable/keep-attempt.json", "*/deliverable/secret-spans.json"]);
    const key = arn("deliverable/keep-attempt.json");
    for (const action of ["s3:PutObject", "s3:GetObject"]) {
      expect(allows(statementsOf("hamh-direct-bundle-validator"), action, key), action).toBe(true);
      expect(allows(statementsOf("hamh-direct-packager"), action, key), action).toBe(false);
      expect(allows(statementsOf("hamh-direct-repo-gateway"), action, key), action).toBe(false);
    }
  });
});
