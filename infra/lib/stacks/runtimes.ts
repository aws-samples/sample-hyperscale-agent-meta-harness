// Runtimes stack, stage `direct`.
// Phase 1 (no image yet): the python worker's ECR repository and the image-build project (scripts/codebuild-run.sh builds the stage's
// images there). Phase 2 (a digest-pinned image): the runtime, a custom resource that re-applies requireMMDSV2 and the stage's platform version
// through
// UpdateAgentRuntime on every configuration change (aws-cdk-lib's CfnRuntime types neither property and UpdateAgentRuntime replaces the whole
// configuration), and the `live` endpoint on that version. The stage deploys the python worker alone, unless `HAMH_COMPUTE_INSTANCES=on`:
// then the stack also holds an Instances capacity provider (EC2 machines in the stage's VPC) in both phases and, in phase 2, a second worker runtime on the same image that
// runs on it, with its own `live` endpoint and runtime ARN parameter. Issue 1421: the microVM runtime is created on AgentCore's default platform and its custom resource then
// sets the stage's; the Instances runtime has no custom resource, so the template pins it to V1 (the CloudFormation property PlatformVersion, INSTANCES_PLATFORM).
import { CfnDeletionPolicy, CfnOutput, type CfnResource, Stack, type StackProps, Validations } from "aws-cdk-lib";
import * as agentcore from "aws-cdk-lib/aws-bedrockagentcore";
import * as ec2 from "aws-cdk-lib/aws-ec2";
import * as ecr from "aws-cdk-lib/aws-ecr";
import * as efs from "aws-cdk-lib/aws-efs";
import * as iam from "aws-cdk-lib/aws-iam";
import * as ssm from "aws-cdk-lib/aws-ssm";
import * as cr from "aws-cdk-lib/custom-resources";
import { createHash } from "node:crypto";
import type { Construct } from "constructs";
import {
  ACCOUNT, instancesProviderShape, names, RUNTIME_PLATFORM, RUNTIME_SIZE, RUNTIME_SIZE_PEAK_VCPUS, type RuntimePlatform, type RuntimeSize, type StageConfig,
  TEST_STORAGE_REFUSAL_VAR, type ToolsMode, WORK_TREE_EFS_MOUNT,
} from "../config.ts";
import { DIRECT_IMAGE_REPOSITORIES, addImageBuild } from "./image-build.ts";
import type { NetworkStack } from "./network.ts";
import type { SecurityStack } from "./security.ts";

const IDLE_TIMEOUT_S = 900;
const MAX_LIFETIME_S = 28_800; // AgentCore's 8-hour session limit
const SESSION_STORAGE = "/mnt/workspace";
/**
 * Issue 1421: the platform version of the Instances runtime, whatever platform the stage chooses (RUNTIME_PLATFORM is the microVM runtime's). A runtime created without a
 * platform version is V2 since 2026-11-12, and V2 on Instances is not proved, so the template pins V1 until it is. aws-cdk-lib 2.270.0's CfnRuntime has no typed field for it,
 * so the runtime sets the CloudFormation property PlatformVersion (update requires no interruption) through a property override.
 */
const INSTANCES_PLATFORM = "V1";

const KEEP_IMAGES = JSON.stringify({
  rules: [{ rulePriority: 1, description: "keep the newest 30 images", selection: { tagStatus: "any", countType: "imageCountMoreThan", countNumber: 30 }, action: { type: "expire" } }],
});

