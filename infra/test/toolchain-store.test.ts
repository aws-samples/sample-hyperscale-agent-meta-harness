import { describe, expect, test, vi } from "vitest";
import { ACCOUNT, OWNER, REGION, names, stageConfig } from "../lib/config.ts";
import { TEST_ENTRY, THREE_ACCOUNTS, underEntry, withEnv, writeAccountsFile } from "./accounts-three.ts";
import { phase2Images, resourcesOf, synth, template, withCdkJsonContext } from "./helpers.ts";

// Issue 1188: the toolchain store. A run that needs a pinned toolchain the package proxy does not serve (Lean and Mathlib in run S1 of the MTP project) reads it
// from an operator-filled S3 bucket per stage, built like the Go module store: workers read it anonymously and only through the
// stage's S3 gateway endpoint, so no credential enters an agent microVM and the egress allowlist does not change (root invariant 3). Every object is create-only,
// only the filler role writes and only the deploying principal deletes. No Object Lock, so teardown needs no governance bypass.
const STAGE = "direct";
type Any = any; // eslint-disable-line @typescript-eslint/no-explicit-any
const bucket = (s: string) => `hamh-${s}-toolchain-${ACCOUNT}`;
const storeUrl = (s: string) => `https://${bucket(s)}.s3.${REGION}.amazonaws.com`;
const ADMIN = `arn:aws:iam::${ACCOUNT}:role/Admin`;
const fillerName = (s: string) => `hamh-${s}-toolchain-filler`;
const filler = (s: string) => `arn:aws:iam::${ACCOUNT}:role/${fillerName(s)}`;
const arr = (x: unknown): string[] => (x === undefined ? [] : [x].flat() as string[]);
const tagMap = (tags: unknown): Record<string, string> => Object.fromEntries(((tags ?? []) as Any[]).map((t) => [t.Key, t.Value]));

function store(stage: string = STAGE) {
  const t = template(stage, "packages");
  const found = Object.entries(resourcesOf(t, "AWS::S3::Bucket")).filter(([, r]) => (r.Properties as Any).BucketName === bucket(stage));
  expect(found.length, `the ${bucket(stage)} bucket in the ${stage} packages stack`).toBe(1);
  const [id, res] = found[0];
  const policies = Object.values(resourcesOf(t, "AWS::S3::BucketPolicy")).filter((p) => JSON.stringify((p.Properties as Any).Bucket).includes(`"${id}"`));
  expect(policies, "one bucket policy on the store").toHaveLength(1);
  const role = Object.values(resourcesOf(t, "AWS::IAM::Role")).map((r) => r.Properties as Any).find((r) => r.RoleName === fillerName(stage));
  return { t, id, props: res.Properties as Any, policyResource: policies[0] as Any, policy: policies[0].Properties as Any, role };
}

const statements = (policy: Any): Any[] => policy?.PolicyDocument?.Statement ?? [];

describe("toolchain store names (config.ts)", () => {
  test("names.toolchainBucket, names.toolchainStoreUrl and names.toolchainFillerRole follow the stage", () => {
    const cfg = stageConfig(STAGE);
    expect(names.toolchainBucket(cfg)).toBe(bucket(STAGE));
    expect(names.toolchainStoreUrl(cfg)).toBe(storeUrl(STAGE));
    expect(names.toolchainFillerRole(cfg)).toBe(fillerName(STAGE));
  });

  test("the shared vector: stage direct, account 123456789012 and Region us-east-1 give the contract's store URL and record URL", async () => {
    const entry = { ...THREE_ACCOUNTS.accounts[1], account: "123456789012", region: "us-east-1" };
    const file = writeAccountsFile({ ...THREE_ACCOUNTS, accounts: [entry] });
    await withEnv({ HAMH_ACCOUNTS_FILE: file, HAMH_AWS_PROFILE: undefined }, async () => {
      vi.resetModules();
      const cfg = await import("../lib/config.ts");
      const url = cfg.names.toolchainStoreUrl(cfg.stageConfig("direct"));
      expect(url).toBe("https://hamh-direct-toolchain-123456789012.s3.us-east-1.amazonaws.com");
      expect(`${url}/archives/${"a".repeat(64)}.json`)
        .toBe(`https://hamh-direct-toolchain-123456789012.s3.us-east-1.amazonaws.com/archives/${"a".repeat(64)}.json`);
    });
    vi.resetModules();
  });
});

