import { describe, expect, test } from "vitest";
import { ACCOUNT, REGION } from "../lib/config.ts";
import { phase2Images, resourcesOf, synth } from "./helpers.ts";

// Protocol 1.90.0 (issue 1393): control-api starts the stage of a message's branch with an asynchronous invoke of the repo-gateway. The
// function's event config gives it two retries after the first try and an on-failure destination, control-api, which marks the message's stage
// failed with the error (crates/control-api/src/stage_failed.rs), so a gateway that dies on every try still lets the message's text go out with
// one sentence. The destination is one function and the grant that lets Lambda invoke it is one statement of the gateway's role.

const { templates } = synth("direct", phase2Images("direct"));
const delivery = templates.get("hamh-direct-delivery")!;
const CONTROL_API = `arn:aws:lambda:${REGION}:${ACCOUNT}:function:hamh-direct-control-api`;
const control = templates.get("hamh-direct-control")!;

type Props = Record<string, any>;

describe("the repo-gateway's asynchronous invoke", () => {
  test("its event config: two retries, an on-failure destination that is control-api, on $LATEST", () => {
    const cfgs = Object.values(resourcesOf(delivery, "AWS::Lambda::EventInvokeConfig")).map((r) => r.Properties as Props);
    expect(cfgs).toHaveLength(1);
    const fnId = Object.entries(resourcesOf(delivery, "AWS::Lambda::Function")).find(([, r]) => (r.Properties as Props).FunctionName === "hamh-direct-repo-gateway")![0];
    expect(cfgs[0].FunctionName).toEqual({ Ref: fnId });
    expect(cfgs[0].Qualifier).toBe("$LATEST");
    expect(cfgs[0].MaximumRetryAttempts).toBe(2);
    expect(cfgs[0].DestinationConfig).toEqual({ OnFailure: { Destination: CONTROL_API } });
    // No success destination: nothing is written for a stage that worked (the object at the key is its record).
    expect(cfgs[0].DestinationConfig.OnSuccess).toBeUndefined();
  });

  test("the gateway's role may invoke control-api and no other function, in one statement", () => {
    const roleEntry = Object.entries(resourcesOf(delivery, "AWS::IAM::Role")).find(([, r]) => (r.Properties as Props).RoleName === "hamh-direct-repo-gateway")!;
    const inline = (roleEntry[1].Properties as Props).Policies.flatMap((p: Props) => p.PolicyDocument.Statement) as Props[];
    // The role's managed policy (one grant of the stack's own, attached to this role alone) holds the statement: the inline policies are at their margin.
    const managed = Object.values(resourcesOf(delivery, "AWS::IAM::ManagedPolicy")).map((r) => r.Properties as Props)
      .filter((p) => JSON.stringify(p.Roles) === JSON.stringify([{ Ref: roleEntry[0] }])).flatMap((p) => p.PolicyDocument.Statement as Props[]);
    const stmts = [...inline, ...managed];
    const invokes = stmts.filter((s) => [s.Action].flat().some((a: string) => a.startsWith("lambda:")));
    expect(invokes).toEqual([
      { Sid: "FailedStageToControlApi", Effect: "Allow", Action: "lambda:InvokeFunction", Resource: CONTROL_API },
    ]);
  });

  test("the other two delivery functions have no event config and no Lambda grant", () => {
    for (const name of ["bundle-validator", "packager"]) {
      const role = Object.values(resourcesOf(delivery, "AWS::IAM::Role")).map((r) => r.Properties as Props).find((p) => p.RoleName === `hamh-direct-${name}`)!;
      const stmts = role.Policies.flatMap((p: Props) => p.PolicyDocument.Statement) as Props[];
      expect(stmts.filter((s) => [s.Action].flat().some((a: string) => a.startsWith("lambda:"))), name).toEqual([]);
    }
  });
});

// The destination writes the failure text at the message's bundle key, the object agentd reads, so the text goes out with the sentence even when
// agentd reads the key before the stored stage. The grant is a PutObject of that one key shape: a run id and a message id are ULIDs of 26
// characters, so `?` fixes the shape where `*` would also match a slash; no other key of a run's input. The same statement grants GetObject on
// that one key: a failure record delivered again reads the first bytes of the object there (crates/control-api/src/stage_failed.rs).
describe("the destination's write of the failure text", () => {
  test("control-api may put and get an object at a message's bundle key and put nowhere else under input/fetch", () => {
    const role = Object.values(resourcesOf(control, "AWS::IAM::Role")).map((r) => r.Properties as Props).find((p) => p.RoleName === "hamh-direct-control-api")!;
    const stmts = role.Policies.flatMap((p: Props) => p.PolicyDocument.Statement) as Props[];
    const grant = stmts.find((s) => s.Sid === "FailedStageText");
    const id = "?".repeat(26);
    expect(grant).toEqual({
      Sid: "FailedStageText", Effect: "Allow", Action: ["s3:PutObject", "s3:GetObject"],
      Resource: `arn:aws:s3:::hamh-direct-harness-${ACCOUNT}/runs/${id}/input/fetch/m-${id}.bundle`,
    });
    const fetchWrites = stmts.filter((s) => [s.Action].flat().includes("s3:PutObject") && [s.Resource].flat().some((r: string) => String(r).includes("/input/fetch/")));
    expect(fetchWrites.map((s) => s.Sid)).toEqual(["FailedStageText"]);
  });
});

// The gateway's event config names control-api, a function of the control stack, by its name only (no CloudFormation reference), so the
// assembly needs the edge itself: the delivery stack deploys after the control stack, as the comment of infra/lib/stacks/delivery.ts says.
describe("the deploy order of the on-failure destination", () => {
  test("the delivery stack depends on the control stack", () => {
    const asm = synth("direct", phase2Images("direct")).app.synth();
    expect(asm.getStackByName("hamh-direct-delivery").dependencies.map((d) => d.id)).toContain("hamh-direct-control");
  });
});
