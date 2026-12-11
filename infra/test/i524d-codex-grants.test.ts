import { describe, expect, test } from "vitest";
import { resourcesOf, template } from "./helpers.ts";
import { ACCOUNT, INFERENCE_REGIONS } from "../lib/config.ts";
import { ALLOWED_EGRESS_DOMAINS, egressDomains } from "../lib/stacks/network.ts";

// Issue 524 (Codex as an engine), lane 4: the runtime-route grant and the egress guard.
// Bedrock's Responses API on the `bedrock-runtime` route authorizes bedrock:InvokeModel on the inference target and on the account's default
// project. The worker session role's invoke ceiling names that one project in each inference Region, and no other project.
type Stmt = { Sid?: string; Effect: string; Action?: string | string[]; NotAction?: unknown; Resource?: unknown };
const actions = (s: Stmt) => (Array.isArray(s.Action) ? s.Action : s.Action ? [s.Action] : []);
// A resource may be a CloudFormation intrinsic (the data key's Fn::GetAtt): only literal ARNs are judged here.
const resources = (s: Stmt): string[] =>
  (Array.isArray(s.Resource) ? s.Resource : s.Resource !== undefined ? [s.Resource] : []).filter((r): r is string => typeof r === "string");

function workerSessionStatements(): Stmt[] {
  const t = template("direct", "security");
  const found = Object.values(resourcesOf(t, "AWS::IAM::Role"))
    .filter((r) => JSON.stringify(r.Properties?.RoleName).includes("hamh-direct-harness-worker-session"));
  expect(found).toHaveLength(1);
  return ((found[0].Properties as any).Policies ?? []).flatMap((p: any) => p.PolicyDocument.Statement);
}

describe("issue 524: the worker session role reaches the default project of the runtime route", () => {
  const stmts = workerSessionStatements();
  const allows = stmts.filter((s) => s.Effect === "Allow");
  const projectArns = allows.flatMap(resources).filter((r) => r.includes(":project/"));

  test("bedrock:InvokeModel is allowed on project/default in every inference Region", () => {
    for (const r of INFERENCE_REGIONS) {
      const arn = `arn:aws:bedrock:${r}:${ACCOUNT}:project/default`;
      const holders = allows.filter((s) => resources(s).includes(arn));
      expect(holders.length, arn).toBeGreaterThan(0);
      for (const s of holders) expect(actions(s), arn).toContain("bedrock:InvokeModel");
    }
  });

  test("the project resources are exactly the default project of each inference Region: no wildcard, no other project, Region or account", () => {
    const expected = INFERENCE_REGIONS.map((r) => `arn:aws:bedrock:${r}:${ACCOUNT}:project/default`);
    expect([...new Set(projectArns)].sort()).toEqual([...expected].sort());
    for (const r of projectArns) {
      expect(r, r).not.toMatch(/[*?]|\$\{/);
      expect(r, r).not.toMatch(/:project\/\*/);
    }
    expect(allows.flatMap(resources).filter((r) => r === "*" || /^arn:aws:bedrock:[^:]*:[^:]*:\*$/.test(r))
      .filter((r) => allows.some((s) => resources(s).includes(r) && actions(s).some((a) => a.startsWith("bedrock:")))))
      .toEqual([]);
  });

  test("the statements that name the project allow invoke actions only, and no stored-response action", () => {
    const holders = allows.filter((s) => resources(s).some((r) => r.includes(":project/")));
    expect(holders.length).toBeGreaterThan(0);
    for (const s of holders) {
      expect(s.NotAction, s.Sid).toBeUndefined();
      for (const a of actions(s)) expect(["bedrock:InvokeModel", "bedrock:InvokeModelWithResponseStream"], `${s.Sid}: ${a}`).toContain(a);
    }
    for (const s of allows) {
      for (const a of actions(s)) expect(a, s.Sid).not.toMatch(/^bedrock:(GetInvoke|CancelInvoke|DeleteInvoke|\*)$/);
    }
  });
});

describe("issue 524 guard: the egress allowlist names no OpenAI or ChatGPT host", () => {
  const banned = /(^|\.)(openai\.com|chatgpt\.com|oaistatic\.com)$/i;

  test("the allowlist of the selected account and of every inference Region as home holds none of them", () => {
    const lists = [ALLOWED_EGRESS_DOMAINS, ...INFERENCE_REGIONS.map((r) => egressDomains(r))];
    for (const list of lists) {
      expect(list.length).toBeGreaterThan(0);
      for (const host of list) expect(host, host).not.toMatch(banned);
      for (const host of list) expect(host, host).not.toMatch(/openai|chatgpt|oaistatic/i);
    }
  });

  test("the firewall rule group the network stack synthesizes holds none of them", () => {
    const net = template("direct", "network");
    const groups = Object.values(resourcesOf(net, "AWS::NetworkFirewall::RuleGroup")) as any[];
    expect(groups.length).toBeGreaterThan(0);
    for (const g of groups) {
      const targets: string[] = g.Properties?.RuleGroup?.RulesSource?.RulesSourceList?.Targets ?? [];
      for (const host of targets) expect(host, host).not.toMatch(/openai|chatgpt|oaistatic/i);
    }
    expect(JSON.stringify(net.toJSON())).not.toMatch(/openai\.com|chatgpt\.com|oaistatic\.com/i);
  });
});
