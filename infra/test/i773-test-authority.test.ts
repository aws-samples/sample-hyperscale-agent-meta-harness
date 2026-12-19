// Issue 773 part A: the optional `testAuthority` of an accounts.json entry, `{"level": "builders", "account": "<12 digits>", "region": "<Region>"}`, which
// lets an operator's run ask for the stage's test-account access. It is accepted only on an entry of role `test` with the entry's own account and Region, and
// the CDK app resolves it only for a stage whose stated kind is `test`. With it, the control-api function carries
// TEST_ACCOUNT_AUTHORITY=builders and no other byte of any template of the stage changes; without it, no template names the variable. The words are one table,
// test/fixtures/test-authority.json, which scripts/tests/test_i773_test_authority.py runs through scripts/lib/aws_target.py.
import { readFileSync } from "node:fs";
import { describe, expect, test, vi } from "vitest";
import { withCdkJsonContext } from "./helpers.ts";
import { THREE_ACCOUNTS as DOC, withEnv, writeAccountsFile } from "./accounts-three.ts";

const TABLE = JSON.parse(readFileSync(new URL("./fixtures/test-authority.json", import.meta.url), "utf8"));
const ENTRY = DOC.accounts[2];
// Another account and another Region, built at run time so this file names no account of its own.
const OTHER_ACCOUNT = ["4444", "5555", "6666"].join("");
const OTHER_REGION = "eu-west-1";
const VAR = "TEST_ACCOUNT_AUTHORITY";

/** A table value with the symbols `entry` and `other` replaced by the entry's own account or Region, or by another one. */
function fill(v: unknown): any {
  if (v === null || typeof v !== "object" || Array.isArray(v)) return v;
  const o = { ...(v as Record<string, unknown>) };
  if (o.account === "entry") o.account = ENTRY.account;
  if (o.account === "other") o.account = OTHER_ACCOUNT;
  if (o.region === "entry") o.region = ENTRY.region;
  if (o.region === "other") o.region = OTHER_REGION;
  return o;
}

const GOOD = () => fill(TABLE.accept[0].testAuthority);
const escape = (s: string) => s.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");

/** The accounts file with the test entry of role `role` carrying `authority` (undefined: no key), an active entry beside it when the role is not active. */
function file(authority: unknown, role: "test" | "active" | "history" = "test"): string {
  const entry: Record<string, unknown> = { ...ENTRY, role, ...(authority === undefined ? {} : { testAuthority: authority }) };
  const accounts = role === "active" ? [entry] : [DOC.accounts[1], entry];
  return writeAccountsFile({ ...DOC, accounts });
}

/** The nine templates of a stage of the test entry in `path`, with `kind` as HAMH_STAGE_KIND (undefined: not set), each as its JSON text by stack name. */
function synth(path: string, kind?: string): Promise<Record<string, string>> {
  return withEnv({ HAMH_ACCOUNTS_FILE: path, HAMH_AWS_PROFILE: ENTRY.profile, HAMH_KEEP_TAG: undefined, HAMH_STAGE_KIND: kind, HAMH_NO_DEPRECATION_NOTICES: "1" }, async () => {
    vi.resetModules();
    const { buildApp } = await import("../lib/app.ts");
    const { Template } = await import("aws-cdk-lib/assertions");
    const image = (repo: string) => `${ENTRY.account}.dkr.ecr.${ENTRY.region}.amazonaws.com/hamh-direct-${repo}@sha256:${"a".repeat(64)}`;
    const app = withCdkJsonContext(() => buildApp({ stage: "direct", workerImage: image("worker-python"), deliveryImage: image("delivery") }));
    const stacks = app.node.children.filter((c) => "templateOptions" in c) as any[];
    return Object.fromEntries(stacks.map((s) => [s.stackName, JSON.stringify(Template.fromStack(s).toJSON())]));
  });
}

/** The environment variables of the control-api function in the control stack's template text. */
function controlApiEnv(template: string): Record<string, string> {
  const resources = JSON.parse(template).Resources as Record<string, any>;
  const fns = Object.values(resources).filter((r) => r.Type === "AWS::Lambda::Function" && /control-api$/.test(String(r.Properties?.FunctionName)));
  expect(fns.length).toBe(1);
  return fns[0].Properties.Environment.Variables;
}

