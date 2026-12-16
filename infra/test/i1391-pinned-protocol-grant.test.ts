// Issue 1391: a message that names a model, to a run pinned to `v<N>` whose Run item records no `imageProtocol`, is judged by the protocol the deploy
// recorded for version N. control-api reads it with GetParameter on `<stage prefix>/<runtime>-protocol/v<N>` (crates/control-api/src/pinned_protocol.rs),
// the names run-session's own `ImageProtocols` grant covers and scripts/lib/deploy.py `PROTOCOL_PARAM` writes. One statement, read only, the two runtimes'
// prefixes, whose one wildcard is the version after `-protocol/v`.
import { describe, expect, test } from "vitest";
import { phase2Images, resourcesOf, synth, template } from "./helpers.ts";
import { ACCOUNT, REGION } from "../lib/config.ts";

const roleOf = (t: ReturnType<typeof template>, name: string) =>
  Object.values(resourcesOf(t, "AWS::IAM::Role")).map((r) => r.Properties as any).find((r) => r.RoleName === name);
const stmtsOf = (role: any): any[] => role.Policies.flatMap((p: any) => p.PolicyDocument.Statement);

const PROTOCOLS = [
  `arn:aws:ssm:${REGION}:${ACCOUNT}:parameter/hamh/direct/worker-python-protocol/v*`,
  `arn:aws:ssm:${REGION}:${ACCOUNT}:parameter/hamh/direct/worker-python-instances-protocol/v*`,
];

describe("issue 1391: control-api reads the image protocol of a pinned runtime version", () => {
  test("i1391_ the control-api role may GetParameter the two protocol prefixes, and nothing else, whatever the Instances setting", () => {
    for (const computeInstances of [undefined, "on"]) {
      const control = synth("direct", { ...(computeInstances ? { computeInstances } : {}) }).templates.get("hamh-direct-control")!;
      const stmts = stmtsOf(roleOf(control, "hamh-direct-control-api"));
      expect(stmts.filter((x) => x.Sid === "ImageProtocols"), String(computeInstances)).toEqual([{
        Sid: "ImageProtocols", Effect: "Allow", Action: ["ssm:GetParameter"], Resource: PROTOCOLS,
      }]);
    }
  });

  test("i1391_ the statement's only wildcard is the version after -protocol/v", () => {
    const stmts = stmtsOf(roleOf(template("direct", "control"), "hamh-direct-control-api"));
    const grant = stmts.find((x) => x.Sid === "ImageProtocols");
    for (const r of grant.Resource as string[]) {
      expect(r.indexOf("*"), r).toBe(r.length - 1);
      expect(r.endsWith("-protocol/v*"), r).toBe(true);
      expect(r.split("*"), r).toHaveLength(2);
    }
    // No other statement of the role reaches a protocol parameter, and none writes one.
    const others = stmts.filter((x) => x.Sid !== "ImageProtocols" && JSON.stringify(x.Resource ?? "").includes("-protocol/"));
    expect(others).toEqual([]);
    for (const x of stmts) for (const a of [x.Action].flat()) expect(a, `${x.Sid}: ${a}`).not.toMatch(/^ssm:(Put|Delete|AddTags|LabelParameterVersion)/);
  });

  test("i1391_ the names are the ones run-session reads with its own ImageProtocols grant", () => {
    const orchestration = template("direct", "orchestration", phase2Images("direct"));
    const runSession = stmtsOf(roleOf(orchestration, "hamh-direct-run-session"));
    const theirs = runSession.find((x) => x.Sid === "ImageProtocols");
    expect(theirs.Resource).toEqual(PROTOCOLS);
    // And control-api asks for `<DEPLOYMENT_PARAMETER_PREFIX>/<runtime>-protocol/v<N>`: the prefix of its function is the stage's.
    const control = template("direct", "control");
    const fn = Object.values(resourcesOf(control, "AWS::Lambda::Function")).map((r) => r.Properties as any).find((f) => f.FunctionName === "hamh-direct-control-api");
    expect(`${fn.Environment.Variables.DEPLOYMENT_PARAMETER_PREFIX}/worker-python-protocol/v`).toBe("/hamh/direct/worker-python-protocol/v");
  });
});