describe("toolchain store bucket (behaviour 1)", () => {
  test("SSE-S3, versioned, all four Block Public Access flags, BucketOwnerEnforced, no Object Lock", () => {
    const { props } = store();
    const sse = props.BucketEncryption.ServerSideEncryptionConfiguration;
    expect(sse).toHaveLength(1);
    expect(sse[0].ServerSideEncryptionByDefault).toEqual({ SSEAlgorithm: "AES256" });
    expect(JSON.stringify(props.BucketEncryption)).not.toContain("kms");
    expect(props.VersioningConfiguration).toEqual({ Status: "Enabled" });
    expect(props.PublicAccessBlockConfiguration).toEqual({ BlockPublicAcls: true, BlockPublicPolicy: true, IgnorePublicAcls: true, RestrictPublicBuckets: true });
    expect(props.OwnershipControls.Rules).toEqual([{ ObjectOwnership: "BucketOwnerEnforced" }]);
    expect(props).not.toHaveProperty("ObjectLockEnabled");
    expect(props).not.toHaveProperty("ObjectLockConfiguration");
  });

  test("one lifecycle rule: incomplete multipart uploads are aborted after 1 day, and nothing expires", () => {
    const { props } = store();
    const rules: Any[] = props.LifecycleConfiguration.Rules;
    expect(rules).toHaveLength(1);
    expect(rules[0].Status).toBe("Enabled");
    expect(rules[0].AbortIncompleteMultipartUpload).toEqual({ DaysAfterInitiation: 1 });
    for (const k of ["ExpirationInDays", "ExpirationDate", "ExpiredObjectDeleteMarker", "NoncurrentVersionExpiration", "NoncurrentVersionExpirationInDays",
      "Transitions", "NoncurrentVersionTransitions"]) {
      expect(rules[0], k).not.toHaveProperty(k);
    }
  });
});

