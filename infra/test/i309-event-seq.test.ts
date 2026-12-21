// Issue 309: the store gives every event a per-shard sequence at the one append point. worker-api now appends with TransactWriteItems,
// whose puts IAM authorizes as dynamodb:PutItem: it gains PutItem on the event partitions only (LeadingKeys EVT#*), and keeps
// BatchWriteItem for this release (a worker-api of the earlier release writes events with it until the deploy replaces it).
// control-api updates the shard head (#HEAD in EVT#<run>#00) inside its transactions: a statement of its own, UpdateItem on EVT#* only.
// The run-session role already holds UpdateItem on the table and Query on EVT#*, which the head and its initialization need.
import { describe, expect, test } from "vitest";
import { phase2Images, resourcesOf, synth, template } from "./helpers.ts";
import { ACCOUNT, REGION } from "../lib/config.ts";

type Stmt = Record<string, any>;
const actions = (s: Stmt): string[] => (Array.isArray(s.Action) ? s.Action : [s.Action]);
const TABLE = `arn:aws:dynamodb:${REGION}:${ACCOUNT}:table/hamh-direct-harness`;
const EVENTS_ONLY = { "ForAllValues:StringLike": { "dynamodb:LeadingKeys": ["EVT#*"] } };

const statementsOf = (t: { toJSON(): any }, roleName: string): Stmt[] => {
  const role = Object.values(resourcesOf(t as any, "AWS::IAM::Role")).map((r) => r.Properties as any).find((r) => r.RoleName === roleName);
  expect(role, roleName).toBeDefined();
  return role.Policies.flatMap((p: any) => p.PolicyDocument.Statement);
};

describe("i309: the event append point's grants", () => {
  const control = template("direct", "control");

  test("i309: worker-api holds PutItem on the event partitions only, beside its table actions", () => {
    const stmts = statementsOf(control, "hamh-direct-worker-api");
    const puts = stmts.filter((s) => actions(s).includes("dynamodb:PutItem"));
    expect(puts).toHaveLength(1);
    const p = puts[0];
    expect(p.Sid).toBe("EventAppend");
    expect(p.Effect).toBe("Allow");
    expect(actions(p)).toEqual(["dynamodb:PutItem"]);
    expect(p.Resource).toBe(TABLE);
    expect(p.Condition).toEqual(EVENTS_ONLY);
    // The table-wide statement keeps its four actions; BatchWriteItem stays for this release.
    const table = stmts.find((s) => s.Sid === "HarnessTable")!;
    expect(actions(table).sort()).toEqual(["dynamodb:BatchWriteItem", "dynamodb:GetItem", "dynamodb:Query", "dynamodb:UpdateItem"]);
  });

  test("i309: control-api updates the event partitions with a statement of its own, and its HarnessTable keeps three actions", () => {
    const stmts = statementsOf(control, "hamh-direct-control-api");
    const head = stmts.find((s) => s.Sid === "EventHead");
    expect(head, "EventHead").toBeDefined();
    expect(head!.Effect).toBe("Allow");
    expect(actions(head!)).toEqual(["dynamodb:UpdateItem"]);
    expect(head!.Resource).toBe(TABLE);
    expect(head!.Condition).toEqual(EVENTS_ONLY);
    const table = stmts.find((s) => s.Sid === "HarnessTable")!;
    expect(actions(table).sort()).toEqual(["dynamodb:GetItem", "dynamodb:PutItem", "dynamodb:Query"]);
  });

  test("i309: the run-session role needs nothing new: UpdateItem on the table and Query on the event partitions", () => {
    const { templates } = synth("direct", phase2Images("direct"));
    const stmts = statementsOf(templates.get("hamh-direct-orchestration")!, "hamh-direct-run-session");
    const table = stmts.find((s) => s.Sid === "HarnessTable")!;
    expect(actions(table).sort()).toEqual(["dynamodb:GetItem", "dynamodb:PutItem", "dynamodb:UpdateItem"]);
    const q = stmts.find((s) => s.Sid === "RunCreatedEvent")!;
    expect(actions(q)).toEqual(["dynamodb:Query"]);
    expect(q.Condition).toEqual(EVENTS_ONLY);
  });
});