export interface RuntimesStackProps extends StackProps {
  cfg: StageConfig;
  network: NetworkStack;
  /** `<repo>@sha256:<digest>` of the python worker image; absent in phase 1. */
  workerImage?: string;
  /** HAMH_WORKER_REVISION: a bump is an environment change, so a new runtime version. */
  workerRevision: number;
  /** The data key's stack: the stage holds its image-build project here and the project encrypts with the key. */
  security: SecurityStack;
  /** The CodeArtifact repository agentd writes the package index for. */
  packages: { domainName: string; repositoryName: string };
  /** The tool layer's stage setting, resolved: the worker runtime's `AGENTD_TOOLS_MODE`. Always a concrete word, so the runtime never leaves the mode to agentd's default. */
  toolsMode: ToolsMode;
  /** Create the Instances capacity provider and the second runtime (`HAMH_COMPUTE_INSTANCES=on`). Default false: the stack is the one it was. */
  computeInstances?: boolean;
  /**
   * The worker runtimes carry `AGENTD_TEST_STORAGE_REFUSAL=1`, the switch of the live test row of the storage notice (`HAMH_TEST_STORAGE_REFUSAL=on`, resolved by
   * lib/config.ts `resolveTestStorageRefusal`, which allows it only when the kind `test` is stated for the stage). Default false: the runtime has no such variable.
   */
  testStorageRefusal?: boolean;
  /**
   * Issue 1049: the EFS work tree of a test stage (`HAMH_WORK_TREE_EFS=on`, resolved by lib/config.ts `resolveWorkTreeEfs`, which allows it only when the kind `test` is stated
   * for the stage and the account entry has the role `test`). With a worker image the stack then holds the file system, its access point, mount targets, the TCP 2049 rules and
   * the base role's policy, and the microVM runtime mounts the access point at /mnt/durable as its workspace root. Default false: the stack is the one it was.
   */
  workTreeEfs?: boolean;
  /**
   * Issue 1247 part B (design (c), step 3) and issue 1343: the version each runtime's `live` endpoint stays on while this stack makes a new version, by the
   * runtime's construct id (`WorkerPython`, `WorkerPythonInstances`): a version number, or `none` for a runtime that has no `live` yet, which leaves the endpoint
   * out. scripts/lib/deploy.py passes the context `liveVersions` for pass 1 of every deploy of this stack with a worker image, waits for the new version READY
   * (and under `--allow-active-runs` writes its protocol parameter and makes its `v<N>`), then deploys pass 2 with `live` pinned to the new version. Absent:
   * `live` serves the version this stack makes.
   */
  liveVersions?: Record<string, string>;
}

/**
 */
type Compute = { kind: "microvm"; workTree?: WorkTree } | { kind: "instances"; capacityProviderArn: string; volumeName: string; mountPath: string };

/** Issue 1049: the access point the microVM runtime mounts, and the resources the runtime and its custom resource wait for (AgentCore checks the access point at create and update). */
interface WorkTree {
  accessPointArn: string;
  after: CfnResource[];
}

interface RuntimeSpec {
  /** Construct id prefix, `WorkerPython`. */
  id: string;
  /** The custom resource's physical id prefix and the SSM parameter's runtime name, `worker-python`. */
  slug: string;
  name: string;
  image: string;
  roleArn: string;
  compute: Compute;
  environmentVariables: Record<string, string>;
  endpointDescription: string;
  parameterDescription: string;
  lifecycle?: { idleRuntimeSessionTimeout: number; maxLifetime: number };
}

function pinned(image: string, what: string): void {
  if (!/@sha256:[0-9a-f]{64}$/.test(image)) {
    throw new Error(`${what} must be pinned by digest (<repo>@sha256:<64 hex>), got ${image}`);
  }
}

/**
 * Issue 1418: what the physical id of the microVM runtime's custom resource is a hash of. On V1 without a size it is the image alone, as before the size existed, so a V1
 * stage keeps its id; otherwise it is the image, the platform and the size, so a change of the platform or the size gives a new id and the update runs again.
 */
export function mmdsKey(image: string, platform: RuntimePlatform = RUNTIME_PLATFORM, size: RuntimeSize | "none" = RUNTIME_SIZE): string {
  return platform === "V1" && size === "none" ? image : `${image}|${platform}|${size}`;
}

export class RuntimesStack extends Stack {
  readonly workerRepositoryName: string;
  readonly workerRuntimeArn?: string;
  /** The python worker runtime's ARN, when its image exists (the run-session grants). */
  readonly workerRuntimeArns: { python?: string; instances?: string } = {};

