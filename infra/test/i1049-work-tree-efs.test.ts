//
// `HAMH_WORK_TREE_EFS` (off or on in any letter case, ASCII whitespace trimmed; unset is off) is a kept stage setting. With `on`, and only on a stage whose kind
// `test` is stated (HAMH_STAGE_KIND) in an account entry of the role `test`, the runtimes stack of a stage with a worker image holds one EFS file system with an
// access point, a mount target in each Availability Zone of the stage, the TCP 2049 rules between the worker runtimes' group and the mount targets' group, and the
// policy of the runtime base role that mounts it; the microVM worker runtime mounts the access point at /mnt/durable and agentd keeps its work trees there
// (`AGENTD_WORKSPACE_ROOT`). Off, every template is the one the stage had before. A synthesis shows what a template holds; that a session writes its trees to the
// file system is shown only on a deployed test stage.
import type { App } from "aws-cdk-lib";
import { describe, expect, test, vi } from "vitest";
import { withCdkJsonContext } from "./helpers.ts";
import { THREE_ACCOUNTS as DOC, withEnv, writeAccountsFile } from "./accounts-three.ts";

const ENTRY = DOC.accounts[1];
const OTHER = { ...DOC.accounts[0], role: "active", profile: "other-profile" };
const FILES = {
  active: writeAccountsFile({ ...DOC, accounts: [{ ...ENTRY, role: "active" }] }),
  history: writeAccountsFile({ ...DOC, accounts: [OTHER, { ...ENTRY, role: "history" }] }),
  test: writeAccountsFile({ ...DOC, accounts: [OTHER, { ...ENTRY, role: "test" }] }),
} as const;
type Role = keyof typeof FILES;
const FIXTURE = new URL("./fixtures/lambda", import.meta.url).pathname;
const REFUSED = /HAMH_WORK_TREE_EFS=on is for a test stage in an account entry of the role test/;
const RUNTIMES = "hamh-direct-runtimes";
const DURABLE = "/mnt/durable";
const PROJECT_TAG = { Key: "project", Value: "hyperscale-agent-meta-harness" };
// The keep tag of an account entry of the role test (KEEP_TAG_OF_ROLE.test is on), which every `on` synthesis uses.
const KEEP_TAG = { Key: "auto-delete", Value: "no" };
const CLIENT_ACTIONS = ["elasticfilesystem:ClientMount", "elasticfilesystem:ClientRootAccess", "elasticfilesystem:ClientWrite"];
const BASE_ROLE = JSON.stringify(["hamh-direct-runtime-base"]);

// eslint-disable-next-line @typescript-eslint/no-explicit-any
type Json = any;
interface Built {
  /** Every stack of the stage as its template, by stack name. */
  stacks: Record<string, Json>;
  runtimes: Json;
}

interface Options {
  option?: string;
  instances?: boolean;
  /** No worker image: phase 1. */
  phase1?: boolean;
}

/** The app of a stage of the entry with the role `role`, with `kind` as the word of HAMH_STAGE_KIND (undefined: not set) and `option` as HAMH_WORK_TREE_EFS. */
function appOf(role: Role, kind: string | undefined, o: Options, use: (app: App) => Promise<Json> | Json): Promise<Json> {
  return withEnv({
    HAMH_ACCOUNTS_FILE: FILES[role], HAMH_AWS_PROFILE: ENTRY.profile, HAMH_KEEP_TAG: undefined, HAMH_STAGE_KIND: kind, HAMH_WORK_TREE_EFS: undefined,
    HAMH_TEST_STORAGE_REFUSAL: undefined, HAMH_COMPUTE_INSTANCES: undefined, HAMH_NO_DEPRECATION_NOTICES: "1",
  }, async () => {
    vi.resetModules();
    const { buildApp } = await import("../lib/app.ts");
    const image = (repo: string) => `${ENTRY.account}.dkr.ecr.${ENTRY.region}.amazonaws.com/hamh-direct-${repo}@sha256:${"a".repeat(64)}`;
    const app = withCdkJsonContext(() => buildApp({
      stage: "direct", ...(o.phase1 ? {} : { workerImage: image("worker-python"), deliveryImage: image("delivery") }),
      ...(o.option === undefined ? {} : { workTreeEfs: o.option }), ...(o.instances ? { computeInstances: "on" } : {}),
    } as Json));
    return use(app);
  });
}