describe("toolchain store bucket policy (behaviour 2)", () => {
  test("the statements, in order", () => {
    const { policy } = store();
    expect(statements(policy).map((s) => s.Sid)).toEqual([
      "DenyInsecureTransport", "ReadFromTheWorkerVpc", "ListFromTheWorkerVpc", "DenyPutWithoutIfNoneMatch", "DenyEncryptionOtherThanSseS3",
      "DenyCustomerKeyEncryption", "DenyWritesFromOtherPrincipals", "DenyDeletesFromOtherPrincipals"]);
  });

  test("the exact statements and conditions", () => {
    const { policy } = store();
    const net = synth(STAGE).templates.get(`hamh-${STAGE}-network`)!;
    const gateway = Object.entries(resourcesOf(net, "AWS::EC2::VPCEndpoint")).filter(([, e]) => (e.Properties as Any).VpcEndpointType === "Gateway");
    expect(gateway).toHaveLength(1);
    const s = Object.fromEntries(statements(policy).map((x) => [x.Sid, x]));
    const arn = `arn:aws:s3:::${bucket(STAGE)}`;
    const objects = `${arn}/*`;
    const viaGateway = (c: Any) => {
      expect(Object.keys(c)).toEqual(["StringEquals"]);
      expect(Object.keys(c.StringEquals)).toEqual(["aws:SourceVpce"]);
      expect(JSON.stringify(c.StringEquals["aws:SourceVpce"])).toContain(gateway[0][0]);
    };
    expect(s.DenyInsecureTransport).toEqual({ Sid: "DenyInsecureTransport", Effect: "Deny", Principal: "*", Action: "s3:*", Resource: [arn, objects],
      Condition: { Bool: { "aws:SecureTransport": "false" } } });
    const { Condition: readCondition, ...read } = s.ReadFromTheWorkerVpc;
    expect(read).toEqual({ Sid: "ReadFromTheWorkerVpc", Effect: "Allow", Principal: "*", Action: "s3:GetObject", Resource: objects });
    viaGateway(readCondition);
    const { Condition: listCondition, ...list } = s.ListFromTheWorkerVpc;
    expect(list).toEqual({ Sid: "ListFromTheWorkerVpc", Effect: "Allow", Principal: "*", Action: "s3:ListBucket", Resource: arn });
    viaGateway(listCondition);
    // Every object is create-only, the archive and its record alike: no key here changes by compare-and-swap.
    expect(s.DenyPutWithoutIfNoneMatch).toEqual({ Sid: "DenyPutWithoutIfNoneMatch", Effect: "Deny", Principal: "*", Action: "s3:PutObject", Resource: objects,
      Condition: { Null: { "s3:if-none-match": "true" } } });
    expect(s.DenyEncryptionOtherThanSseS3).toEqual({ Sid: "DenyEncryptionOtherThanSseS3", Effect: "Deny", Principal: "*", Action: "s3:PutObject", Resource: objects,
      Condition: { StringNotEquals: { "s3:x-amz-server-side-encryption": "AES256" }, Null: { "s3:x-amz-server-side-encryption": "false" } } });
    expect(s.DenyCustomerKeyEncryption).toEqual({ Sid: "DenyCustomerKeyEncryption", Effect: "Deny", Principal: "*", Action: "s3:PutObject", Resource: objects,
      Condition: { Null: { "s3:x-amz-server-side-encryption-customer-algorithm": "false" } } });
    expect(s.DenyWritesFromOtherPrincipals).toEqual({ Sid: "DenyWritesFromOtherPrincipals", Effect: "Deny", Principal: "*", Resource: objects,
      Action: ["s3:PutObject", "s3:PutObjectTagging", "s3:PutObjectVersionTagging"], Condition: { ArnNotLike: { "aws:PrincipalArn": [filler(STAGE)] } } });
    expect(s.DenyDeletesFromOtherPrincipals).toEqual({ Sid: "DenyDeletesFromOtherPrincipals", Effect: "Deny", Principal: "*", Resource: objects,
      Action: ["s3:DeleteObject", "s3:DeleteObjectVersion", "s3:DeleteObjectTagging", "s3:DeleteObjectVersionTagging"],
      Condition: { ArnNotLike: { "aws:PrincipalArn": [ADMIN] } } });
    // No lock, so no statement about retention, legal hold or the governance bypass.
    expect(JSON.stringify(policy)).not.toMatch(/Retention|LegalHold|object-lock/);
  });

  test("the policy carries the Go store's cfn_nag F16 acknowledgement for its two Allow statements", () => {
    const { policyResource } = store();
    const rules = policyResource.Metadata?.cfn_nag?.rules_to_suppress;
    expect(rules).toHaveLength(1);
    expect(rules[0].id).toBe("F16");
    expect(rules[0].reason).toMatch(/aws:SourceVpce/);
    expect(rules[0].reason).toMatch(/Block Public Access/);
    expect(rules[0].reason.length).toBeGreaterThanOrEqual(80);
  });
});

