// Issue 1361: the operator's list of every run of the stage (`GET /v1/admin/runs`) reads one page of index GSI1 with a Scan. The grant is
// that action alone, on that index alone: GSI1 holds only Run items (only they carry ownerPrincipalArn), which the role already reads one
// by one with GetItem, so the role gains no new data. No statement grants Scan on the table itself or on any other index.
import { describe, expect, test } from "vitest";
import { resourcesOf, template } from "./helpers.ts";
import { ACCOUNT, REGION } from "../lib/config.ts";

describe("issue 1361: the operator's run list scans GSI1 only", () => {
  const t = template("direct", "control");
  const role = Object.values(resourcesOf(t, "AWS::IAM::Role")).map((r) => r.Properties as any)
    .find((r) => r.RoleName === "hamh-direct-control-api");
  const stmts: any[] = role.Policies.flatMap((p: any) => p.PolicyDocument.Statement);
  const table = `arn:aws:dynamodb:${REGION}:${ACCOUNT}:table/hamh-direct-harness`;

  test("i1361_operator_run_list_is_dynamodb_scan_on_index_gsi1_only", () => {
    expect(stmts.find((x) => x.Sid === "OperatorRunList")).toEqual({
      Sid: "OperatorRunList", Effect: "Allow", Action: ["dynamodb:Scan"], Resource: `${table}/index/GSI1`,
    });
  });

  test("i1361_no_statement_grants_scan_on_the_table_or_another_index", () => {
    const scans = stmts.filter((x) => [x.Action].flat().some((a: string) => a === "dynamodb:Scan" || a === "dynamodb:*" || a === "*"));
    expect(scans.map((x) => x.Sid)).toEqual(["OperatorRunList"]);
    expect([scans[0].Resource].flat()).toEqual([`${table}/index/GSI1`]);
    for (const x of stmts) for (const a of [x.Action].flat()) expect(a, x.Sid).not.toMatch(/^dynamodb:Scan\*|^dynamodb:\*$/);
  });
});
