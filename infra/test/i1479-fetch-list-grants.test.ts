import { describe, expect, test } from "vitest";
import { ACCOUNT } from "../lib/config.ts";
import { phase2Images, resourcesOf, synth } from "./helpers.ts";

// Issue 1479: the branches of a run's `fetchBranches` leave the run machine's state. run-session's `prepare` writes them as the one object
// runs/<run>/input/fetch-branches.json and the repo-gateway's stage step reads it. Two grants, each on that one key shape only: the run-session
// role may put it, the repo-gateway role may get it. Neither grant names a wider pattern, and the repo-gateway still may not read a run's
// stored request (runs/<run>/input/request.json), which is no delivery input. The data key through S3 is the roles' existing statement.

const { templates } = synth("direct", phase2Images("direct"));
const BUCKET = `arn:aws:s3:::hamh-direct-harness-${ACCOUNT}`;
const LIST_KEY = `${BUCKET}/runs/*/input/fetch-branches.json`;
const RUN = "01K6A0000000000000000000S7";

type Stmt = Record<string, any>;
const list = (v: unknown): any[] => (Array.isArray(v) ? v : [v]);

/** Every statement of the role: its inline policies and the managed policies the stack attaches to it alone. */
function roleStatements(stack: string, roleName: string): Stmt[] {
  const t = templates.get(stack)!;
  const entry = Object.entries(resourcesOf(t, "AWS::IAM::Role")).find(([, r]) => (r.Properties as Stmt).RoleName === roleName);
  expect(entry, roleName).toBeDefined();
  const [id, role] = entry!;
  const inline = ((role.Properties as Stmt).Policies ?? []).flatMap((p: Stmt) => p.PolicyDocument.Statement) as Stmt[];
  const managed = Object.values(resourcesOf(t, "AWS::IAM::ManagedPolicy")).map((r) => r.Properties as Stmt)
    .filter((p) => JSON.stringify(p.Roles) === JSON.stringify([{ Ref: id }])).flatMap((p) => p.PolicyDocument.Statement as Stmt[]);
  return [...inline, ...managed];
}

/** IAM's wildcard match of a pattern against a concrete string (`*` spans anything, `?` one character). */
function iamMatch(pattern: string, value: string): boolean {
  const re = new RegExp(`^${pattern.replace(/[.+^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*").replace(/\?/g, ".")}$`);
  return re.test(value);
}

/** Whether an unconditioned Allow of the statements grants `action` on `arn`, with no Deny of it. */
function allows(stmts: Stmt[], action: string, arn: string): boolean {
  const hits = (s: Stmt) => list(s.Action).some((a) => iamMatch(a, action)) && list(s.Resource).some((r) => typeof r === "string" && iamMatch(r, arn));
  return stmts.some((s) => s.Effect === "Allow" && s.Condition === undefined && hits(s)) && !stmts.some((s) => s.Effect === "Deny" && hits(s));
}

/** The statements that name the list key. */
const naming = (stmts: Stmt[]) => stmts.filter((s) => list(s.Resource).includes(LIST_KEY));

describe("issue 1479: the grants of the fetch-branch list object", () => {
  const gateway = roleStatements("hamh-direct-delivery", "hamh-direct-repo-gateway");
  const runSession = roleStatements("hamh-direct-orchestration", "hamh-direct-run-session");

  test("the repo-gateway may get the list object of a run, in one statement on that key only", () => {
    expect(allows(gateway, "s3:GetObject", `${BUCKET}/runs/${RUN}/input/fetch-branches.json`)).toBe(true);
    const st = naming(gateway);
    expect(st).toHaveLength(1);
    expect(list(st[0].Action)).toEqual(["s3:GetObject"]);
    expect(list(st[0].Resource)).toEqual([LIST_KEY]);
    expect(st[0].Condition).toBeUndefined();
  });

  test("the repo-gateway still may not read a run's stored request, nor another object beside the list", () => {
    expect(allows(gateway, "s3:GetObject", `${BUCKET}/runs/${RUN}/input/request.json`)).toBe(false);
    expect(allows(gateway, "s3:GetObject", `${BUCKET}/runs/${RUN}/input/fetch-branches.json.bak`)).toBe(false);
    expect(allows(gateway, "s3:GetObject", `${BUCKET}/runs/${RUN}/input/upload/fetch-branches.json`)).toBe(false);
    // The gateway writes no list object: run-session does.
    expect(allows(gateway, "s3:PutObject", `${BUCKET}/runs/${RUN}/input/fetch-branches.json`)).toBe(false);
  });

  test("run-session may put the list object of a run, in one statement on that key only", () => {
    expect(allows(runSession, "s3:PutObject", `${BUCKET}/runs/${RUN}/input/fetch-branches.json`)).toBe(true);
    const st = naming(runSession);
    expect(st).toHaveLength(1);
    expect(list(st[0].Action)).toEqual(["s3:PutObject"]);
    expect(list(st[0].Resource)).toEqual([LIST_KEY]);
    expect(st[0].Condition).toBeUndefined();
    // No other key under the run's input becomes writable.
    expect(allows(runSession, "s3:PutObject", `${BUCKET}/runs/${RUN}/input/fetch/0.bundle`)).toBe(false);
    expect(allows(runSession, "s3:PutObject", `${BUCKET}/runs/${RUN}/input/repo.bundle`)).toBe(false);
  });

  test("neither new statement names a wider pattern than the one key", () => {
    for (const s of [...naming(gateway), ...naming(runSession)]) {
      for (const r of list(s.Resource)) {
        expect(r).toBe(LIST_KEY);
      }
    }
    // No other S3 grant of either role reaches the key: the one statement above is the only way to it.
    const wide = (stmts: Stmt[]) => stmts.filter((s) => s.Effect === "Allow"
      && list(s.Action).some((a) => typeof a === "string" && a.startsWith("s3:"))
      && list(s.Resource).some((r) => typeof r === "string" && r !== LIST_KEY && iamMatch(r, `${BUCKET}/runs/${RUN}/input/fetch-branches.json`)));
    expect(wide(gateway)).toEqual([]);
    expect(wide(runSession)).toEqual([]);
  });
});