describe("toolchain filler role (behaviour 3)", () => {
  test("hamh-<stage>-toolchain-filler: the deploying principal assumes it with a source identity, for at most an hour", () => {
    const { role } = store();
    expect(role, "the filler role").toBeDefined();
    expect(role.MaxSessionDuration).toBe(3600);
    // deployingTrust() without the runner: the setup runner never fills this store.
    expect(role.AssumeRolePolicyDocument.Statement).toEqual([{ Sid: "DeployingPrincipalOnly", Effect: "Allow", Principal: { AWS: ADMIN },
      Action: ["sts:AssumeRole", "sts:SetSourceIdentity"] }]);
  });

  test("its inline policy: PutObject and GetObject on the objects and ListBucket on the bucket, nothing else", () => {
    const { role } = store();
    expect(role.ManagedPolicyArns).toBeUndefined();
    expect(role.Policies).toHaveLength(1);
    const arn = `arn:aws:s3:::${bucket(STAGE)}`;
    expect(role.Policies[0].PolicyDocument.Statement).toEqual([
      { Sid: "PutAndReadStoreObjects", Effect: "Allow", Action: ["s3:PutObject", "s3:GetObject"], Resource: `${arn}/*` },
      { Sid: "ListTheStore", Effect: "Allow", Action: "s3:ListBucket", Resource: arn },
    ]);
  });

  test("no other role or IAM policy of any stack names the bucket", () => {
    for (const opts of [{}, { ...phase2Images(STAGE), computeInstances: "on" }]) {
      const { templates } = synth(STAGE, opts);
      for (const [name, t] of templates) {
        for (const [id, r] of Object.entries(resourcesOf(t, "AWS::IAM::Role"))) {
          const props = r.Properties as Any;
          if (props.RoleName === fillerName(STAGE)) continue;
          expect(JSON.stringify(props.Policies ?? []), `${name}/${id}`).not.toContain("toolchain");
          expect(JSON.stringify(props.AssumeRolePolicyDocument ?? {}), `${name}/${id}`).not.toContain("toolchain");
        }
        for (const type of ["AWS::IAM::Policy", "AWS::IAM::ManagedPolicy"]) {
          for (const [id, r] of Object.entries(resourcesOf(t, type))) {
            expect(JSON.stringify((r.Properties as Any).PolicyDocument), `${name}/${id}`).not.toContain("toolchain");
          }
        }
      }
    }
  });

  test("an operator stage: the trust names the operator alone, and the delete exception the operator and the setup runner", async () => {
    const op = { kind: "role", name: "StageOperator" };
    const entry = { ...THREE_ACCOUNTS.accounts[1], operator: op };
    const file = writeAccountsFile({ ...THREE_ACCOUNTS, accounts: [entry] });
    await withEnv({ HAMH_ACCOUNTS_FILE: file, HAMH_AWS_PROFILE: undefined }, async () => {
      vi.resetModules();
      const cfg = await import("../lib/config.ts");
      const operator = await import("../lib/operator.ts");
      const { buildApp } = await import("../lib/app.ts");
      const { Template } = await import("aws-cdk-lib/assertions");
      const stack = buildApp({ stage: "direct" }).node.children.find((c: Any) => c.stackName === "hamh-direct-packages") as Any;
      const res = Object.values(Template.fromStack(stack).toJSON().Resources) as Any[];
      const account = cfg.ACCOUNT;
      const mine = operator.principalArnPatterns(account, op as Any);
      const role = res.find((r) => r.Type === "AWS::IAM::Role" && r.Properties.RoleName === "hamh-direct-toolchain-filler");
      expect(role.Properties.AssumeRolePolicyDocument.Statement).toEqual([{ Sid: "DeployingPrincipalOnly", Effect: "Allow",
        Principal: { AWS: `arn:aws:iam::${account}:root` }, Condition: { ArnLike: { "aws:PrincipalArn": mine } }, Action: ["sts:AssumeRole", "sts:SetSourceIdentity"] }]);
      const policy = res.find((r) => r.Type === "AWS::S3::BucketPolicy" && JSON.stringify(r.Properties.PolicyDocument).includes(`hamh-direct-toolchain-${account}`));
      const deletes = policy.Properties.PolicyDocument.Statement.find((s: Any) => s.Sid === "DenyDeletesFromOtherPrincipals");
      expect(deletes.Condition).toEqual({ ArnNotLike: { "aws:PrincipalArn": [...mine, operator.runnerRoleArn(account)] } });
    });
    vi.resetModules();
  });
});