  constructor(scope: Construct, id: string, props: RuntimesStackProps) {
    super(scope, id, props);
    const { cfg } = props;
    const p = cfg.prefix;
    this.workerRepositoryName = `${p}-worker-python`;

    const repo = new ecr.CfnRepository(this, "WorkerPythonRepo", {
      repositoryName: this.workerRepositoryName, imageTagMutability: "IMMUTABLE",
      imageScanningConfiguration: { scanOnPush: true }, lifecyclePolicy: { lifecyclePolicyText: KEEP_IMAGES },
    });
    new CfnOutput(this, "WorkerPythonRepositoryUri", { value: repo.attrRepositoryUri, description: "push target for the python worker image" });
    // The project scripts/codebuild-run.sh builds the stage's images in (hamh-direct-image-build) lives here, beside the repository it
    // pushes to; a fresh stage's first (image-less) pass creates it before the first image build.
    addImageBuild(this, cfg, props.security, { roleName: "image-build", repositories: DIRECT_IMAGE_REPOSITORIES });

    // The Instances capacity provider, in both phases (it needs no image). Opt-in.
    const provider = props.computeInstances === true ? this.capacityProvider(props) : undefined;

    // The worker runtime: agentd, the Cline fork and the language toolchain.
    if (props.workerImage !== undefined) {
      pinned(props.workerImage, "workerImage");
      const environmentVariables: Record<string, string> = {
        HAMH_STAGE: cfg.stage, HAMH_WORKER_REVISION: String(props.workerRevision),
        AGENTD_PACKAGES_DOMAIN: props.packages.domainName, AGENTD_PACKAGES_OWNER: ACCOUNT,
        AGENTD_PACKAGES_REPOSITORY: props.packages.repositoryName,
        // The Go module store. agentd hands the URL to the lock step and leaves it for the gate commands;
        // the URL names a read-only bucket the worker VPC's S3 gateway endpoint reaches and carries no credential.
        AGENTD_GOPROXY: names.gomodProxyUrl(cfg),
        // Issue 1188: the toolchain store, a read-only bucket of the packages stack that the same gateway endpoint reaches. agentd reads the archives a run's
        // `.ham/toolchains` names from it; the URL carries no credential.
        AGENTD_TOOLCHAIN_STORE: names.toolchainStoreUrl(cfg),
        // The kill switch of agentd's tool server. A change is a change of the runtime's environment, so a new runtime version (the custom
        // resource below re-sends the whole configuration); scripts/lib/deploy.py guards it like a bump. `off` unless the operator set HAMH_TOOLS_MODE=on.
        AGENTD_TOOLS_MODE: props.toolsMode,
        // How agentd keeps the engine away from its own secrets. The microVM has a second user for it (`uid`: agentd runs as root and starts the
        // engine as uid 901); an Instances container has no capabilities, so there the engine runs in a Landlock sandbox (`landlock`). The mode is the deployment's, never
        // a user setting (root invariant 2 is locked), and agentd refuses to start the engine when the word is missing or not one of the two.
        AGENTD_ENGINE_SANDBOX: "uid",
        // The switch of the live test row of the storage notice, only when the deploy of a test stage asked for it. A worker built for an entry with the
        // role history ignores the variable; a change is a change of the runtime's environment, so a new runtime version.
        ...(props.testStorageRefusal === true ? { [TEST_STORAGE_REFUSAL_VAR]: "1" } : {}),
        // Issue 1418: a V2 session with a resource configuration bursts to the size's peak vCPU (1, 2, 4 or 8), so cargo gets one job per peak vCPU. Without a size the
        // variable is absent and agentd keeps its default of 2, the vCPU of a session without one. The Instances runtime sets its own below.
        ...(RUNTIME_SIZE === "none" ? {} : { AGENTD_DIRECT_CARGO_JOBS: String(RUNTIME_SIZE_PEAK_VCPUS[RUNTIME_SIZE]) }),
      };
      // Issue 1049: the EFS work tree of a test stage, for the microVM runtime alone. Its environment is derived here, so the shared object above (which the Instances runtime
      // spreads) stays as it was: agentd keeps its work trees on the file system (AGENTD_WORKSPACE_ROOT), and the 960 MiB limit of the session storage is off (0), as on Instances.
      const workTree = props.workTreeEfs === true ? this.workTree(props) : undefined;
      const microEnvironment: Record<string, string> = workTree === undefined ? environmentVariables
        : { ...environmentVariables, AGENTD_WORKSPACE_ROOT: WORK_TREE_EFS_MOUNT, AGENTD_WORKSPACE_LIMIT_MB: "0" };
      this.workerRuntimeArn = this.runtime(props, {
        id: "WorkerPython", slug: "worker-python",
        name: `${p.replace(/-/g, "_")}_harness_worker_python`,
        image: props.workerImage,
        roleArn: `arn:aws:iam::${ACCOUNT}:role/${names.role(cfg, "runtime-base")}`,
        compute: workTree === undefined ? { kind: "microvm" } : { kind: "microvm", workTree },
        environmentVariables: microEnvironment,
        endpointDescription: `${p} python worker: the requireMMDSV2 version`,
        parameterDescription: `${p} python worker runtime ARN (InvokeAgentRuntime target)`,
        lifecycle: { idleRuntimeSessionTimeout: cfg.worker.idleTimeoutS, maxLifetime: cfg.worker.maxLifetimeS },
      }).attrAgentRuntimeArn;
      this.workerRuntimeArns.python = this.workerRuntimeArn;

      // The same image on the capacity provider. The same environment and execution role (the eight-action runtime base role) as the microVM runtime, with the words
      // below. The runtime's lifetime may not exceed the provider's and its idle timeout stays within the provider's idle limit.
      if (provider !== undefined) {
        const i = cfg.instances;
        this.workerRuntimeArns.instances = this.runtime(props, {
          id: "WorkerPythonInstances", slug: "worker-python-instances",
          name: names.instancesRuntime(cfg),
          image: props.workerImage,
          roleArn: `arn:aws:iam::${ACCOUNT}:role/${names.role(cfg, "runtime-base")}`,
          compute: { kind: "instances", capacityProviderArn: provider.attrArn, volumeName: i.volumeName, mountPath: i.mountPath },
          environmentVariables: {
            ...environmentVariables,
            // An Instances container has no capabilities, so the engine runs in a Landlock sandbox as agentd's own user. agentd refuses `landlock` while
            // AGENTD_ENGINE_USER names another user, and the worker image sets it to `agent` (the microVM runtime keeps that), so this runtime overrides it with the empty string.
            AGENTD_ENGINE_SANDBOX: "landlock",
            AGENTD_ENGINE_USER: "",
            // Agentd calls the checkout mount full at 960 MiB (the managed session storage of a microVM holds 1 GiB). Here the mount is a volume of `workspaceGiB`,
            // and 0 switches that check off (a limit of 960 MiB would stop a run with 140 GiB free). Cargo gets one job per vCPU of the machine, not the microVM's 2.
            AGENTD_WORKSPACE_LIMIT_MB: "0",
            AGENTD_DIRECT_CARGO_JOBS: String(i.vcpus),
          },
          endpointDescription: `${p} python worker on Instances: the version of the runtime`,
          parameterDescription: `${p} python worker runtime ARN on Instances (InvokeAgentRuntime target)`,
          lifecycle: {
            idleRuntimeSessionTimeout: Math.min(cfg.worker.idleTimeoutS, i.idleInstanceTimeoutS),
            maxLifetime: Math.min(cfg.worker.maxLifetimeS, i.maxLifetimeS),
          },
        }).attrAgentRuntimeArn;
      }
    }
  }

