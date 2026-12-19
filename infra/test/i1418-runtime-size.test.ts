// Issue 1418: the stage setting HAMH_RUNTIME_SIZE gives the microVM worker runtime an AgentCore V2 resource configuration (`resourceConfigurations: [{ minimumMemoryInMiB }]`
// of UpdateAgentRuntime). lib/config.ts `resolveRuntimeSize` takes 1024, 2048, 4096, 8192 or none on V2; unset, `default` and none send nothing (AgentCore's default
// session of 2 vCPU and 8 GB; issue 1418). On V1 only unset, none and `default` pass. The runtimes stack sends the size in the create and the update of the custom resource, keys its physical id on the platform and the
// size (a V1 stage keeps the id it had), and gives the microVM runtime AGENTD_DIRECT_CARGO_JOBS, the size's peak vCPU, only when a size is sent.
import { createHash } from "node:crypto";
import { describe, expect, test, vi } from "vitest";
import { withCdkJsonContext } from "./helpers.ts";
import { THREE_ACCOUNTS as DOC, withEnv, writeAccountsFile } from "./accounts-three.ts";

const ENTRY = DOC.accounts[1];
const IMAGE = `${ENTRY.account}.dkr.ecr.${ENTRY.region}.amazonaws.com/hamh-direct-worker-python@sha256:${"a".repeat(64)}`;

interface Built {
  /** The create and the update call of the microVM runtime's custom resource, as the template holds them. */
  calls: string[];
  /** The physical id the custom resource reports, from its create and its update call. */
  ids: string[];
  /** AGENTD_DIRECT_CARGO_JOBS of the microVM runtime resource, and inside the two calls; undefined where it is absent. */
  jobs: (string | undefined)[];
}

