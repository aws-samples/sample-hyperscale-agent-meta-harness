// Issue 969: where a deployed stage shows each stage setting that no settings record keeps (HAMH_SLICE_DEADLINE_S, HAMH_TEST_STORAGE_REFUSAL).
//
// `./setup.sh --status`, `--doctor` and `--update` read whether the stage runs such a setting from its deployed templates (scripts/setup/preflight.sh
// `pf_unkept_read`): the resource and the one property of the table test/fixtures/unkept-settings.json. This test holds that table to the templates this app
// synthesizes: the resource has the logical id and type the table names, and the property holds the table's value with the setting on and is absent without it.
// The stand-in AWS of setup's tests serves the same table (scripts/tests/setup_fake_aws.py), so a rename here fails this test before setup reads a template that
// misses. The real reader of setup runs here on the synthesized templates and answers on, off, and unknown (never off) for a template without the resource.
// A synthesis shows what a template would hold, not what a deployed stage holds.
import { spawnSync } from "node:child_process";
import { mkdtempSync, readFileSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { describe, expect, test, vi } from "vitest";
import { withCdkJsonContext } from "./helpers.ts";
import { THREE_ACCOUNTS as DOC, withEnv, writeAccountsFile } from "./accounts-three.ts";

interface Row { on: string; stack: string; resource: string; type: string; path: string[]; value: string; word: string }
const TABLE: Record<string, Row> = JSON.parse(readFileSync(new URL("./fixtures/unkept-settings.json", import.meta.url), "utf8")).settings;
const REGISTRY = readFileSync(new URL("../../scripts/lib/stage-settings.tsv", import.meta.url), "utf8");
const ENTRY = DOC.accounts[1];
const FILE = writeAccountsFile({ ...DOC, accounts: [{ ...ENTRY, role: "active" }] });

/** The templates of the stage, synthesized with `env` (HAMH_<NAME> words) and the options a deploy hands the app for them. */
function templates(env: Record<string, string | undefined>): Promise<Record<string, any>> {
  return withEnv({ HAMH_ACCOUNTS_FILE: FILE, HAMH_AWS_PROFILE: ENTRY.profile, HAMH_KEEP_TAG: undefined, HAMH_NO_DEPRECATION_NOTICES: "1", HAMH_STAGE_KIND: "test",
    HAMH_SLICE_DEADLINE_S: undefined, ...env }, async () => {
    vi.resetModules();
    const { buildApp } = await import("../lib/app.ts");
    const { Template } = await import("aws-cdk-lib/assertions");
    const image = (repo: string) => `${ENTRY.account}.dkr.ecr.${ENTRY.region}.amazonaws.com/hamh-direct-${repo}@sha256:${"a".repeat(64)}`;
    const switchWord = env.HAMH_TEST_STORAGE_REFUSAL;
    const app = withCdkJsonContext(() => buildApp({
      stage: "direct", workerImage: image("worker-python"), deliveryImage: image("delivery"), ...(switchWord === undefined ? {} : { testStorageRefusal: switchWord }),
    }));
    const out: Record<string, any> = {};
    for (const s of app.node.children.filter((c) => "templateOptions" in c) as any[]) out[s.stackName] = Template.fromStack(s).toJSON();
    return out;
  });
}

const at = (node: any, path: string[]) => path.reduce((n, k) => (n === undefined || n === null ? undefined : n[k]), node);

/** The rows of setup's reader, PF_UNKEPT_READERS of scripts/setup/preflight.sh: NAME|STACK|RESOURCE|TYPE|PATH|WORD|ON. */
function readerRows(): string[][] {
  const text = readFileSync(new URL("../../scripts/setup/preflight.sh", import.meta.url), "utf8");
  const m = /^PF_UNKEPT_READERS="([^"]*)"$/m.exec(text);
  expect(m, "PF_UNKEPT_READERS of scripts/setup/preflight.sh").not.toBeNull();
  return m![1].split("\n").filter((l) => l.trim() !== "").map((l) => l.split("|"));
}

/** What the real reader of setup (`pf_unkept_read` of scripts/setup/preflight.sh, run with bash) finds on these templates: `on=<value>`, `off` or `unknown` for
 * each row. The shell's `awsx` is replaced by a function that answers each get-template call from the template of its stack with what the AWS CLI's --query
 * gives, and that refuses any other query than the one the row sends. */