  /**
   * One encrypted file system (elastic throughput, no automatic backups, deleted with the stack) with one access point `/work`, which every session of the stage mounts: the access
   * point sets no POSIX user, so agentd (root) and the engine (uid 901) keep their own identities, and the run folders stay root's, as agentd's marker check needs. The file system
   * policy holds two Deny statements and no Allow: no client action without TLS, and no mount except through an access point. The Allow is the runtime base role's
   * (`WorkTreeAccess`), bound to this access point, so the resource policy never widens it and does not name the access point (a cycle). One mount target in each zone of the stage's
   * private subnets, on a group of their own that takes TCP 2049 from the worker runtimes' group alone, and one egress rule on that group to them. The group needs the VPC's id,
   * which the network stack does not export: `WorkTreeVpcAnchor`, an unattached network interface in the first private subnet (already imported), gives it, so no other stack changes
   * and `off` removes it all. Known limit: one file system serves every run of the stage and the engine is the same uid in every session, so a run's engine can read and write
   * another run's folder; that is why lib/config.ts `resolveWorkTreeEfs` allows `on` only on a stage stated `test` in an account entry of the role `test`.
   */
  private workTree(props: RuntimesStackProps): WorkTree {
    const { cfg, network } = props;
    const p = cfg.prefix;
    const subnets = network.privateSubnetIds;
    // One private subnet per zone (network.ts makes one for each of cfg.azs), so one mount target per subnet; EFS takes at most one mount target in a zone.
    if (subnets.length === 0 || new Set(cfg.azs).size !== cfg.azs.length || cfg.azs.length !== subnets.length) {
      throw new Error(`HAMH_WORK_TREE_EFS: the stage's private subnets must be one per distinct zone (zones ${cfg.azs.join(", ")}, ${subnets.length} subnets)`);
    }
    const fileSystem = new efs.CfnFileSystem(this, "WorkTreeFileSystem", {
      encrypted: true, throughputMode: "elastic", performanceMode: "generalPurpose", backupPolicy: { status: "DISABLED" },
      fileSystemTags: [{ key: "Name", value: `${p}-work-tree` }],
      fileSystemPolicy: {
        Version: "2012-10-17",
        Statement: [
          { Sid: "DenyWithoutTls", Effect: "Deny", Principal: { AWS: "*" }, Action: "*", Resource: "*", Condition: { Bool: { "aws:SecureTransport": "false" } } },
          {
            Sid: "DenyMountWithoutAccessPoint", Effect: "Deny", Principal: { AWS: "*" }, Action: "elasticfilesystem:ClientMount", Resource: "*",
            Condition: { Null: { "elasticfilesystem:AccessPointArn": "true" } },
          },
        ],
      },
    });
    // An L1 resource keeps CloudFormation's default; the trees on it are scratch data of a test stage, and the copies in the stage's bucket stay.
    fileSystem.cfnOptions.deletionPolicy = CfnDeletionPolicy.DELETE;
    fileSystem.cfnOptions.updateReplacePolicy = CfnDeletionPolicy.DELETE;
    const anchor = new ec2.CfnNetworkInterface(this, "WorkTreeVpcAnchor", {
      subnetId: subnets[0], description: `${p} work tree: names the stage VPC for the mount targets' security group; attached to nothing`,
      tags: [{ key: "Name", value: `${p}-work-tree-vpc-anchor` }],
    });
    const group = new ec2.CfnSecurityGroup(this, "WorkTreeMountTargetSg", {
      vpcId: anchor.attrVpcId, groupDescription: `${p} work tree mount targets: NFS from the worker runtimes only`,
      securityGroupIngress: [{
        ipProtocol: "tcp", fromPort: 2049, toPort: 2049, sourceSecurityGroupId: network.runtimeSecurityGroupId, description: "NFS from the worker runtimes",
      }],
      // A mount target only receives. The idiom of the interface endpoints' group (network.ts EndpointSg, cfn_nag F1000): one rule that matches nothing a network interface sends.
      securityGroupEgress: [{ ipProtocol: "tcp", fromPort: 1, toPort: 1, cidrIp: "127.0.0.1/32", description: "No outbound traffic: mount targets only receive" }],
      tags: [{ key: "Name", value: `${p}-sg-work-tree` }],
    });
    return this.workTreeAccess(props, fileSystem, group);
  }