/** Every template of the stage (`appOf`). */
function stage(role: Role, kind: string | undefined, o: Options = {}): Promise<Built> {
  return appOf(role, kind, o, async (app) => {
    const { Template } = await import("aws-cdk-lib/assertions");
    const stacks: Record<string, Json> = {};
    for (const s of app.node.children.filter((c) => "templateOptions" in c) as Json[]) stacks[s.stackName] = Template.fromStack(s).toJSON();
    return { stacks, runtimes: stacks[RUNTIMES] };
  });
}

const resources = (t: Json, type: string): [string, Json][] => Object.entries(t.Resources ?? {}).filter(([, r]) => (r as Json).Type === type) as [string, Json][];
const one = (t: Json, type: string): [string, Json] => {
  const found = resources(t, type);
  expect(found.map(([id]) => id), type).toHaveLength(1);
  return found[0];
};
const efsTypes = (b: Built): string[] =>
  Object.values(b.stacks).flatMap((t) => Object.values(t.Resources ?? {}).map((r) => (r as Json).Type as string)).filter((ty) => ty.startsWith("AWS::EFS::"));
const asList = (v: unknown): unknown[] => (Array.isArray(v) ? v : [v]);
const dependsOn = (r: Json): string[] => asList(r.DependsOn ?? []) as string[];
const getAtt = (id: string, attr: string) => ({ "Fn::GetAtt": [id, attr] });
const basePolicies = (t: Json) => resources(t, "AWS::IAM::Policy").filter(([, p]) => JSON.stringify(p.Properties.Roles) === BASE_ROLE);

/** Every Allow statement anywhere in the stage's templates, as text, so two stages can be compared as multisets. */
function allows(b: Built): string[] {
  const out: string[] = [];
  const walk = (v: unknown): void => {
    if (Array.isArray(v)) v.forEach(walk);
    else if (v && typeof v === "object") {
      if ((v as Json).Effect === "Allow") out.push(JSON.stringify(v));
      Object.values(v).forEach(walk);
    }
  };
  for (const t of Object.values(b.stacks)) walk(t.Resources);
  return out.sort();
}

/** The SDK call of an AwsCustomResource's Create or Update property: its text with each intrinsic as `@@<logical id>.<attribute>@@` (or `@@<logical id>@@`), parsed. */
function call(v: Json): Json {
  const parts: unknown[] = typeof v === "string" ? [v] : v["Fn::Join"][1];
  const text = parts.map((p) => {
    if (typeof p === "string") return p;
    const att = (p as Json)["Fn::GetAtt"];
    if (att) return `@@${att[0]}.${att[1]}@@`;
    if ((p as Json).Ref) return `@@${(p as Json).Ref}@@`;
    return `@@${JSON.stringify(p).replace(/"/g, "'")}@@`;
  }).join("");
  return JSON.parse(text);
}

const microVm = (b: Built): Json => b.runtimes.Resources.WorkerPython;
const mmds = (b: Built): [string, Json] => {
  const found = resources(b.runtimes, "Custom::AWS");
  expect(found).toHaveLength(1);
  return found[0];
};

