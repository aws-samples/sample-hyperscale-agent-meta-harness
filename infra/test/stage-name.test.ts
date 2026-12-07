import { readFileSync } from "node:fs";
import { describe, expect, test } from "vitest";
import { ACCOUNT, DEFAULT_STAGE_NAME, STACK_NAMES, TARGET, resolveStageName, stageAzs, stageConfig } from "../lib/config.ts";
import { entryOptions } from "../lib/entry.ts";
import { phase2Images, synth } from "./helpers.ts";

// Issue 1168: the stage name is a setting (`HAMH_STAGE_NAME`, or the CDK context `stage`) whose default is `direct`. Every name the stage derives from it
// (stacks, roles, parameters, buckets, log groups, state machines) follows the setting, so a second stage in the same account clashes with none of them.
const FIXTURE = new URL("./fixtures/lambda", import.meta.url).pathname;

type Resource = { Type: string; Properties?: Record<string, any> };

/** Every `...Name` string property of every resource, and each stack name. */
function physicalNames(templates: Map<string, { toJSON(): any }>): string[] {
  const out: string[] = [];
  for (const [stack, t] of templates) {
    out.push(stack);
    for (const r of Object.values(t.toJSON().Resources ?? {}) as Resource[]) {
      if (r.Type === "AWS::BedrockAgentCore::RuntimeEndpoint" || r.Type === "AWS::BedrockAgentCore::GatewayTarget") continue;
      for (const [k, v] of Object.entries(r.Properties ?? {})) {
        if (!/Name$/.test(k) || typeof v !== "string") continue;
        // As in stage-direct.test.ts: a service, a policy's label in its role, an API stage and a metric are not the resource's own account-wide name,
        // and a CodeArtifact repository is named inside its domain (the stack's name).
        if (["ServiceName", "PolicyName", "StageName", "MetricName"].includes(k)) continue;
        out.push(r.Type === "AWS::CodeArtifact::Repository" ? `${stack}/${v}` : v);
      }
    }
  }
  return out;
}

describe("the stage name setting", () => {
  test("unset, empty or blank is direct", () => {
    expect(DEFAULT_STAGE_NAME).toBe("direct");
    for (const word of [undefined, "", "  "]) expect(resolveStageName(word)).toBe("direct");
  });

  test("a lowercase letter, then lowercase letters or digits, 11 characters at most", () => {
    for (const word of ["qa", "direct2", "a", "abcdefghijk"]) expect(resolveStageName(word)).toBe(word);
    expect(resolveStageName(" qa2 ")).toBe("qa2");
    for (const word of ["QA", "2qa", "qa-2", "qa_2", "qa.2", "abcdefghijkl", "q a"]) {
      expect(() => resolveStageName(word), word).toThrow(/HAMH_STAGE_NAME/);
    }
  });

  test("the CDK entry takes HAMH_STAGE_NAME, then the context, and refuses the two when they differ", () => {
    const base = { HAMH_LAMBDA_DIR: FIXTURE };
    expect(entryOptions(base).stage).toBe("direct");
    expect(entryOptions({ ...base, HAMH_STAGE_NAME: "qa2" }).stage).toBe("qa2");
    expect(entryOptions({ ...base, CDK_CONTEXT_JSON: JSON.stringify({ stage: "qa2" }) }).stage).toBe("qa2");
    expect(entryOptions({ ...base, HAMH_STAGE_NAME: "qa2", CDK_CONTEXT_JSON: JSON.stringify({ stage: "qa2" }) }).stage).toBe("qa2");
    // The context `direct` is the default of cdk.json and gives way to the variable; another name in the context and a different one in the variable are refused.
    expect(entryOptions({ ...base, HAMH_STAGE_NAME: "qa2", CDK_CONTEXT_JSON: JSON.stringify({ stage: "direct" }) }).stage).toBe("qa2");
    expect(() => entryOptions({ ...base, HAMH_STAGE_NAME: "qa2", CDK_CONTEXT_JSON: JSON.stringify({ stage: "qa3" }) })).toThrow(/HAMH_STAGE_NAME/);
    expect(() => entryOptions({ ...base, CDK_CONTEXT_JSON: JSON.stringify({ stage: "Bad-Name" }) })).toThrow(/stage/);
  });

  test("with the context of cdk.json (stage direct) HAMH_STAGE_NAME alone names the stage, and an explicit other context is still refused", () => {
    // cdk.json gives the context `stage: direct` to every cdk call; a deploy passes `-c stage=<name>`, which overrides it. HAMH_STAGE_NAME=qa2 with only the
    // default of cdk.json is stage qa2, not a clash of two names.
    const base = { HAMH_LAMBDA_DIR: FIXTURE };
    const cdkJson = JSON.parse(readFileSync(new URL("../cdk.json", import.meta.url), "utf8")).context;
    expect(cdkJson.stage).toBe("direct");
    expect(entryOptions({ ...base, HAMH_STAGE_NAME: "qa2", CDK_CONTEXT_JSON: JSON.stringify(cdkJson) }).stage).toBe("qa2");
    expect(entryOptions({ ...base, CDK_CONTEXT_JSON: JSON.stringify(cdkJson) }).stage).toBe("direct");
    expect(() => entryOptions({ ...base, HAMH_STAGE_NAME: "qa2", CDK_CONTEXT_JSON: JSON.stringify({ ...cdkJson, stage: "qa3" }) })).toThrow(/HAMH_STAGE_NAME/);
  });

  test("a stage the account entry names no AZs for uses the AZs of direct", () => {
    expect(stageAzs(TARGET, "direct")).toEqual(TARGET.azs.direct);
    expect(stageAzs(TARGET, "qa2")).toEqual(TARGET.azs.direct);
    const own = { ...TARGET, azs: { ...TARGET.azs, qa2: ["us-east-1b"] }, azIds: { ...TARGET.azIds, qa2: ["use1-az2"] } };
    expect(stageAzs(own, "qa2")).toEqual(["us-east-1b"]);
  });

  test("stage config of another name: the prefix and AZs follow the name, the layout is the direct stage's", () => {
    const qa = stageConfig("qa2");
    const direct = stageConfig("direct");
    expect(qa.stage).toBe("qa2");
    expect(qa.prefix).toBe("hamh-qa2");
    expect(direct.prefix).toBe("hamh-direct");
    expect({ ...qa, stage: "direct", prefix: "hamh-direct" }).toEqual(direct);
  });
});