  /** Issue 1049, the second half of `workTree`: the 2049 egress rule, the mount targets, the access point, the base role's policy and the outputs. */
  private workTreeAccess(props: RuntimesStackProps, fileSystem: efs.CfnFileSystem, group: ec2.CfnSecurityGroup): WorkTree {
    const { cfg, network } = props;
    const egress = new ec2.CfnSecurityGroupEgress(this, "WorkTreeRuntimeEgress", {
      groupId: network.runtimeSecurityGroupId, ipProtocol: "tcp", fromPort: 2049, toPort: 2049, destinationSecurityGroupId: group.attrGroupId,
      description: "NFS to the work tree mount targets",
    });
    const targets = network.privateSubnetIds.map((subnetId, i) => new efs.CfnMountTarget(this, `WorkTreeMountTarget${i}`, {
      fileSystemId: fileSystem.ref, subnetId, securityGroups: [group.attrGroupId],
    }));
    const accessPoint = new efs.CfnAccessPoint(this, "WorkTreeAccessPoint", {
      fileSystemId: fileSystem.ref,
      rootDirectory: { path: "/work", creationInfo: { ownerUid: "0", ownerGid: "0", permissions: "0755" } },
      accessPointTags: [{ key: "Name", value: `${cfg.prefix}-work-tree` }],
    });
    // The role lives in the security stack and is named by convention (as security.ts and control.ts name roles), so no other stack changes.
    const policy = new iam.CfnPolicy(this, "WorkTreeAccess", {
      policyName: "work-tree-efs", roles: [names.role(cfg, "runtime-base")],
      policyDocument: {
        Version: "2012-10-17",
        Statement: [
          { Sid: "DescribeWorkTree", Effect: "Allow", Action: "elasticfilesystem:DescribeAccessPoints", Resource: [fileSystem.attrArn, accessPoint.attrArn] },
          {
            Sid: "MountWorkTree", Effect: "Allow", Action: ["elasticfilesystem:ClientMount", "elasticfilesystem:ClientWrite", "elasticfilesystem:ClientRootAccess"],
            Resource: [fileSystem.attrArn], Condition: { ArnEquals: { "elasticfilesystem:AccessPointArn": accessPoint.attrArn } },
          },
        ],
      },
    });
    new CfnOutput(this, "WorkTreeFileSystemId", { value: fileSystem.ref, description: "the EFS file system of the work trees (issue 1049)" });
    new CfnOutput(this, "WorkTreeAccessPointArn", { value: accessPoint.attrArn, description: `the access point the microVM worker mounts at ${WORK_TREE_EFS_MOUNT}` });
    return { accessPointArn: accessPoint.attrArn, after: [policy, accessPoint, ...targets, egress] };
  }

