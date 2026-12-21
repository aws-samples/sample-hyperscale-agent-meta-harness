import { describe, expect, test } from "vitest";
import { ACCOUNT, REGION, resolveUtilityModel, resolveUtilityPurposes, type ResolvedUtilityModel, type UtilityCatalogSource, UTILITY_PURPOSE_WORDS } from "../lib/config.ts";
import { synth, phase2Images } from "./helpers.ts";

// Issue 569: the purpose word tag-synonyms joins the words the infra knows. Unset HAMH_UTILITY_PURPOSES
// means every purpose the catalog row holds a smoke record for, so the synonyms turn on where the record exists; the committed row holds
// none yet, so the default list does not change. The run-session role's TagSynonyms statement adds BatchGetItem for the synonym lookup
// (PutItem is already granted by HarnessTable); its conditions name the owner partitions and the synonym attributes and confine no
// attribute; no Query.
type Stmt = Record<string, any>;

const HAIKU = "us.anthropic.claude-haiku-5-5";
const TABLE = `arn:aws:dynamodb:${REGION}:${ACCOUNT}:table/hamh-direct-harness`;
const tagsPurpose = { smokeRecordId: `s6:${HAIKU}:us-east-1:converse+u2:2026-10-21/smoke-utility-tags-${HAIKU}.json`, smokedAt: "2026-10-21T18:03:57Z" };
const synPurpose = { smokeRecordId: `s6:${HAIKU}:us-east-1:converse+u5:2026-12-18/smoke-utility-tag-synonyms-${HAIKU}.json`, smokedAt: "2026-12-18T00:00:00Z" };
const row = (purposes: Record<string, unknown>): Record<string, unknown> => ({
  id: HAIKU, name: "Claude Haiku 5.5", vendor: "anthropic", alias: "haiku", baseModelId: "anthropic.claude-haiku-5-5", protocol: "converse", region: "us-east-1",
  additionalModelRequestFields: { thinking: { type: "disabled" } },
  smokeRecordId: `s6:${HAIKU}:us-east-1:converse+u1:2026-10-20/smoke-utility-${HAIKU}.json`, smokedAt: "2026-10-20T18:03:30Z",
  purposes,
});
const source = (purposes: Record<string, unknown>): UtilityCatalogSource => ({
  catalog: { schemaVersion: 1, default: "haiku", models: [row(purposes)] }, hasRecord: () => true,
});
const modelOf = (src: UtilityCatalogSource): ResolvedUtilityModel => resolveUtilityModel("haiku", REGION, src);

const actions = (s: Stmt): string[] => (Array.isArray(s.Action) ? s.Action : [s.Action]);
const policyOf = (t: { toJSON(): any }, roleName: string): Stmt[] => {
  const role = Object.values(t.toJSON().Resources as Record<string, any>).find((r) => r.Type === "AWS::IAM::Role" && r.Properties.RoleName === roleName);
  expect(role, roleName).toBeDefined();
  return role.Properties.Policies.flatMap((p: any) => p.PolicyDocument.Statement);
};

describe("i569 the word tag-synonyms", () => {
  test("i569 the word is the fourth purpose the infra knows", () => {
    expect([...UTILITY_PURPOSE_WORDS]).toEqual(["run-name", "run-tags", "prompt-help", "tag-synonyms"]);
  });

  test("i569 unset purposes take the word only where the row holds its record", () => {
    const without = source({ "run-tags": tagsPurpose });
    expect(resolveUtilityPurposes(undefined, modelOf(without), without)).toEqual({ value: "run-name,run-tags", purposes: ["run-name", "run-tags"] });
    expect(() => resolveUtilityPurposes("run-name,tag-synonyms", modelOf(without), without)).toThrow(/HAMH_UTILITY_PURPOSES.*tag-synonyms.*smoke record/);
    const withRecord = source({ "run-tags": tagsPurpose, "tag-synonyms": synPurpose });
    expect(resolveUtilityPurposes(undefined, modelOf(withRecord), withRecord))
      .toEqual({ value: "run-name,run-tags,tag-synonyms", purposes: ["run-name", "run-tags", "tag-synonyms"] });
    // Listing the purposes without the word stops new synonyms (the route still serves the stored ones).
    expect(resolveUtilityPurposes("run-name,run-tags", modelOf(withRecord), withRecord).value).toBe("run-name,run-tags");
    expect(resolveUtilityPurposes(" Tag-Synonyms , run-name", modelOf(withRecord), withRecord).value).toBe("run-name,tag-synonyms");
    // The committed catalog holds no record of the purpose yet: the default list is the three purposes, as before.
    expect(resolveUtilityPurposes(undefined, resolveUtilityModel(undefined, REGION)).value).toBe("run-name,run-tags,prompt-help");
  });
});

describe("i569 the run-session role", () => {
  const orch = synth("direct", phase2Images("direct")).templates.get("hamh-direct-orchestration")!;
  const statements = policyOf(orch, "hamh-direct-run-session");

  test("i569 TagSynonyms reads and writes the synonym items of the owner partitions and nothing else", () => {
    const s = statements.find((x) => x.Sid === "TagSynonyms");
    expect(s, "the statement").toBeDefined();
    expect(s!.Effect).toBe("Allow");
    expect(actions(s!)).toEqual(["dynamodb:BatchGetItem", "dynamodb:PutItem"]);
    expect(s!.Resource).toBe(TABLE);
    expect(s!.Condition).toEqual({
      "ForAllValues:StringLike": { "dynamodb:LeadingKeys": ["OWNER#*"] },
      "ForAllValues:StringEquals": { "dynamodb:Attributes": ["PK", "SK", "tag", "syn", "synAt", "synModel", "synVer"] },
    });
    // The one statement of the role that names BatchGetItem, and no Query beside the four the role already had.
    expect(statements.filter((x) => actions(x).includes("dynamodb:BatchGetItem")).map((x) => x.Sid)).toEqual(["TagSynonyms"]);
    expect(actions(s!)).not.toContain("dynamodb:Query");
  });

  test("i569 the statement follows the utility model: off, the role has none", () => {
    const off = synth("direct", { ...phase2Images("direct"), utilityModel: "off" }).templates.get("hamh-direct-orchestration")!;
    expect(policyOf(off, "hamh-direct-run-session").map((x) => x.Sid)).not.toContain("TagSynonyms");
  });
});

describe("i569 the purpose list reaches run-session only", () => {
  // The route `GET /v1/tags/synonyms` serves the stored items: control-api gets no purpose setting, so a list without the word stops new
  // fills in run-session and the stored synonyms stay readable.
  const s = synth("direct", phase2Images("direct"));
  const envOf = (stack: string, name: string): Record<string, unknown> => {
    const fn = Object.values(s.templates.get(stack)!.toJSON().Resources as Record<string, any>)
      .find((r) => r.Type === "AWS::Lambda::Function" && r.Properties.FunctionName === name);
    expect(fn, name).toBeDefined();
    return fn.Properties.Environment?.Variables ?? {};
  };

  test("i569 the control-api function holds no purpose setting and run-session does", () => {
    expect(Object.keys(envOf("hamh-direct-control", "hamh-direct-control-api"))).not.toContain("UTILITY_PURPOSES");
    expect(Object.keys(envOf("hamh-direct-orchestration", "hamh-direct-run-session"))).toContain("UTILITY_PURPOSES");
  });
});
