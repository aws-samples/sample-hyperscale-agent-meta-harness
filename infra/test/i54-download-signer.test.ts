// Issue 54: a download link signed with the Lambda environment's credentials cannot say when it stops working, since those report no
// expiry. control-api signs the links of the deliverables and the evidence with the credentials of a role of its own, `DownloadSigner`,
// which only the control-api role may assume. The role holds the read grant presigning needs (PresignArtifacts). control-api reads the
// same prefixes itself (the head reads `deliverable/verified.bundle` and `deliverable/changes.json`, `ham continue` reads
// `evidence/direct.json`), so the grant stays on the control-api role too. Its ARN reaches the function as DOWNLOAD_SIGNER_ROLE_ARN.
import { describe, expect, test } from "vitest";
import { resourcesOf, template } from "./helpers.ts";
import { ACCOUNT } from "../lib/config.ts";

const t = template("direct", "control");
const roles = () => Object.values(resourcesOf(t, "AWS::IAM::Role")).map((r) => r.Properties as any);
const roleNamed = (name: string) => roles().find((r) => r.RoleName === name);
const stmtsOf = (role: any): any[] => role.Policies.flatMap((p: any) => p.PolicyDocument.Statement);
const BUCKET = `hamh-direct-harness-${ACCOUNT}`;
const SIGNER = "hamh-direct-download-signer";
const SIGNER_ARN = `arn:aws:iam::${ACCOUNT}:role/${SIGNER}`;

describe("issue 54: the role that signs the download links", () => {
  test("i54_ the signer role exists, trusts the control-api role only, and allows sessions of an hour", () => {
    const signer = roleNamed(SIGNER);
    expect(signer, "TRIGGER: the control stack has the role hamh-direct-download-signer").toBeDefined();
    expect(signer.MaxSessionDuration).toBe(3600);
    const trust = signer.AssumeRolePolicyDocument.Statement;
    expect(trust).toEqual([{
      Effect: "Allow", Action: "sts:AssumeRole",
      Principal: { AWS: `arn:aws:iam::${ACCOUNT}:role/hamh-direct-control-api` },
    }]);
  });

  test("i54_ the signer reads the deliverables and the evidence of a run and nothing else", () => {
    const stmts = stmtsOf(roleNamed(SIGNER));
    expect(stmts).toEqual([{
      Sid: "PresignArtifacts", Effect: "Allow", Action: ["s3:GetObject"],
      Resource: [`arn:aws:s3:::${BUCKET}/runs/*/deliverable/*`, `arn:aws:s3:::${BUCKET}/runs/*/evidence/*`],
    }, {
      Sid: "DataKeyThroughS3", Effect: "Allow", Action: ["kms:Decrypt"],
      Resource: expect.anything(),
      Condition: { StringEquals: { "kms:ViaService": expect.stringMatching(/^s3\..+\.amazonaws\.com$/) } },
    }]);
  });

  test("i54_ the control-api role may assume that one role and keeps its own read of the same prefixes", () => {
    const stmts = stmtsOf(roleNamed("hamh-direct-control-api"));
    const assume = stmts.filter((x) => [x.Action].flat().includes("sts:AssumeRole"));
    expect(assume).toEqual([{ Sid: "AssumeDownloadSigner", Effect: "Allow", Action: ["sts:AssumeRole"], Resource: SIGNER_ARN }]);
    // control-api reads these prefixes itself (the head reads deliverable/verified.bundle and deliverable/changes.json, `ham continue`
    // reads evidence/direct.json), so the grant stays on its role as well, unchanged.
    expect(stmts.find((x) => x.Sid === "PresignArtifacts")).toEqual({
      Sid: "PresignArtifacts", Effect: "Allow", Action: ["s3:GetObject"],
      Resource: [`arn:aws:s3:::${BUCKET}/runs/*/deliverable/*`, `arn:aws:s3:::${BUCKET}/runs/*/evidence/*`],
    });
  });

  test("i54_ the signer role is created after the control-api role its trust names", () => {
    // IAM refuses a trust policy whose principal role does not exist yet ("Invalid principal in policy"), and the trust names the
    // control-api role by an ARN string, which orders nothing: the signer must depend on that role, or the first deploy of a stage can
    // create it first and fail.
    const json = t.toJSON() as { Resources: Record<string, { Type: string; Properties: any; DependsOn?: string | string[] }> };
    const idOf = (name: string) => Object.entries(json.Resources)
      .find(([, r]) => r.Type === "AWS::IAM::Role" && r.Properties?.RoleName === name)?.[0];
    const signerId = idOf(SIGNER);
    const controlId = idOf("hamh-direct-control-api");
    expect(signerId && controlId, "both roles are in the template").toBeTruthy();
    expect([json.Resources[signerId!].DependsOn ?? []].flat()).toContain(controlId);
  });

  test("i54_ the function names the role in DOWNLOAD_SIGNER_ROLE_ARN", () => {
    const fn = Object.values(resourcesOf(t, "AWS::Lambda::Function")).map((r) => r.Properties as any)
      .find((f) => f.FunctionName === "hamh-direct-control-api");
    expect(fn.Environment.Variables.DOWNLOAD_SIGNER_ROLE_ARN).toBe(SIGNER_ARN);
  });
});