  /**
   * The Instances capacity provider: EC2 machines that AgentCore launches in the stage's own private subnets behind the runtime security group, so the NAT, the Network
   * Firewall allowlist, the endpoints and the S3 `aws:SourceVpce`/`aws:SourceIp` conditions apply to them as they do to a microVM. AgentCore picks the machine from the allow-list;
   * each machine has an encrypted gp3 root disk and one encrypted gp3 workspace volume that the Instances runtime mounts. It has NO instance profile,
   * so the only credentials a process on the machine can reach are the execution role's, as on a microVM.
   * AgentCore assumes the operator role of the security stack to launch and clean up the machines. The id goes to an SSM parameter for run-session, which ends a session with
   * `DeleteCapacityProviderSession` (the call that ends the billing and removes the machine and its disks).
   */
  private capacityProvider(props: RuntimesStackProps): agentcore.CfnCapacityProvider {
    const { cfg, network } = props;
    // Everything that replaces the provider comes from one object, and the name carries its hash (config.ts `instancesProviderShape`), so none of it can change without a new name.
    const shape = instancesProviderShape(cfg);
    const provider = new agentcore.CfnCapacityProvider(this, "InstancesCapacityProvider", {
      name: names.capacityProvider(cfg),
      description: `${cfg.prefix} Instances capacity provider: the worker runtime on EC2 machines in the stage VPC`,
      permissionsConfiguration: { capacityProviderOperatorRoleArn: `arn:aws:iam::${ACCOUNT}:role/${shape.operatorRole}` },
      computeConfiguration: {
        ec2Configuration: {
          launchTemplateSource: {
            launchParameters: {
              operatingSystem: shape.operatingSystem,
              instanceRequirements: { allowedInstanceTypes: shape.allowedInstanceTypes },
              monitoring: shape.monitoring,
              propagatedTags: shape.propagatedTags,
            },
          },
          vpcConfiguration: { subnets: network.privateSubnetIds, securityGroups: [network.runtimeSecurityGroupId] },
          rootVolume: shape.rootVolume,
          volumes: shape.volumes.map((ebsConfiguration) => ({ ebsConfiguration })),
          lifecycleConfiguration: shape.lifecycle,
        },
      },
    });
    new CfnOutput(this, "InstancesCapacityProviderArn", { value: provider.attrArn, description: "the Instances capacity provider" });
    new CfnOutput(this, "InstancesCapacityProviderId", { value: provider.attrCapacityProviderId });
    // run-session reads it when it ends a session (DeleteCapacityProviderSession takes the id, not the ARN).
    new ssm.CfnParameter(this, "InstancesCapacityProviderIdParameter", {
      name: names.capacityProviderIdParameter(cfg), type: "String", value: provider.attrCapacityProviderId,
      description: `${cfg.prefix} Instances capacity provider id (DeleteCapacityProviderSession target)`,
    });
    return provider;
  }