describe("issue 1049: HAMH_WORK_TREE_EFS off and unset", () => {
  test("i1049_off_and_unset: no EFS resource, the microVM runtime as at the base, and the templates equal the unset ones", async () => {
    const { resolveWorkTreeEfs } = await import("../lib/config.ts");
    for (const word of [undefined, "", "  ", "off", " OFF ", "Off"]) expect(resolveWorkTreeEfs(word, "test", "test"), JSON.stringify(word)).toBe(false);
    // off is never refused, for any kind and any role.
    expect(resolveWorkTreeEfs("off", undefined, "active")).toBe(false);
    const unset = await stage("test", "test");
    for (const option of [undefined, "off", " OFF "]) {
      const b = await stage("test", "test", { option });
      const what = JSON.stringify(option);
      expect(efsTypes(b), what).toEqual([]);
      const rt = microVm(b).Properties;
      expect(rt.FilesystemConfigurations, what).toEqual([{ SessionStorage: { MountPath: "/mnt/workspace" } }]);
      expect("AGENTD_WORKSPACE_ROOT" in rt.EnvironmentVariables, what).toBe(false);
      expect("AGENTD_WORKSPACE_LIMIT_MB" in rt.EnvironmentVariables, what).toBe(false);
      expect(JSON.stringify(mmds(b)[1].Properties), what).not.toContain(DURABLE);
      expect(b.runtimes, what).toEqual(unset.runtimes);
      expect(b.stacks, what).toEqual(unset.stacks);
    }
    expect((await stage("active", undefined, { option: "off" })).stacks).toEqual((await stage("active", undefined)).stacks);
  });
});