function shellAnswers(stacks: Record<string, any>): Record<string, string> {
  const dir = mkdtempSync(join(tmpdir(), "unkept-"));
  for (const [i, [, stack, resource, , path]] of readerRows().entries()) {
    const r = stacks[`hamh-direct-${stack}`]?.Resources?.[resource];
    const answer = r === undefined ? null : [r.Type ?? null, at(r.Properties, path.split(".")) ?? null];
    writeFileSync(join(dir, `${i}.query`), `TemplateBody.Resources.${resource}.[Type, Properties.${path}]`);
    writeFileSync(join(dir, `${i}.stack`), `hamh-direct-${stack}`);
    writeFileSync(join(dir, `${i}.json`), JSON.stringify(answer));
  }
  const script = [
    'for f in lib json client preflight; do . "$1/$f.sh"; done',
    'awsx() {',
    '  local s="" q="" f',
    '  while [ $# -gt 0 ]; do case $1 in --stack-name) s=$2; shift ;; --query) q=$2; shift ;; esac; shift; done',
    '  for f in "$ANSWERS"/*.query; do',
    '    if [ "$(cat "$f")" = "$q" ] && [ "$(cat "${f%.query}.stack")" = "$s" ]; then cat "${f%.query}.json"; return 0; fi',
    '  done',
    '  echo "unexpected call: $s $q" >&2; return 2',
    '}',
    'STAGE=direct',
    'STAGE_STACKS=$(printf "hamh-direct-orchestration\\tUPDATE_COMPLETE\\nhamh-direct-runtimes\\tUPDATE_COMPLETE\\n")',
    'pf_unkept_read',
    'printf "%s" "$PF_UNKEPT"',
  ].join("\n");
  const setup = new URL("../../scripts/setup/", import.meta.url).pathname;
  const p = spawnSync("bash", ["-c", script, "reader", setup], { encoding: "utf8", env: { ...process.env, ANSWERS: dir } });
  expect(p.status, p.stderr).toBe(0);
  expect(p.stderr, "the reader sends only the queries of its rows").toBe("");
  const out: Record<string, string> = {};
  for (const line of p.stdout.split("\n").filter((l) => l !== "")) {
    const [name, state, value] = line.split("|");
    out[name] = state === "on" ? `on=${value}` : state;
  }
  return out;
}

describe("issue 969 the stage settings that no record keeps", () => {
  test("the table names every row of the registry with KEPT no, and no other", () => {
    const unkept = REGISTRY.split("\n").filter((l) => /^[A-Z][A-Z0-9_]*\|no\|/.test(l)).map((l) => l.split("|")[0]);
    expect(Object.keys(TABLE).sort()).toEqual(unkept.sort());
  });

  for (const [name, row] of Object.entries(TABLE)) {
    test(`${name}: the deployed template shows it at the place setup reads, and only while it is on`, async () => {
      const on = await templates({ [name]: row.on });
      const off = await templates({});
      for (const [label, t] of [["on", on], ["off", off]] as const) {
        const resource = t[`hamh-direct-${row.stack}`]?.Resources?.[row.resource];
        expect(resource?.Type, `${label}: the resource ${row.resource} of hamh-direct-${row.stack}`).toBe(row.type);
      }
      expect(at(on[`hamh-direct-${row.stack}`].Resources[row.resource].Properties, row.path)).toBe(row.value);
      expect(at(off[`hamh-direct-${row.stack}`].Resources[row.resource].Properties, row.path)).toBeUndefined();
      // setup's own reader, fed the synthesized templates: on with the setting, off without it, unknown for a template without the resource
      const word = row.word === "value" ? row.on : row.word;
      expect(shellAnswers(on)[name]).toBe(`on=${word}`);
      expect(shellAnswers(off)[name]).toBe("off");
      expect(shellAnswers({ ...on, [`hamh-direct-${row.stack}`]: { Resources: {} } })[name]).toBe("unknown");
    });
  }

  test("setup's reader has one row for each setting of the table, and no other", () => {
    expect(readerRows().map((r) => r[0]).sort()).toEqual(Object.keys(TABLE).sort());
  });
});
