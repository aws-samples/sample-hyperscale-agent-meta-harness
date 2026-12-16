// Issue 1166: the stage's 10 interface endpoints carry an endpoint policy that admits only the stage's own IAM roles
// (`aws:PrincipalAccount` equal to the stage account and `aws:PrincipalArn` like `arn:aws:iam::<account>:role/<prefix>-*`).
// The endpoints keep their logical ids and every other property, so the change updates them in place
// (AWS::EC2::VPCEndpoint PolicyDocument: "Update requires: No interruption").
import { describe, expect, test } from "vitest";
import { INTERFACE_ENDPOINT_SERVICES } from "../lib/stacks/network.ts";
import { ACCOUNT, REGION } from "../lib/config.ts";
import { phase2Images, resourcesOf, synth, template } from "./helpers.ts";

// eslint-disable-next-line @typescript-eslint/no-explicit-any
type Json = any;

const list = <T>(v: T | T[] | undefined): T[] => (v === undefined ? [] : Array.isArray(v) ? v : [v]);

/** The 10 logical ids and their services, in the order the base 3d6fad742307 synthesizes them. */
const BASE_INTERFACE_IDS: [string, string][] = [
  ["Endpointbedrockruntime", "bedrock-runtime"], ["Endpointexecuteapi", "execute-api"], ["Endpointlogs", "logs"], ["Endpointxray", "xray"],
  ["Endpointcodeartifactapi", "codeartifact.api"], ["Endpointcodeartifactrepositories", "codeartifact.repositories"],
  ["Endpointbedrockagentcore", "bedrock-agentcore"], ["Endpointecrapi", "ecr.api"], ["Endpointecrdkr", "ecr.dkr"],
  ["Endpointbedrockagentcoregateway", "bedrock-agentcore.gateway"],
];

/** A made-up account number that differs from the selected one. */
const OTHER_ACCOUNT = ACCOUNT === "111122223333" ? "444455556666" : "111122223333";

function interfaceEndpoints(t: ReturnType<typeof template>): [string, Json][] {
  return Object.entries(resourcesOf(t, "AWS::EC2::VPCEndpoint"))
    .filter(([, r]) => (r.Properties as Json).VpcEndpointType === "Interface")
    .map(([id, r]) => [id, r.Properties as Json]);
}