describe("i773 the testAuthority key of an account entry", () => {
  test("i773_the_table_accepts_a_test_entry_with_its_own_account_and_Region", async () => {
    const { parseTestAuthority } = await import("../lib/test-authority.ts");
    expect(TABLE.accept.length).toBeGreaterThanOrEqual(1);
    for (const row of TABLE.accept) {
      const got = parseTestAuthority(fill(row.testAuthority), "accounts.json accounts[2]", { ...ENTRY, role: row.role });
      expect(got, row.why).toEqual({ level: "builders", account: ENTRY.account, region: ENTRY.region });
    }
  });

  test("i773_every_refused_value_is_refused_with_the_reason_of_the_table_and_the_place_in_the_file", async () => {
    const { parseTestAuthority } = await import("../lib/test-authority.ts");
    expect(TABLE.refuse.length).toBeGreaterThanOrEqual(10);
    for (const row of TABLE.refuse) {
      expect(() => parseTestAuthority(fill(row.testAuthority), "accounts.json accounts[2]", { ...ENTRY, role: row.role }), row.why).toThrow(
        new RegExp(`^accounts\\.json accounts\\[2\\]: ${escape(row.reason)}`));
    }
  });

  test("i773_a_value_that_is_no_object_is_refused_with_the_whole_sentence_of_the_table_and_no_refusal_holds_an_angle_bracket", async () => {
    const { parseTestAuthority } = await import("../lib/test-authority.ts");
    // The security scan reads a template string with angle brackets as markup; the sentence shows the key's form in words instead.
    expect(TABLE.wholeRefusal).not.toMatch(/[<>]/);
    for (const raw of ["builders", ["builders"], null, 7]) {
      expect(() => parseTestAuthority(raw, "accounts.json accounts[2]", { ...ENTRY, role: "test" }), JSON.stringify(raw)).toThrow(
        new RegExp(`^accounts\\.json accounts\\[2\\]: ${escape(TABLE.wholeRefusal)}$`));
    }
    for (const row of TABLE.refuse) {
      let message = "";
      try {
        parseTestAuthority(fill(row.testAuthority), "accounts.json accounts[2]", { ...ENTRY, role: row.role });
      } catch (e) {
        message = (e as Error).message;
      }
      expect(message, row.why).not.toBe("");
      expect(message.replace("accounts[2]", ""), row.why).not.toMatch(/[<>]/);
    }
  });

  test("i773_the_app_reads_the_key_of_the_entry_and_refuses_a_bad_one_with_the_place_in_the_file", async () => {
    const { selectTarget } = await import("../lib/config.ts");
    const doc = (authority: unknown, role: string) => ({ ...DOC, accounts: [DOC.accounts[1], { ...ENTRY, role, testAuthority: authority }] });
    const env = { HAMH_AWS_PROFILE: ENTRY.profile };
    expect(selectTarget(doc(GOOD(), "test"), env).testAuthority).toEqual(GOOD());
    expect("testAuthority" in selectTarget(DOC, env)).toBe(false);
    expect(() => selectTarget(doc(GOOD(), "history"), env)).toThrow(/^accounts\.json accounts\[1\]: testAuthority is for an entry of role test/);
    expect(() => selectTarget(doc({ ...GOOD(), account: OTHER_ACCOUNT }, "test"), env)).toThrow(/^accounts\.json accounts\[1\]: testAuthority\.account/);
  });

  test("i773_the_key_resolves_only_for_a_stage_whose_stated_kind_is_test", async () => {
    const { resolveTestAuthority } = await import("../lib/test-authority.ts");
    const target = { ...ENTRY, role: "test" as const, testAuthority: GOOD() };
    expect(resolveTestAuthority(target, "test")).toBe(true);
    // An entry without the key gives no authority, whatever kind is stated for its stage.
    const plain: Parameters<typeof resolveTestAuthority>[0] = { testAuthority: undefined };
    for (const stated of ["official", "test", undefined]) expect(resolveTestAuthority(plain, stated), String(stated)).toBe(false);
    expect(TABLE.synth.length).toBeGreaterThanOrEqual(2);
    for (const row of TABLE.synth) {
      expect(() => resolveTestAuthority(target, row.stated ?? undefined), row.why).toThrow(new RegExp(`^testAuthority ${escape(row.reason)}`));
    }
  });
});

describe("i773 the templates of a stage", () => {
  test("i773_without_the_key_no_template_names_the_variable", async () => {
    const plain = await synth(file(undefined), "test");
    expect(Object.keys(plain).length).toBe(9);
    for (const [name, text] of Object.entries(plain)) expect(text, name).not.toContain(VAR);
    expect(VAR in controlApiEnv(plain["hamh-direct-control"])).toBe(false);
  });

  test("i773_with_the_key_only_the_control_api_environment_differs_by_the_one_variable", async () => {
    const plain = await synth(file(undefined), "test");
    const granted = await synth(file(GOOD()), "test");
    expect(Object.keys(granted).sort()).toEqual(Object.keys(plain).sort());
    for (const name of Object.keys(plain)) {
      if (name !== "hamh-direct-control") expect(granted[name], name).toEqual(plain[name]);
    }
    const before = controlApiEnv(plain["hamh-direct-control"]);
    const { [VAR]: value, ...rest } = controlApiEnv(granted["hamh-direct-control"]);
    expect(value).toBe("builders");
    expect(rest).toEqual(before);
    // With the one variable taken out, the control stack's template is the one without the key, byte for byte.
    const strip = JSON.parse(granted["hamh-direct-control"]);
    for (const r of Object.values(strip.Resources) as any[]) {
      if (r.Properties?.Environment?.Variables?.[VAR] !== undefined) delete r.Properties.Environment.Variables[VAR];
    }
    expect(JSON.stringify(strip)).toEqual(plain["hamh-direct-control"]);
    expect(granted["hamh-direct-control"].split(VAR).length - 1).toBe(1);
  });

  test("i773_synthesis_throws_for_the_key_on_an_active_or_history_entry_another_account_or_Region_or_a_stage_not_stated_as_test", async () => {
    await expect(synth(file(GOOD(), "active"), "test")).rejects.toThrow(/testAuthority is for an entry of role test, and this entry's role is active/);
    await expect(synth(file(GOOD(), "history"), "test")).rejects.toThrow(/testAuthority is for an entry of role test, and this entry's role is history/);
    await expect(synth(file({ ...GOOD(), account: OTHER_ACCOUNT }), "test")).rejects.toThrow(/testAuthority\.account must be the entry's own account/);
    await expect(synth(file({ ...GOOD(), region: OTHER_REGION }), "test")).rejects.toThrow(/testAuthority\.region must be the entry's own Region/);
    await expect(synth(file(GOOD()), "official")).rejects.toThrow(/testAuthority is for a stage of the kind test, and the kind stated for this stage is official/);
    await expect(synth(file(GOOD()))).rejects.toThrow(/testAuthority is for a stage of the kind test, and the kind stated for this stage is none/);
  });
});