describe("toolchain store outputs (behaviour 4)", () => {
  test("the packages stack outputs ToolchainBucketName and ToolchainStoreUrl", () => {
    const out = template(STAGE, "packages").toJSON().Outputs ?? {};
    expect(out.ToolchainBucketName?.Value).toBe(bucket(STAGE));
    expect(out.ToolchainStoreUrl?.Value).toBe(storeUrl(STAGE));
  });
});

describe("AGENTD_TOOLCHAIN_STORE in the worker environments (behaviour 5)", () => {
  const micro = synth(STAGE, phase2Images(STAGE));
  const withInstances = synth(STAGE, { ...phase2Images(STAGE), computeInstances: "on" });
  const runtimesOf = (s: typeof micro) => Object.values(resourcesOf(s.templates.get(`hamh-${STAGE}-runtimes`)!, "AWS::BedrockAgentCore::Runtime"))
    .map((r) => r.Properties as Any);

  test("every worker runtime that carries AGENTD_GOPROXY carries AGENTD_TOOLCHAIN_STORE, the microVM and the Instances runtime alike", () => {
    expect(runtimesOf(micro)).toHaveLength(1);
    expect(runtimesOf(withInstances)).toHaveLength(2);
    for (const w of [...runtimesOf(micro), ...runtimesOf(withInstances)]) {
      expect(w.EnvironmentVariables, w.AgentRuntimeName).toHaveProperty("AGENTD_GOPROXY");
      expect(w.EnvironmentVariables.AGENTD_TOOLCHAIN_STORE, w.AgentRuntimeName).toBe(storeUrl(STAGE));
    }
  });

  test("the requireMMDSV2 update re-sends AGENTD_TOOLCHAIN_STORE with the rest of the environment", () => {
    for (const s of [micro, withInstances]) {
      const t = s.templates.get(`hamh-${STAGE}-runtimes`)!;
      const crs = Object.values(t.findResources("Custom::AWS")).map((r: Any) => JSON.stringify(r.Properties)).filter((c) => c.includes("AGENTD_GOPROXY"));
      expect(crs.length).toBe(1);
      for (const c of crs) expect(c).toContain(`\\"AGENTD_TOOLCHAIN_STORE\\":\\"${storeUrl(STAGE)}\\"`);
    }
  });

  test("no template but the runtimes stack names the variable, and the runtimes stack still deploys after the packages stack", () => {
    for (const [name, t] of withInstances.templates) {
      if (name === `hamh-${STAGE}-runtimes`) continue;
      expect(JSON.stringify(t.toJSON()), name).not.toContain("AGENTD_TOOLCHAIN_STORE");
    }
    const asm = withInstances.app.synth();
    expect(asm.getStackByName(`hamh-${STAGE}-runtimes`).dependencies.map((d) => d.id)).toContain(`hamh-${STAGE}-packages`);
  });
});

