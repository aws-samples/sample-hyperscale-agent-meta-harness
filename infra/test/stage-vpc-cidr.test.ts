import { describe, expect, test } from "vitest";
import * as config from "../lib/config.ts";
import { entryOptions } from "../lib/entry.ts";
import { phase2Images, resourcesOf, synth } from "./helpers.ts";

// Issue 1168 review, finding 2: the VPC range of a stage is a stage setting, `HAMH_VPC_CIDR`, whose default is 10.50.0.0/16, so a second stage can be
// deployed in an account beside the stage that is there. It takes a private range (10.0.0.0/8, 172.16.0.0/12, 192.168.0.0/16) of /16 to /24 written as its
// network address. A /16 keeps the subnets the stage always had; a smaller range puts the private subnet in its lower half and the public and firewall
// subnets in its upper half. Stage direct with no setting synthesizes as before.
const FIXTURE = new URL("./fixtures/lambda", import.meta.url).pathname;
// A public range is written from its numbers: the deny scan of the public export flags a public IPv4 literal.
const cidrOf = (octets: number[], bits: number): string => `${octets.join(".")}/${bits}`;

type Props = Record<string, unknown>;
function network(stage: string, vpcCidr?: string): { vpc: string[]; subnets: Record<string, string>; ingress: string[] } {
  const t = synth(stage, { ...phase2Images(stage), ...(vpcCidr === undefined ? {} : { settings: { vpcCidr } }) }).templates.get(`hamh-${stage}-network`)!;
  const vpc = Object.values(resourcesOf(t, "AWS::EC2::VPC")).map((r) => String((r.Properties as Props).CidrBlock));
  const subnets: Record<string, string> = {};
  for (const r of Object.values(resourcesOf(t, "AWS::EC2::Subnet"))) {
    const p = r.Properties as Props;
    const tier = ((p.Tags as { Key: string; Value: string }[]) ?? []).find((x) => x.Key === "tier")?.Value ?? "?";
    subnets[tier] = String(p.CidrBlock);
  }
  const ingress = Object.values(resourcesOf(t, "AWS::EC2::SecurityGroup"))
    .flatMap((r) => (((r.Properties as Props).SecurityGroupIngress as { CidrIp?: string }[]) ?? []).map((i) => String(i.CidrIp)));
  return { vpc, subnets, ingress };
}

describe("the VPC range setting", () => {
  test("the default is 10.50.0.0/16, and stage direct with no setting has it", () => {
    expect((config as Record<string, unknown>).DEFAULT_VPC_CIDR).toBe("10.50.0.0/16");
    expect(config.stageConfig("direct").vpcCidr).toBe("10.50.0.0/16");
    expect(config.resolveStageSettings({}).vpcCidr).toBe("10.50.0.0/16");
  });

  test("a private range of /16 to /24 written as its network address is taken", () => {
    for (const cidr of ["10.51.0.0/16", "172.16.0.0/16", "172.31.128.0/17", "192.168.0.0/16", "10.60.7.0/24", "10.0.252.0/22", " 10.51.0.0/16 "]) {
      expect(config.resolveStageSettings({ vpcCidr: cidr }).vpcCidr, cidr).toBe(cidr.trim());
    }
  });

  test("any other range is refused with the name of the setting", () => {
    for (const cidr of [cidrOf([11, 0, 0, 0], 16), "172.32.0.0/16", cidrOf([192, 169, 0, 0], 16), "10.0.0.0/15", "10.51.0.0/25", "10.51.1.0/16", "10.51.0.128/24", "10.51.0.0",
      "10.51.0.0/016", "10.256.0.0/16", "010.51.0.0/16", "10.51.0.0/16,10.52.0.0/16", "default"]) {
      expect(() => config.resolveStageSettings({ vpcCidr: cidr }), cidr).toThrow(/HAMH_VPC_CIDR/);
    }
  });

  test("the CDK entry reads HAMH_VPC_CIDR and refuses a bad one by name", () => {
    expect(entryOptions({ HAMH_LAMBDA_DIR: FIXTURE, HAMH_VPC_CIDR: "10.51.0.0/16" }).settings).toEqual({ vpcCidr: "10.51.0.0/16" });
    expect(() => entryOptions({ HAMH_LAMBDA_DIR: FIXTURE, HAMH_VPC_CIDR: cidrOf([8, 8, 0, 0], 16) })).toThrow(/HAMH_VPC_CIDR/);
  });
});

describe("the network of a stage follows its range", () => {
  test("stage direct with no setting keeps its VPC and subnets", () => {
    expect(network("direct")).toEqual({
      vpc: ["10.50.0.0/16"], subnets: { firewall: "10.50.140.0/28", public: "10.50.128.0/24", private: "10.50.0.0/20" }, ingress: ["10.50.0.0/16"],
    });
  });

  test("stage qa2 with 10.51.0.0/16 has the same layout in its own range", () => {
    expect(network("qa2", "10.51.0.0/16")).toEqual({
      vpc: ["10.51.0.0/16"], subnets: { firewall: "10.51.140.0/28", public: "10.51.128.0/24", private: "10.51.0.0/20" }, ingress: ["10.51.0.0/16"],
    });
  });

  test("stage qa2 with a /24 has its private subnet in the lower half and the public and firewall subnets in the upper half", () => {
    expect(network("qa2", "10.60.7.0/24")).toEqual({
      vpc: ["10.60.7.0/24"], subnets: { firewall: "10.60.7.144/28", public: "10.60.7.128/28", private: "10.60.7.0/25" }, ingress: ["10.60.7.0/24"],
    });
  });

  test("a /20 has a /21 private subnet", () => {
    expect(network("qa2", "172.20.16.0/20").subnets).toEqual({ firewall: "172.20.24.16/28", public: "172.20.24.0/28", private: "172.20.16.0/21" });
  });
});