  /**
   * A runtime on its image, its `live` endpoint, outputs and the runtime ARN parameter. A microVM runtime also gets the requireMMDSV2 custom resource (aws-cdk-lib's CfnRuntime types neither
   * the flag nor the platform version, and UpdateAgentRuntime replaces the whole configuration), which also sends the stage's platform version, and its `live` endpoint serves the version that resource creates. An Instances
   * runtime has no network configuration and no session storage (the machine's network comes from the capacity provider and its workspace volume is mounted by the runtime),
   * names the provider, and needs no custom resource: AgentCore sets `requireMMDSV2` to true on it by default, so its
   * `live` endpoint serves the runtime's own version. Issue 1421: its platform version is no longer left to AgentCore's default, which is V2 for a runtime created since
   * 2026-11-12; the template pins it to V1 (PlatformVersion, INSTANCES_PLATFORM) until V2 on Instances is proved. The microVM runtime carries no PlatformVersion: it is created on
   * AgentCore's default and its custom resource sets the stage's platform (on a V1 stage that is inferred to cost one V2 snapshot build first), because a new property would make
   * CloudFormation's own version, which lacks the flag, the newest one on an existing stage (the trap of the `description` comment below).
   */
  private runtime(props: RuntimesStackProps, s: RuntimeSpec): agentcore.CfnRuntime {
    const { network } = props;
    const p = props.cfg.prefix;
    const lifecycleConfiguration = s.lifecycle ?? { idleRuntimeSessionTimeout: IDLE_TIMEOUT_S, maxLifetime: MAX_LIFETIME_S };
    const micro = s.compute.kind === "microvm";
    const networkConfiguration = micro
      ? { networkMode: "VPC", networkModeConfig: { subnets: network.privateSubnetIds, securityGroups: [network.runtimeSecurityGroupId] } }
      : undefined;
    const filesystemConfigurations = s.compute.kind === "instances"
      ? [{ capacityProviderVolume: { volumeName: s.compute.volumeName, mountPath: s.compute.mountPath } }]
      : [{ sessionStorage: { mountPath: SESSION_STORAGE } },
        // Issue 1049: the access point of the stage's work tree file system, beside the session storage (a microVM runtime takes up to five entries).
        ...(s.compute.workTree === undefined ? [] : [{ efsAccessPoint: { accessPointArn: s.compute.workTree.accessPointArn, mountPath: WORK_TREE_EFS_MOUNT } }])];
    const after = s.compute.kind === "microvm" ? s.compute.workTree?.after ?? [] : [];
    const capacityProviderConfiguration = s.compute.kind === "instances" ? { capacityProviderArn: s.compute.capacityProviderArn } : undefined;
    // No `description`: it is part of the runtime's configuration, and AgentCore makes a new runtime version for every change of that configuration. CloudFormation's own
    // version lacks the requireMMDSV2 flag and the custom resource below applies it only when the image changes, so a sentence edited after a deploy gave the next update
    // a version without the flag as the newest one (the DEFAULT endpoint) while `live` stayed behind. The runtime name says what the runtime is.
    const runtime = new agentcore.CfnRuntime(this, s.id, {
      agentRuntimeName: s.name,
      agentRuntimeArtifact: { containerConfiguration: { containerUri: s.image } },
      roleArn: s.roleArn,
      ...(networkConfiguration ? { networkConfiguration } : {}),
      protocolConfiguration: "HTTP",
      filesystemConfigurations,
      ...(capacityProviderConfiguration ? { capacityProviderConfiguration } : {}),
      lifecycleConfiguration,
      environmentVariables: s.environmentVariables,
    });
    // Issue 1049: AgentCore checks the access point when it creates or updates the runtime, so the runtime waits for the role's policy, the access point, every mount target
    // and the 2049 egress rule.
    for (const r of after) runtime.node.addDependency(r);
    // Issue 1421: the Instances runtime only. On an existing stage this is a configuration change, inferred to make one new Instances runtime version, which the deploy moves `live` to.
    if (!micro) {
      runtime.addPropertyOverride("PlatformVersion", INSTANCES_PLATFORM);
      // The synth's template check (CloudFormation Validate, cdk.json validateAgainstDefaultRules) bundles a schema of this resource that predates PlatformVersion.
      // The CDK matches an acknowledgement by rule id across the whole app, not by the construct it is recorded on: while the Instances part is on, an F3002
      // finding on any resource is excused too. test/i1421-instances-platform.test.ts pins that the stage app's report excuses this one finding and no other.
      Validations.of(runtime).acknowledge({
        id: "CloudFormation-Validate::F3002",
        reason: "PlatformVersion is a property of AWS::BedrockAgentCore::Runtime in the CloudFormation reference (update requires no interruption); the check's bundled schema predates it.",
      });
    }
    new CfnOutput(this, `${s.id}RuntimeArn`, { value: runtime.attrAgentRuntimeArn, description: "InvokeAgentRuntime target" });
    new CfnOutput(this, `${s.id}RuntimeId`, { value: runtime.attrAgentRuntimeId });
    // run-session reads it when a session starts: no cross-stack reference to a phase-2 resource.
    new ssm.CfnParameter(this, `${s.id}RuntimeArnParameter`, {
      name: names.runtimeArnParameter(props.cfg, s.slug), type: "String", value: runtime.attrAgentRuntimeArn,
      description: s.parameterDescription,
    });

    let liveVersion: string = runtime.attrAgentRuntimeVersion;
    let mmds: cr.AwsCustomResource | undefined;
    if (micro) {
      // UpdateAgentRuntime replaces the whole configuration, so send all of it with the flag.
      const update = {
        // The v3 package name: CDK would lowercase "BedrockAgentCoreControl" to a package that does not exist.
        service: "@aws-sdk/client-bedrock-agentcore-control",
        action: "updateAgentRuntime",
        parameters: {
          agentRuntimeId: runtime.attrAgentRuntimeId,
          agentRuntimeArtifact: { containerConfiguration: { containerUri: s.image } },
          roleArn: s.roleArn,
          networkConfiguration,
          protocolConfiguration: { serverProtocol: "HTTP" },
          filesystemConfigurations,
          lifecycleConfiguration,
          environmentVariables: s.environmentVariables,
          metadataConfiguration: { requireMMDSV2: true },
          // Issue 774: the stage's platform version (lib/config.ts RUNTIME_PLATFORM): the setting, else the entry, else V1. A V2 runtime starts each session from a
          // snapshot taken after the first healthy /ping. Issue 1343: the version this call makes is UPDATING for minutes, so `live` does not follow it in
          // the same pass: scripts/lib/deploy.py holds `live` (liveVersions), waits for this version READY, then moves `live` in a second pass.
          platformVersion: RUNTIME_PLATFORM,
          // Issue 1418: the stage's V2 resource configuration (lib/config.ts RUNTIME_SIZE). AgentCore returns a runtime to the default size (2 vCPU, 8 GB) on an update
          // without the field, so every update sends it again. V1, and `none` on V2, send no such field.
          ...(RUNTIME_SIZE === "none" ? {} : { resourceConfigurations: [{ minimumMemoryInMiB: RUNTIME_SIZE }] }),
        },
        // The endpoint below pins the version this call creates; nothing else is read back.
        outputPaths: ["agentRuntimeVersion"],
        // Keyed on the image, so every new image (every new runtime version) re-applies the flag. Issue 1418: on V2 the key also holds the platform and the size,
        // so a change of either re-runs the update; a V1 stage keeps the key it had.
        physicalResourceId: cr.PhysicalResourceId.of(
          `${p}-${s.slug}-mmdsv2-${createHash("sha256").update(mmdsKey(s.image)).digest("hex").slice(0, 16)}`),
      };
      mmds = new cr.AwsCustomResource(this, `${s.id}MmdsV2`, {
        onCreate: update,
        onUpdate: update,
        // The Lambda-bundled SDK may predate metadataConfiguration and platformVersion, which
        // SDK v3 drops silently. deploy.sh verifies the flag on the live version either way.
        installLatestAwsSdk: true,
        policy: cr.AwsCustomResourcePolicy.fromStatements([
          new iam.PolicyStatement({ actions: ["bedrock-agentcore:UpdateAgentRuntime", "bedrock-agentcore:GetAgentRuntime"], resources: [runtime.attrAgentRuntimeArn] }),
          new iam.PolicyStatement({ actions: ["iam:PassRole"], resources: [s.roleArn],
            conditions: { StringEquals: { "iam:PassedToService": "bedrock-agentcore.amazonaws.com" } } }),
          new iam.PolicyStatement({ actions: ["ec2:DescribeSubnets", "ec2:DescribeSecurityGroups", "ec2:DescribeVpcs"], resources: ["*"] }),
        ]),
      });
      mmds.node.addDependency(runtime);
      // Issue 1049: the update call sends the access point again, so it waits for the same resources as the runtime.
      for (const r of after) mmds.node.addDependency(r);
      liveVersion = mmds.getResponseField("agentRuntimeVersion");
    }

    // CloudFormation's own runtime version of a microVM runtime lacks the flag, so `live` serves the custom resource's
    // version; deploy.sh checks it and hashes its image into the deployment digest. An Instances runtime serves its own.
    // Issue 1247 part B: the version this stack makes, for the deploy to record its protocol and make its `v<N>` before `live` moves to it.
    new CfnOutput(this, `${s.id}Version`, { value: liveVersion, description: "the runtime version this deploy made" });
    // Issue 1343: AgentCore refuses to move an endpoint to a version that is not READY (409), and the version this stack makes is UPDATING for minutes on V2.
    // scripts/lib/deploy.py therefore deploys this stack in two passes: pass 1 holds `live` (liveVersions: the version it serves, or `none` for a runtime
    // without `live`, which leaves the endpoint out; a held number makes the custom resource wait for the endpoint, below), the deploy waits for the new
    // version READY, and pass 2 pins `live` to that version, a literal.
    const held = props.liveVersions?.[s.id];
    if (held !== undefined && held !== "none" && !/^[1-9][0-9]*$/.test(held)) {
      throw new Error(`liveVersions.${s.id} must be a runtime version number or none, got "${held}"`);
    }
    if (held === "none") return runtime;
    const live = new agentcore.CfnRuntimeEndpoint(this, `${s.id}Live`, {
      agentRuntimeId: runtime.attrAgentRuntimeId,
      name: "live",
      agentRuntimeVersion: held ?? liveVersion,
      description: s.endpointDescription,
    });
    // A held number no longer reads the custom resource's answer, so nothing else orders the two: CloudFormation would update them at once, and pass 1's
    // update of `live` (a literal where the template had the answer) could meet the runtime UPDATING after UpdateAgentRuntime. The custom resource waits
    // for the held endpoint, so that update ends before the call starts. The runtime resource itself, changed by a new image, still comes before `live`
    // (its id); whether CloudFormation waits there for READY is not known. Unheld, the endpoint already follows the custom resource.
    if (held !== undefined && mmds) mmds.node.addDependency(live);
    return runtime;
  }
}