describe("what does not change (behaviour 6)", () => {
  test("the S3 gateway endpoint policy's HarnessBuckets statement already admits the bucket and its objects", () => {
    const net = synth(STAGE).templates.get(`hamh-${STAGE}-network`)!;
    const ep = Object.values(resourcesOf(net, "AWS::EC2::VPCEndpoint")).map((e) => e.Properties as Any).find((e) => e.VpcEndpointType === "Gateway");
    const harness = ep.PolicyDocument.Statement.find((s: Any) => s.Sid === "HarnessBuckets");
    expect(harness, "HarnessBuckets").toBeDefined();
    const glob = (pattern: string) => new RegExp(`^${pattern.replace(/[.+^${}()|[\]\\]/g, "\\$&").replace(/\*/g, ".*")}$`);
    for (const target of [`arn:aws:s3:::${bucket(STAGE)}`, `arn:aws:s3:::${bucket(STAGE)}/archives/${"a".repeat(64)}.tar.zst`]) {
      expect(arr(harness.Resource).some((r) => glob(r).test(target)), target).toBe(true);
    }
    expect(arr(harness.Action)).toEqual(["s3:*"]);
  });

  test("the egress allowlist names no toolchain host and the network stack does not name the store", () => {
    const net = synth(STAGE).templates.get(`hamh-${STAGE}-network`)!;
    const groups = Object.values(resourcesOf(net, "AWS::NetworkFirewall::RuleGroup"));
    const targets: string[] = (groups[0].Properties as Any).RuleGroup.RulesSource.RulesSourceList.Targets;
    for (const bad of ["lean-lang", "leanprover", "mathlib", "toolchain", "s3."]) {
      expect(targets.some((d) => d.includes(bad)), bad).toBe(false);
    }
    expect(JSON.stringify(net.toJSON())).not.toContain("toolchain");
  });

  test("the Go module store keeps its bucket, its policy and its filler role beside the new store", () => {
    const t = template(STAGE, "packages");
    const buckets = Object.values(resourcesOf(t, "AWS::S3::Bucket")).map((r) => (r.Properties as Any).BucketName).sort();
    expect(buckets).toEqual([`hamh-${STAGE}-gomod-${ACCOUNT}`, bucket(STAGE)].sort());
    const roles = Object.values(resourcesOf(t, "AWS::IAM::Role")).map((r) => (r.Properties as Any).RoleName).sort();
    expect(roles).toEqual([`hamh-${STAGE}-gomod-filler`, fillerName(STAGE)].sort());
    expect(Object.values(resourcesOf(t, "AWS::S3::BucketPolicy"))).toHaveLength(2);
  });
});

describe("tags (behaviour 7)", () => {
  test("the bucket and the role carry the stage tags", () => {
    const { props, role } = store();
    const want = { project: "hyperscale-agent-meta-harness", stage: STAGE, owner: OWNER, "managed-by": "cdk" };
    expect(tagMap(props.Tags)).toMatchObject(want);
    expect(tagMap(role.Tags)).toMatchObject(want);
  });

  test("on an accounts.json entry with role test the bucket and the role also carry auto-delete=no", async () => {
    await underEntry(TEST_ENTRY.profile, async () => {
      vi.resetModules();
      const { buildApp } = await import("../lib/app.ts");
      const { Template } = await import("aws-cdk-lib/assertions");
      const app = withCdkJsonContext(() => buildApp({ stage: "direct" }));
      const stack = app.node.children.find((c: Any) => c.stackName === "hamh-direct-packages") as Any;
      const res = Object.values(Template.fromStack(stack).toJSON().Resources) as Any[];
      const b = res.find((r) => r.Type === "AWS::S3::Bucket" && r.Properties.BucketName === `hamh-direct-toolchain-${TEST_ENTRY.account}`);
      const r = res.find((x) => x.Type === "AWS::IAM::Role" && x.Properties.RoleName === "hamh-direct-toolchain-filler");
      expect(b, "the bucket").toBeDefined();
      expect(r, "the role").toBeDefined();
      for (const x of [b, r]) expect(tagMap(x.Properties.Tags)).toMatchObject({ project: "hyperscale-agent-meta-harness", stage: "direct", "auto-delete": "no" });
    });
    vi.resetModules();
  });
});

describe("the longest stage name (behaviour 10)", () => {
  test("a stage name of 11 characters gives a bucket name of at most 63 characters, in the synthesized template too", () => {
    const stage = "abcdefghijk";
    const name = names.toolchainBucket(stageConfig(stage));
    expect(name).toBe(`hamh-${stage}-toolchain-${ACCOUNT}`);
    expect(name.length).toBeLessThanOrEqual(63);
    expect(name).toMatch(/^[a-z0-9][a-z0-9-]{1,61}[a-z0-9]$/);
    expect(store(stage).props.BucketName).toBe(name);
  });
});