/** IAM `ArnLike` on one value: `*` matches any run of characters and `?` one character, case-sensitive. */
function arnLike(pattern: string, value: string): boolean {
  const re = pattern.replace(/[.+^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*").replace(/\?/g, ".");
  return new RegExp(`^${re}$`).test(value);
}

/**
 * Would a request of `principalArn` (from `principalAccount`) pass the conditions of `stmt`? Only the two keys this policy
 * relies on are known; a statement with no condition, or with any other condition operator or key, answers false, so the
 * evaluator never admits by default. `StringEquals` and `ArnLike` refuse a request without the key.
 */
function admits(stmt: Json, principalArn: string, principalAccount: string): boolean {
  const cond = stmt?.Condition;
  if (!cond || typeof cond !== "object") return false;
  if (JSON.stringify(Object.keys(cond).sort()) !== JSON.stringify(["ArnLike", "StringEquals"])) return false;
  const eq = cond.StringEquals, like = cond.ArnLike;
  if (JSON.stringify(Object.keys(eq)) !== JSON.stringify(["aws:PrincipalAccount"])) return false;
  if (JSON.stringify(Object.keys(like)) !== JSON.stringify(["aws:PrincipalArn"])) return false;
  const accounts = list<unknown>(eq["aws:PrincipalAccount"]);
  const arns = list<unknown>(like["aws:PrincipalArn"]);
  if (![...accounts, ...arns].every((v) => typeof v === "string")) return false;
  return (accounts as string[]).includes(principalAccount) && (arns as string[]).some((p) => arnLike(p, principalArn));
}

/** Does some Allow statement of the policy admit the principal? (The policy holds no Deny; a test pins its one statement.) */
function policyAdmits(doc: Json, principalArn: string, principalAccount: string): boolean {
  return list<Json>(doc?.Statement).some((s) => s.Effect === "Allow" && admits(s, principalArn, principalAccount));
}

const role = (account: string, name: string) => `arn:aws:iam::${account}:role/${name}`;

describe("i1166 interface endpoint policies", () => {
  const net = template("direct", "network");
  const eps = interfaceEndpoints(net);

  test("i1166 the evaluator can fail: it refuses a statement with no condition or with a foreign key", () => {
    const open = { Effect: "Allow", Principal: "*", Action: "*", Resource: "*" };
    expect(admits(open, role(ACCOUNT, "hamh-direct-runtime-base"), ACCOUNT)).toBe(false);
    expect(policyAdmits({ Statement: [open] }, role(ACCOUNT, "hamh-direct-runtime-base"), ACCOUNT)).toBe(false);
    const foreign = { ...open, Condition: { StringEquals: { "aws:PrincipalAccount": ACCOUNT }, ArnLike: { "aws:SourceArn": ["*"] } } };
    expect(admits(foreign, role(ACCOUNT, "hamh-direct-runtime-base"), ACCOUNT)).toBe(false);
    const bound = { ...open, Condition: { StringEquals: { "aws:PrincipalAccount": ACCOUNT }, ArnLike: { "aws:PrincipalArn": [role(ACCOUNT, "hamh-direct-*")] } } };
    expect(admits(bound, role(ACCOUNT, "hamh-direct-runtime-base"), ACCOUNT)).toBe(true);
    expect(admits(bound, role(ACCOUNT, "hamh-qa2-runtime-base"), ACCOUNT)).toBe(false);
    expect(arnLike("a*c", "abbc")).toBe(true);
    expect(arnLike("a.c", "abc")).toBe(false);
  });

  test("i1166 each of the 10 interface endpoints carries a policy whose every Allow needs the stage account and a stage role", () => {
    expect(eps).toHaveLength(INTERFACE_ENDPOINT_SERVICES.length);
    expect(eps).toHaveLength(10);
    for (const [id, p] of eps) {
      const doc = p.PolicyDocument;
      expect(doc, id).toBeDefined();
      expect(doc.Version, id).toBe("2012-10-17");
      const stmts = list<Json>(doc.Statement);
      expect(stmts.map((s) => [s.Sid, s.Effect]), id).toEqual([["StageRolesOnly", "Allow"]]);
      for (const s of stmts.filter((x) => x.Effect === "Allow")) {
        expect(s.Condition?.StringEquals?.["aws:PrincipalAccount"], id).toBe(ACCOUNT);
        expect(list(s.Condition?.ArnLike?.["aws:PrincipalArn"]), id).toEqual([`arn:aws:iam::${ACCOUNT}:role/hamh-direct-*`]);
        // No other way in: only the two operators that bind the caller, no NotPrincipal.
        expect(Object.keys(s.Condition).sort(), id).toEqual(["ArnLike", "StringEquals"]);
        expect(s.NotPrincipal, id).toBeUndefined();
        expect(s.Principal, id).toBe("*");
      }
    }
  });

  test("i1166 the stage's own roles are admitted on every interface endpoint", () => {
    for (const name of ["runtime-base", "harness-worker-session", "run-session", "instances-operator"]) {
      for (const [id, p] of eps) {
        expect(policyAdmits(p.PolicyDocument, role(ACCOUNT, `hamh-direct-${name}`), ACCOUNT), `${id} ${name}`).toBe(true);
      }
    }
  });

  test("i1166 another account, another stage, the root, an IAM user and a service-linked role are refused", () => {
    // Admitted first, so the refusals below come from the policy and not from a missing one.
    for (const [id, p] of eps) expect(policyAdmits(p.PolicyDocument, role(ACCOUNT, "hamh-direct-runtime-base"), ACCOUNT), id).toBe(true);
    const refused: [string, string][] = [
      [role(OTHER_ACCOUNT, "hamh-direct-runtime-base"), OTHER_ACCOUNT],
      // The ARN of another account, claimed from this account, still fails the ArnLike.
      [role(OTHER_ACCOUNT, "hamh-direct-runtime-base"), ACCOUNT],
      [role(ACCOUNT, "hamh-qa2-runtime-base"), ACCOUNT],
      [`arn:aws:iam::${ACCOUNT}:root`, ACCOUNT],
      [`arn:aws:iam::${ACCOUNT}:user/someone`, ACCOUNT],
      [role(ACCOUNT, "aws-service-role/bedrock-agentcore.amazonaws.com/AWSServiceRoleForBedrockAgentCore"), ACCOUNT],
    ];
    for (const [id, p] of eps) {
      for (const [arn, account] of refused) expect(policyAdmits(p.PolicyDocument, arn, account), `${id} ${arn}`).toBe(false);
    }
  });

  test("i1166 a synth of stage qa2 pins hamh-qa2-* and refuses the roles of stage direct", () => {
    const qa = synth("qa2", phase2Images("qa2")).templates.get("hamh-qa2-network")!;
    const qaEps = interfaceEndpoints(qa);
    expect(qaEps).toHaveLength(10);
    for (const [id, p] of qaEps) {
      const allows = list<Json>(p.PolicyDocument?.Statement).filter((x) => x.Effect === "Allow");
      expect(allows.map((s) => list(s.Condition?.ArnLike?.["aws:PrincipalArn"])), id).toEqual([[`arn:aws:iam::${ACCOUNT}:role/hamh-qa2-*`]]);
      expect(policyAdmits(p.PolicyDocument, role(ACCOUNT, "hamh-qa2-runtime-base"), ACCOUNT), id).toBe(true);
      expect(policyAdmits(p.PolicyDocument, role(ACCOUNT, "hamh-direct-runtime-base"), ACCOUNT), id).toBe(false);
    }
  });

  test("i1166 with the Instances compute type on, the policy is the same", () => {
    const on = synth("direct", { ...phase2Images("direct"), computeInstances: "on" }).templates.get("hamh-direct-network")!;
    const onEps = interfaceEndpoints(on);
    expect(onEps.map(([id]) => id)).toEqual(eps.map(([id]) => id));
    onEps.forEach(([id, p], i) => {
      expect(p.PolicyDocument, id).toBeDefined();
      expect(p.PolicyDocument, id).toEqual(eps[i][1].PolicyDocument);
      expect(policyAdmits(p.PolicyDocument, role(ACCOUNT, "hamh-direct-instances-operator"), ACCOUNT), id).toBe(true);
    });
  });

  test("i1166 the endpoints keep the base's logical ids, order and other properties; 11 endpoints, the S3 gateway policy unchanged", () => {
    expect(eps.map(([id, p]) => [id, p.ServiceName])).toEqual(BASE_INTERFACE_IDS.map(([id, svc]) => [id, `com.amazonaws.${REGION}.${svc}`]));
    const privateSubnetRefs = Object.keys(resourcesOf(net, "AWS::EC2::Subnet")).filter((id) => /^private\d+$/.test(id)).sort().map((id) => ({ Ref: id }));
    for (const [id, p] of eps) {
      expect(p.VpcEndpointType, id).toBe("Interface");
      expect(p.PrivateDnsEnabled, id).toBe(true);
      // The stack's own private subnets, however many AZs the account file names (one in the committed file).
      expect(p.SubnetIds, id).toEqual(privateSubnetRefs);
      expect(p.SubnetIds.length, id).toBeGreaterThan(0);
      expect(p.SecurityGroupIds, id).toEqual([{ "Fn::GetAtt": ["EndpointSg", "GroupId"] }]);
      expect(p.VpcId, id).toEqual({ Ref: "Vpc" });
      // PolicyDocument is the one property the change adds.
      expect(Object.keys(p).sort(), id).toEqual(["PolicyDocument", "PrivateDnsEnabled", "SecurityGroupIds", "ServiceName", "SubnetIds", "Tags",
        "VpcEndpointType", "VpcId"]);
    }
    const all = Object.entries(resourcesOf(net, "AWS::EC2::VPCEndpoint"));
    expect(all.map(([id]) => id)).toEqual([...BASE_INTERFACE_IDS.map(([id]) => id), "S3Endpoint"]);
    const s3 = all.find(([id]) => id === "S3Endpoint")![1].Properties as Json;
    expect(list<Json>(s3.PolicyDocument.Statement).map((s) => s.Sid)).toEqual(["HarnessBuckets", "AgentCoreSessionStorage", "EcrImageLayers"]);
    expect(JSON.stringify(s3.PolicyDocument)).not.toContain("aws:PrincipalArn");
  });
});

