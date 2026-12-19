// Issue 1396: the stage's controller roles. The optional `controllers` of an account-file entry lists IAM role ARNs of the entry's own account
// (`arn:aws:iam::<account>:role/<name>` or with a path). The CDK app hands them to the control-api function as `CONTROLLER_PRINCIPALS`, which lets
// those roles use every run route on any run of the stage, and the control stack prints them as the output `ControllerPrincipals`, so an update of
// the stage keeps them. Without the field nothing changes: no variable and no output. Another account's ARN, a user, a pattern and a repeat are
// refused with the place in the file, in the words of scripts/lib/aws_target.py.
import { describe, expect, test, vi } from "vitest";
import * as config from "../lib/config.ts";
import * as operator from "../lib/operator.ts";
import { ACTIVE, THREE_ACCOUNTS, withEnv, writeAccountsFile } from "./accounts-three.ts";

const role = (name: string) => `arn:aws:iam::${ACTIVE.account}:role/${name}`;
// Another account, built from the active one at run time: its digits turned.
const OTHER = ACTIVE.account.replaceAll("2", "7");

const withControllers = (value: unknown) => ({
  ...THREE_ACCOUNTS,
  accounts: THREE_ACCOUNTS.accounts.map((a: any) => (a.role === "active" ? { ...a, controllers: value } : a)),
});
const active = (doc: any) => config.selectTarget(doc, {});

type Json = { Resources: Record<string, { Type: string; Properties: any }>; Outputs?: Record<string, { Value: unknown }> };
async function controlUnder(doc: unknown): Promise<Json> {
  return withEnv({ HAMH_ACCOUNTS_FILE: writeAccountsFile(doc), HAMH_AWS_PROFILE: undefined, HAMH_NO_DEPRECATION_NOTICES: "1" }, async () => {
    vi.resetModules();
    const { buildApp } = await import("../lib/app.ts");
    const { Template } = await import("aws-cdk-lib/assertions");
    const stack = buildApp({ stage: "direct" }).node.children.find((c) => (c as { stackName?: string }).stackName === "hamh-direct-control");
    return Template.fromStack(stack as any).toJSON() as Json;
  });
}
const controlApiEnv = (json: Json) =>
  Object.values(json.Resources).find((r) => r.Type === "AWS::Lambda::Function" && r.Properties.FunctionName === "hamh-direct-control-api")!.Properties.Environment.Variables;

describe("the stage's controller roles", () => {
  test("i1396: an entry keeps the role ARNs of its own account that it names, with and without a path", () => {
    const want = [role("neutral-controller"), role("automation/neutral-runner")];
    expect(active(withControllers(want)).controllers).toEqual(want);
    expect(operator.parseControllers(want, ACTIVE.account, "accounts[1]")).toEqual(want);
    expect(active(THREE_ACCOUNTS).controllers).toBeUndefined();
  });

  test("i1396: another account's ARN, a user, an sts ARN, a pattern, a repeat and a value that is no list are refused with the place in the file", () => {
    const bad: unknown[] = [
      [`arn:aws:iam::${OTHER}:role/neutral-controller`],
      [`arn:aws:iam::${ACTIVE.account}:user/neutral-user`],
      [`arn:aws:sts::${ACTIVE.account}:assumed-role/neutral-controller/runner`],
      [role("neutral-*")],
      // A comma is in the IAM name set, but CONTROLLER_PRINCIPALS is comma separated: such an ARN would be split in two.
      [role("neutral,controller")],
      [role("neutral-controller"), role("neutral-controller")],
      [],
      role("neutral-controller"),
      [5],
    ];
    for (const value of bad) {
      expect(() => active(withControllers(value)), JSON.stringify(value)).toThrow(/^accounts\.json accounts\[1\]: controllers/);
    }
    expect(() => operator.parseControllers([`arn:aws:iam::${OTHER}:role/x`], ACTIVE.account, "accounts[1]")).toThrow(
      `accounts[1]: controllers[0] ${JSON.stringify(`arn:aws:iam::${OTHER}:role/x`)} is not an IAM role ARN of the account ${ACTIVE.account} (arn:aws:iam::${ACTIVE.account}:role/NAME or role/PATH/NAME, with no wildcard and no comma)`,
    );
  });

  test("d1396fix: the refusal holds no angle bracket and says the words of scripts/lib/aws_target.py", () => {
    // The code-scanning gate reads an angle-bracket placeholder in a template string as HTML; both readers say NAME and PATH.
    let said = "";
    try {
      operator.parseControllers([`arn:aws:iam::${OTHER}:role/x`], ACTIVE.account, "accounts[1]");
    } catch (e) {
      said = (e as Error).message;
    }
    expect(said).not.toMatch(/[<>]/);
    expect(said).toBe(
      `accounts[1]: controllers[0] ${JSON.stringify(`arn:aws:iam::${OTHER}:role/x`)} is not an IAM role ARN of the account ${ACTIVE.account} (arn:aws:iam::${ACTIVE.account}:role/NAME or role/PATH/NAME, with no wildcard and no comma)`,
    );
  });

  test("i1396: the control-api function gets CONTROLLER_PRINCIPALS and the control stack prints ControllerPrincipals, exactly", async () => {
    const want = [role("neutral-controller"), role("automation/neutral-runner")];
    const json = await controlUnder(withControllers(want));
    expect(controlApiEnv(json).CONTROLLER_PRINCIPALS).toBe(want.join(","));
    expect(json.Outputs?.ControllerPrincipals?.Value).toBe(want.join(","));
  });

  test("i1396: without the field the function has no such variable and the stack no such output", async () => {
    const json = await controlUnder(THREE_ACCOUNTS);
    expect(controlApiEnv(json)).not.toHaveProperty("CONTROLLER_PRINCIPALS");
    expect(json.Outputs ?? {}).not.toHaveProperty("ControllerPrincipals");
  });

  test("i1396: another account's ARN stops the synth", async () => {
    await expect(controlUnder(withControllers([`arn:aws:iam::${OTHER}:role/neutral-controller`]))).rejects.toThrow(/controllers\[0\]/);
  });
});