/** The runtimes stack of the active entry with the platform and size settings `platform` and `size` (undefined: unset). */
function built(platform: string | undefined, size: string | undefined): Promise<Built> {
  return withEnv({ HAMH_ACCOUNTS_FILE: writeAccountsFile(DOC), HAMH_AWS_PROFILE: undefined, HAMH_COMPUTE_INSTANCES: undefined, HAMH_RUNTIME_PLATFORM: platform,
    HAMH_RUNTIME_SIZE: size, HAMH_NO_DEPRECATION_NOTICES: "1" }, async () => {
    vi.resetModules();
    const { buildApp } = await import("../lib/app.ts");
    const { Template } = await import("aws-cdk-lib/assertions");
    const delivery = IMAGE.replace("worker-python", "delivery");
    const app = withCdkJsonContext(() => buildApp({ stage: "direct", workerImage: IMAGE, deliveryImage: delivery }));
    const runtimes = (app.node.children as any[]).find((c) => c.stackName === "hamh-direct-runtimes");
    const resources = Object.values(Template.fromStack(runtimes).toJSON().Resources) as any[];
    const crs = resources.filter((r) => r.Type === "Custom::AWS");
    expect(crs).toHaveLength(1);
    const calls = [JSON.stringify(crs[0].Properties.Create), JSON.stringify(crs[0].Properties.Update)];
    const ids = calls.map((c) => /\\"physicalResourceId\\":\{\\"id\\":\\"([^\\]+)\\"/.exec(c)?.[1] ?? "none");
    const micro = resources.filter((r) => r.Type === "AWS::BedrockAgentCore::Runtime");
    expect(micro).toHaveLength(1);
    const jobs = [micro[0].Properties.EnvironmentVariables?.AGENTD_DIRECT_CARGO_JOBS as string | undefined,
      ...calls.map((c) => /\\"AGENTD_DIRECT_CARGO_JOBS\\":\\"([0-9]+)\\"/.exec(c)?.[1])];
    return { calls, ids, jobs };
  });
}

/** lib/config.ts loaded afresh with neither size nor platform set, so a module that an earlier case's synth left failed is not the one read. */
function config(): Promise<typeof import("../lib/config.ts")> {
  return withEnv({ HAMH_ACCOUNTS_FILE: writeAccountsFile(DOC), HAMH_AWS_PROFILE: undefined, HAMH_RUNTIME_PLATFORM: undefined, HAMH_RUNTIME_SIZE: undefined,
    HAMH_NO_DEPRECATION_NOTICES: "1" }, async () => {
    vi.resetModules();
    return await import("../lib/config.ts");
  });
}

/** The minimumMemoryInMiB of each call, or "none" for a call without resourceConfigurations. */
const sizes = (b: Built) => b.calls.map((c) => {
  if (!c.includes("resourceConfigurations")) return "none";
  const m = /\\"resourceConfigurations\\":\[\{\\"minimumMemoryInMiB\\":([0-9]+)\}\]/.exec(c);
  return m ? Number(m[1]) : "malformed";
});

/** The physical id a stage had before issue 1418: keyed on the image alone. */
const IMAGE_ONLY_ID = `hamh-direct-worker-python-mmdsv2-${createHash("sha256").update(IMAGE).digest("hex").slice(0, 16)}`;

describe("issue 1418: HAMH_RUNTIME_SIZE, the V2 resource configuration of the microVM worker runtime", () => {
  test("i1418_the resolver gives no size when unset, default or none, the set size on V2, and nothing on V1", async () => {
    const { resolveRuntimeSize, RUNTIME_SIZE_PEAK_VCPUS } = await config();
    expect(RUNTIME_SIZE_PEAK_VCPUS).toEqual({ 1024: 1, 2048: 2, 4096: 4, 8192: 8 });
    for (const unset of [undefined, "", " \t", "default", " default "]) {
      expect(resolveRuntimeSize(unset, "V2"), String(unset)).toBe("none");
      expect(resolveRuntimeSize(unset, "V1"), String(unset)).toBe("none");
    }
    for (const n of [1024, 2048, 4096, 8192]) {
      expect(resolveRuntimeSize(String(n), "V2")).toBe(n);
      expect(resolveRuntimeSize(` ${n}\t`, "V2")).toBe(n);
    }
    expect(resolveRuntimeSize("none", "V2")).toBe("none");
    expect(resolveRuntimeSize("none", "V1")).toBe("none");
  });

  test("i1418_a size on V1 stops the synth with one sentence that names the setting and says it needs V2", async () => {
    const { resolveRuntimeSize } = await config();
    for (const n of ["1024", "2048", "4096", "8192"]) {
      expect(() => resolveRuntimeSize(n, "V1"), n).toThrow(new RegExp(`^HAMH_RUNTIME_SIZE=${n} needs the runtime platform V2[^.]*\\.$`));
    }
    await expect(built("V1", "4096")).rejects.toThrow(/HAMH_RUNTIME_SIZE=4096 needs the runtime platform V2/);
    await expect(built(undefined, "8192")).rejects.toThrow(/HAMH_RUNTIME_SIZE=8192 needs the runtime platform V2/);
  });

  test("i1418_a value not in the list stops the synth and names the setting and the values", async () => {
    const { resolveRuntimeSize } = await config();
    for (const bad of ["3000", "16384", "0", "-1", "08192", "8192MiB", "8 GB", "NONE", "None", "off", "V2", "4096,8192", "1e3"]) {
      for (const platform of ["V1", "V2"] as const) {
        expect(() => resolveRuntimeSize(bad, platform), `${bad} on ${platform}`)
          .toThrow(/HAMH_RUNTIME_SIZE=".*" is not a runtime size: 1024, 2048, 4096, 8192 or none/);
      }
    }
    await expect(built("V2", "3000")).rejects.toThrow(/HAMH_RUNTIME_SIZE="3000" is not a runtime size/);
  });

  test("i1418_V1 sends no resource configuration, no cargo jobs variable, and keeps the physical id keyed on the image", async () => {
    for (const size of [undefined, "none", "default"]) {
      const v1 = await built(undefined, size);
      expect(sizes(v1), String(size)).toEqual(["none", "none"]);
      expect(v1.ids, String(size)).toEqual([IMAGE_ONLY_ID, IMAGE_ONLY_ID]);
      expect(v1.jobs, String(size)).toEqual([undefined, undefined, undefined]);
    }
    const explicit = await built("V1", undefined);
    expect(sizes(explicit)).toEqual(["none", "none"]);
    expect(explicit.ids).toEqual([IMAGE_ONLY_ID, IMAGE_ONLY_ID]);
  });

  test("i1418_V2 with the setting unset sends no resourceConfigurations and no AGENTD_DIRECT_CARGO_JOBS", async () => {
    const unset = await built("V2", undefined);
    expect(sizes(unset)).toEqual(["none", "none"]);
    for (const call of unset.calls) {
      expect(call).not.toContain("resourceConfigurations");
      expect(call).not.toContain("AGENTD_DIRECT_CARGO_JOBS");
      expect(call).toContain('\\"platformVersion\\":\\"V2\\"');
    }
    expect(unset.jobs).toEqual([undefined, undefined, undefined]);
  });

  test("i1418_V2 sends a size only when the setting names one, in the create and the update", async () => {
    expect(sizes(await built("V2", undefined))).toEqual(["none", "none"]);
    expect(sizes(await built("V2", "default"))).toEqual(["none", "none"]);
    for (const n of [1024, 2048, 4096, 8192]) expect(sizes(await built("V2", String(n))), String(n)).toEqual([n, n]);
    expect(sizes(await built("V2", "none"))).toEqual(["none", "none"]);
    // The rest of the call stays the whole configuration: UpdateAgentRuntime replaces all of it.
    for (const call of (await built("V2", "4096")).calls) {
      for (const needle of ["updateAgentRuntime", '\\"platformVersion\\":\\"V2\\"', '\\"requireMMDSV2\\":true', '\\"networkMode\\":\\"VPC\\"', "/mnt/workspace"]) {
        expect(call).toContain(needle);
      }
    }
  });

  test("i1418_the physical id changes when the size or the platform changes", async () => {
    const ids = new Map<string, string>();
    for (const [platform, size] of [["V2", undefined], ["V2", "4096"], ["V2", "1024"], ["V2", "2048"], ["V2", "8192"]] as const) {
      const b = await built(platform, size);
      expect(b.ids[0]).toBe(b.ids[1]);
      expect(b.ids[0]).toMatch(/^hamh-direct-worker-python-mmdsv2-[0-9a-f]{16}$/);
      ids.set(`${platform}/${size}`, b.ids[0]);
    }
    expect(new Set(ids.values()).size, JSON.stringify([...ids])).toBe(5);
    for (const id of ids.values()) expect(id).not.toBe(IMAGE_ONLY_ID);
    // unset, `default` and none are the same size (none), so the same id
    expect((await built("V2", "default")).ids[0]).toBe(ids.get("V2/undefined"));
    expect((await built("V2", "none")).ids[0]).toBe(ids.get("V2/undefined"));
  });

  test("i1418_the engine's cargo jobs follow the size's peak vCPU (1, 2, 4, 8), only when a size is sent", async () => {
    for (const [size, jobs] of [["1024", "1"], ["2048", "2"], ["4096", "4"], ["8192", "8"]] as const) {
      expect((await built("V2", size)).jobs, String(size)).toEqual([jobs, jobs, jobs]);
    }
    for (const none of [undefined, "default", "none"]) expect((await built("V2", none)).jobs, String(none)).toEqual([undefined, undefined, undefined]);
  });
});