describe("issue 1049: HAMH_WORK_TREE_EFS on, on a test stage of a test entry", () => {
  test("i1049_on_resources: the file system, a mount target per zone, the access point, the 2049 rules and the role policy, and no other new Allow", async () => {
    const off = await stage("test", "test", { option: "off" });
    const on = await stage("test", "test", { option: "on" });
    const t = on.runtimes;
    // The file system: encrypted, elastic, general purpose, no automatic backups, deleted with the stack, and a policy of two Deny statements.
    const [fsId, fs] = one(t, "AWS::EFS::FileSystem");
    expect(fs.Properties.Encrypted).toBe(true);
    expect(fs.Properties.ThroughputMode).toBe("elastic");
    expect(fs.Properties.PerformanceMode).toBe("generalPurpose");
    expect(fs.Properties.BackupPolicy).toEqual({ Status: "DISABLED" });
    expect(fs.DeletionPolicy).toBe("Delete");
    const statements = fs.Properties.FileSystemPolicy.Statement as Json[];
    expect(statements.map((s) => s.Effect)).toEqual(["Deny", "Deny"]);
    const tls = statements.find((s) => s.Condition?.Bool?.["aws:SecureTransport"] !== undefined);
    expect(tls?.Condition).toEqual({ Bool: { "aws:SecureTransport": "false" } });
    expect(asList(tls?.Action)).toEqual(["*"]);
    const viaPoint = statements.find((s) => s.Condition?.Null !== undefined);
    expect(asList(viaPoint?.Action)).toEqual(["elasticfilesystem:ClientMount"]);
    expect(viaPoint?.Condition).toEqual({ Null: { "elasticfilesystem:AccessPointArn": "true" } });
    expect(fs.Properties.FileSystemTags).toContainEqual(PROJECT_TAG);
    expect(fs.Properties.FileSystemTags).toContainEqual(KEEP_TAG);
    // One mount target for each private subnet of the stage, each in its own zone, on the new group.
    const subnets = microVm(on).Properties.NetworkConfiguration.NetworkModeConfig.Subnets as Json[];
    const runtimeSg = microVm(on).Properties.NetworkConfiguration.NetworkModeConfig.SecurityGroups[0];
    const [sgId, sg] = one(t, "AWS::EC2::SecurityGroup");
    const targets = resources(t, "AWS::EFS::MountTarget");
    expect(targets).toHaveLength(subnets.length);
    expect(targets.map(([, m]) => m.Properties.SubnetId)).toEqual(subnets);
    expect(new Set(targets.map(([, m]) => JSON.stringify(m.Properties.SubnetId))).size).toBe(targets.length);
    for (const [, m] of targets) {
      expect(m.Properties.FileSystemId).toEqual({ Ref: fsId });
      expect(m.Properties.SecurityGroups).toEqual([getAtt(sgId, "GroupId")]);
    }
    // The mount targets' group: TCP 2049 in from the worker runtimes' group alone, and the loopback rule of a group that only receives.
    expect(sg.Properties.SecurityGroupIngress).toEqual([
      { IpProtocol: "tcp", FromPort: 2049, ToPort: 2049, SourceSecurityGroupId: runtimeSg, Description: expect.any(String) },
    ]);
    expect(sg.Properties.SecurityGroupEgress).toEqual([
      { IpProtocol: "tcp", FromPort: 1, ToPort: 1, CidrIp: "127.0.0.1/32", Description: expect.stringMatching(/no outbound/i) },
    ]);
    expect(sg.Properties.Tags).toContainEqual(PROJECT_TAG);
    expect(sg.Properties.Tags).toContainEqual(KEEP_TAG);
    // The group takes the stage VPC's id from an unattached network interface in the first private subnet (the network stack exports no VPC id, and no other stack changes).
    const [anchorId, anchor] = one(t, "AWS::EC2::NetworkInterface");
    expect(anchor.Properties.SubnetId).toEqual(subnets[0]);
    expect(anchor.Properties.Tags).toContainEqual(PROJECT_TAG);
    expect(anchor.Properties.Tags).toContainEqual(KEEP_TAG);
    expect("GroupSet" in anchor.Properties).toBe(false);
    expect(sg.Properties.VpcId).toEqual(getAtt(anchorId, "VpcId"));
    expect(resources(t, "AWS::EC2::NetworkInterfaceAttachment")).toEqual([]);
    // One new egress rule on the worker runtimes' group: TCP 2049 to the mount targets' group, and no address range.
    const egress = (b: Built) => Object.values(b.stacks).flatMap((s) => resources(s, "AWS::EC2::SecurityGroupEgress"));
    expect(egress(on).length - egress(off).length).toBe(1);
    const [, rule] = one(t, "AWS::EC2::SecurityGroupEgress");
    expect(rule.Properties).toEqual({
      GroupId: runtimeSg, IpProtocol: "tcp", FromPort: 2049, ToPort: 2049, DestinationSecurityGroupId: getAtt(sgId, "GroupId"), Description: expect.any(String),
    });
    // The access point: /work, made for root with 0755, and no POSIX user, so the identities of agentd and the engine pass through.
    const [apId, ap] = one(t, "AWS::EFS::AccessPoint");
    expect(ap.Properties.FileSystemId).toEqual({ Ref: fsId });
    expect(ap.Properties.RootDirectory).toEqual({ Path: "/work", CreationInfo: { OwnerUid: "0", OwnerGid: "0", Permissions: "0755" } });
    expect("PosixUser" in ap.Properties).toBe(false);
    expect(ap.Properties.AccessPointTags).toContainEqual(PROJECT_TAG);
    expect(ap.Properties.AccessPointTags).toContainEqual(KEEP_TAG);
    // The resource policy does not name the access point (that would be a cycle) and has no Allow: the Allow is the role's, with the access point condition.
    expect(JSON.stringify(fs.Properties.FileSystemPolicy)).not.toContain(apId);
    expect(JSON.stringify(fs.Properties.FileSystemPolicy)).not.toContain("Allow");
    const policies = basePolicies(t);
    expect(policies).toHaveLength(1);
    const stmts = policies[0][1].Properties.PolicyDocument.Statement as Json[];
    expect(stmts).toHaveLength(2);
    const describeStmt = stmts.find((s) => asList(s.Action).includes("elasticfilesystem:DescribeAccessPoints"));
    expect(describeStmt).toMatchObject({ Effect: "Allow" });
    expect(asList(describeStmt.Action)).toEqual(["elasticfilesystem:DescribeAccessPoints"]);
    expect(asList(describeStmt.Resource)).toEqual([getAtt(fsId, "Arn"), getAtt(apId, "Arn")]);
    const mountStmt = stmts.find((s) => asList(s.Action).includes("elasticfilesystem:ClientMount"));
    expect(mountStmt).toMatchObject({ Effect: "Allow" });
    expect([...(asList(mountStmt.Action) as string[])].sort()).toEqual(CLIENT_ACTIONS);
    expect(asList(mountStmt.Resource)).toEqual([getAtt(fsId, "Arn")]);
    expect(mountStmt.Condition).toEqual({ ArnEquals: { "elasticfilesystem:AccessPointArn": getAtt(apId, "Arn") } });
    // No other Allow anywhere in the stage: the two statements above are the only new ones.
    const added = allows(on);
    for (const s of allows(off)) {
      const i = added.indexOf(s);
      expect(i, `an Allow of the off stage is gone: ${s}`).toBeGreaterThanOrEqual(0);
      added.splice(i, 1);
    }
    expect(added.map((s) => JSON.parse(s)).sort((a, b) => JSON.stringify(a).localeCompare(JSON.stringify(b))))
      .toEqual([describeStmt, mountStmt].sort((a, b) => JSON.stringify(a).localeCompare(JSON.stringify(b))));
    // The outputs the scout stage reads.
    expect(t.Outputs.WorkTreeFileSystemId.Value).toEqual({ Ref: fsId });
    expect(t.Outputs.WorkTreeAccessPointArn.Value).toEqual(getAtt(apId, "Arn"));
    // No other stack of the stage changes.
    for (const [name, tpl] of Object.entries(off.stacks)) if (name !== RUNTIMES) expect(on.stacks[name], name).toEqual(tpl);
  });

  test("i1049_on_runtime: the microVM runtime and its MmdsV2 resource wait for the file system's parts and both mount it with the two variables", async () => {
    const off = await stage("test", "test", { option: "off" });
    const on = await stage("test", "test", { option: "on" });
    const t = on.runtimes;
    const [apId] = one(t, "AWS::EFS::AccessPoint");
    const [ruleId] = one(t, "AWS::EC2::SecurityGroupEgress");
    const targets = resources(t, "AWS::EFS::MountTarget").map(([id]) => id);
    expect(targets.length).toBeGreaterThan(0);
    const [policyId] = basePolicies(t)[0];
    const needed = [policyId, apId, ...targets, ruleId];
    const rt = microVm(on);
    const [crId, cr] = mmds(on);
    expect(crId.startsWith("WorkerPythonMmdsV2")).toBe(true);
    expect(dependsOn(rt)).toEqual(expect.arrayContaining(needed));
    expect(dependsOn(cr)).toEqual(expect.arrayContaining(needed));
    // Both mounts in the runtime, and the same two in the configuration the custom resource sends again.
    expect(rt.Properties.FilesystemConfigurations).toEqual([
      { SessionStorage: { MountPath: "/mnt/workspace" } },
      { EfsAccessPoint: { AccessPointArn: getAtt(apId, "Arn"), MountPath: DURABLE } },
    ]);
    const { AGENTD_WORKSPACE_ROOT: root, AGENTD_WORKSPACE_LIMIT_MB: limit, ...rest } = rt.Properties.EnvironmentVariables;
    expect([root, limit]).toEqual([DURABLE, "0"]);
    expect(rest).toEqual(microVm(off).Properties.EnvironmentVariables);
    for (const which of ["Create", "Update"]) {
      const params = call(cr.Properties[which]).parameters;
      expect(params.filesystemConfigurations, which).toEqual([
        { sessionStorage: { mountPath: "/mnt/workspace" } },
        { efsAccessPoint: { accessPointArn: `@@${apId}.Arn@@`, mountPath: DURABLE } },
      ]);
      expect(params.environmentVariables.AGENTD_WORKSPACE_ROOT, which).toBe(DURABLE);
      expect(params.environmentVariables.AGENTD_WORKSPACE_LIMIT_MB, which).toBe("0");
      const offParams = call(mmds(off)[1].Properties[which]).parameters;
      expect(offParams.filesystemConfigurations, which).toEqual([{ sessionStorage: { mountPath: "/mnt/workspace" } }]);
      expect("AGENTD_WORKSPACE_ROOT" in offParams.environmentVariables, which).toBe(false);
    }
    // The same image: the update call differs, so CloudFormation sends the new whole configuration with UpdateAgentRuntime.
    expect(rt.Properties.AgentRuntimeArtifact).toEqual(microVm(off).Properties.AgentRuntimeArtifact);
    expect(JSON.stringify(cr.Properties.Update)).not.toEqual(JSON.stringify(mmds(off)[1].Properties.Update));
  });

  test("i1049_on_instances: the Instances runtime and its capacity provider are the ones of the off stage", async () => {
    const off = await stage("test", "test", { option: "off", instances: true });
    const on = await stage("test", "test", { option: "on", instances: true });
    expect(on.runtimes.Resources.WorkerPythonInstances).toBeDefined();
    expect(on.runtimes.Resources.WorkerPythonInstances).toEqual(off.runtimes.Resources.WorkerPythonInstances);
    expect(on.runtimes.Resources.InstancesCapacityProvider).toBeDefined();
    expect(on.runtimes.Resources.InstancesCapacityProvider).toEqual(off.runtimes.Resources.InstancesCapacityProvider);
    expect(JSON.stringify(on.runtimes.Resources.WorkerPythonInstances)).not.toContain(DURABLE);
    expect(microVm(on).Properties.EnvironmentVariables.AGENTD_WORKSPACE_ROOT).toBe(DURABLE);
  });

  test("i1049_on_phase1: without a worker image nothing of the file system is made", async () => {
    const off = await stage("test", "test", { option: "off", phase1: true });
    const on = await stage("test", "test", { option: "on", phase1: true });
    expect(efsTypes(on)).toEqual([]);
    for (const type of ["AWS::EC2::SecurityGroup", "AWS::EC2::SecurityGroupEgress", "AWS::EC2::SecurityGroupIngress", "AWS::IAM::Policy"]) {
      expect(resources(on.runtimes, type), type).toEqual(resources(off.runtimes, type));
    }
    expect(on.stacks).toEqual(off.stacks);
  });

  test("i1049_on_cdk_nag: the AwsSolutions checks find nothing on the stage with the file system that they do not find on the stage without it", async () => {
    const findings = (o: Options) => appOf("test", "test", o, async (app) => {
      const { Validations } = await import("aws-cdk-lib");
      const { AwsSolutionsChecks } = await import("cdk-nag");
      const { rmSync } = await import("node:fs");
      const pack = new AwsSolutionsChecks(app);
      const found: string[] = [];
      Validations.of(app).addPlugins({
        name: pack.name,
        validate(context: Json) {
          const report = pack.validate(context);
          for (const v of report.violations) for (const r of v.violatingResources) found.push(`${v.ruleName} ${r.constructPath ?? r.resourceLogicalId}`);
          return { ...report, success: true, violations: [] };
        },
      });
      try {
        app.synth({ force: true });
      } finally {
        rmSync(app.outdir, { recursive: true, force: true });
      }
      return found.sort();
    }) as Promise<string[]>;
    const off = await findings({ option: "off" });
    const on = await findings({ option: "on" });
    expect(off.length, "the pack ran").toBeGreaterThan(0);
    expect(on.filter((f) => !off.includes(f))).toEqual([]);
  });
});