describe("a stage named qa2 synthesizes names of its own only", () => {
  const qa = synth("qa2", phase2Images("qa2"));

  test("nine stacks hamh-qa2-*", () => {
    expect([...qa.templates.keys()].sort()).toEqual(STACK_NAMES.map((s) => `hamh-qa2-${s}`).sort());
  });

  test("every physical name carries hamh-qa2, hamh_qa2 or /hamh/qa2, and none names direct", () => {
    const names = physicalNames(qa.templates);
    expect(names.length).toBeGreaterThan(30);
    expect(names.filter((v) => !/hamh-qa2|hamh_qa2|\/hamh\/qa2/.test(v))).toEqual([]);
    expect(names.filter((v) => /hamh-direct|hamh_direct|\/hamh\/direct/.test(v))).toEqual([]);
  });

  test("no template names a resource of stage direct: deploy lock, parameters, roles, buckets, log groups and machines follow the name", () => {
    const all = JSON.stringify([...qa.templates.values()].map((t) => t.toJSON()));
    expect(all).not.toMatch(/hamh-direct|hamh_direct|\/hamh\/direct|HAMH\/direct|--stage direct/);
    for (const want of [`hamh-qa2-harness-${ACCOUNT}`, "/hamh/qa2/deploy-lock", "hamh-qa2-run", "hamh-qa2-run-ended", "hamh-qa2-harness-worker-session",
      "/aws/lambda/hamh-qa2-", "hamh_qa2_harness_worker_python"]) {
      expect(all.includes(want), want).toBe(true);
    }
  });

  test("the stage tag and the API stage are the name", () => {
    const control = qa.templates.get("hamh-qa2-control")!.toJSON().Resources as Record<string, Resource>;
    const stages = Object.values(control).filter((r) => r.Type === "AWS::ApiGateway::Stage").map((r) => r.Properties!.StageName);
    expect(stages.length).toBeGreaterThan(0);
    expect(new Set(stages)).toEqual(new Set(["qa2"]));
    const tagged = Object.values(control).filter((r) => Array.isArray(r.Properties?.Tags)).map((r) =>
      Object.fromEntries((r.Properties!.Tags as Array<{ Key: string; Value: string }>).map((t) => [t.Key, t.Value])).stage);
    expect(tagged.length).toBeGreaterThan(0);
    expect(new Set(tagged)).toEqual(new Set(["qa2"]));
  });
});