describe("issue 1049: the refusals and the words", () => {
  test("i1049_refusals: on needs the stated kind test and the role test; another word names the setting; ON and ' on ' are on", async () => {
    const { resolveWorkTreeEfs } = await import("../lib/config.ts");
    for (const word of ["on", "ON", " on ", "\ton\n", "oN"]) expect(resolveWorkTreeEfs(word, "test", "test"), JSON.stringify(word)).toBe(true);
    for (const [kind, role] of [[undefined, "test"], ["official", "test"], ["test", "active"], ["test", "history"], [undefined, "active"]] as const) {
      expect(() => resolveWorkTreeEfs("on", kind, role), `${kind} ${role}`).toThrow(REFUSED);
    }
    expect(() => resolveWorkTreeEfs("on", undefined, "test")).toThrow(/The kind stated for this stage is none \(HAMH_STAGE_KIND\); the entry's role is test/);
    expect(() => resolveWorkTreeEfs("on", "official", "test")).toThrow(/The kind stated for this stage is official \(HAMH_STAGE_KIND\); the entry's role is test/);
    expect(() => resolveWorkTreeEfs("on", "test", "active")).toThrow(/The kind stated for this stage is test \(HAMH_STAGE_KIND\); the entry's role is active/);
    expect(() => resolveWorkTreeEfs("on", "test", "active")).toThrow(/one file system serves every run of the stage/);
    for (const bad of ["1", "true", "yes", "auto", "onn", "on off", "default"]) {
      expect(() => resolveWorkTreeEfs(bad, "test", "test"), bad).toThrow(/HAMH_WORK_TREE_EFS=".*" is not one of off, on/);
    }
    // It is independent of the test switch of the storage notice: on does not turn the switch on, and the switch does not turn the file system on.
    const efs = await stage("test", "test", { option: "on" });
    expect("AGENTD_TEST_STORAGE_REFUSAL" in microVm(efs).Properties.EnvironmentVariables).toBe(false);
    const sw = await appOf("test", "test", {}, async (app) => {
      const { Template } = await import("aws-cdk-lib/assertions");
      return Template.fromStack((app.node.children as Json[]).find((c) => c.stackName === RUNTIMES)).toJSON();
    });
    expect(resources(sw, "AWS::EFS::FileSystem")).toEqual([]);
  });

  test("i1049_refusals_synth: the synth stops for a stage that is not stated test or not of a test entry, in both phases", async () => {
    await expect(stage("test", undefined, { option: "on" })).rejects.toThrow(REFUSED);
    await expect(stage("test", "official", { option: "on" })).rejects.toThrow(REFUSED);
    await expect(stage("active", "test", { option: "on" })).rejects.toThrow(REFUSED);
    await expect(stage("history", "test", { option: "on" })).rejects.toThrow(REFUSED);
    await expect(stage("test", "test", { option: "maybe" })).rejects.toThrow(/HAMH_WORK_TREE_EFS/);
    await expect(stage("active", "test", { option: "on", phase1: true })).rejects.toThrow(REFUSED);
  });

  test("i1049_entry: the CLI entry reads the word under both names and refuses it by the same rule", async () => {
    const entry = (role: Role, vars: Record<string, string | undefined>) =>
      withEnv({ HAMH_ACCOUNTS_FILE: FILES[role], HAMH_AWS_PROFILE: ENTRY.profile, HAMH_KEEP_TAG: undefined, HAMH_STAGE_KIND: undefined, HAMH_NO_DEPRECATION_NOTICES: "1" }, async () => {
        vi.resetModules();
        const { entryOptions } = await import("../lib/entry.ts");
        return entryOptions({ HAMH_LAMBDA_DIR: FIXTURE, HAMH_NO_DEPRECATION_NOTICES: "1", ...vars }) as Json;
      });
    expect("workTreeEfs" in (await entry("test", {}))).toBe(false);
    expect("workTreeEfs" in (await entry("test", { HAMH_WORK_TREE_EFS: "  " }))).toBe(false);
    expect((await entry("test", { HAMH_WORK_TREE_EFS: " on ", HAMH_STAGE_KIND: "test" })).workTreeEfs).toBe("on");
    // COMPAT-CAH: the earlier spelling of each name answers as for every stage setting.
    expect((await entry("test", { CAH_WORK_TREE_EFS: "on", CAH_STAGE_KIND: "test" })).workTreeEfs).toBe("on"); // COMPAT-CAH
    expect((await entry("active", { HAMH_WORK_TREE_EFS: "off" })).workTreeEfs).toBe("off");
    await expect(entry("active", { HAMH_WORK_TREE_EFS: "on", HAMH_STAGE_KIND: "test" })).rejects.toThrow(REFUSED);
    await expect(entry("test", { HAMH_WORK_TREE_EFS: "on" })).rejects.toThrow(REFUSED);
    await expect(entry("test", { HAMH_WORK_TREE_EFS: "maybe", HAMH_STAGE_KIND: "test" })).rejects.toThrow(/HAMH_WORK_TREE_EFS/);
    const { VARIABLES } = await import("../lib/env.ts");
    expect(VARIABLES.WORK_TREE_EFS).toEqual(VARIABLES.TEST_STORAGE_REFUSAL);
  });
});
