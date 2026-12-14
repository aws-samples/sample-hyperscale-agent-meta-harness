import { describe, expect, test } from "vitest";
import { Template } from "aws-cdk-lib/assertions";
import { buildApp } from "../lib/app.ts";
import { ACCOUNT, REGION } from "../lib/config.ts";

// Issue 1343, the review of its first change: pass 1 of scripts/lib/deploy.py (every deploy of the runtimes stack with a worker image) holds `live` on the
// version it serves, a literal, so the endpoint no longer reads the MmdsV2 custom resource's answer. Without an order of their own, CloudFormation would
// update the endpoint and the custom resource at once, and the endpoint's update could meet the runtime UPDATING after the custom resource's
// UpdateAgentRuntime. In the held-number form the custom resource therefore depends on the held endpoint: the endpoint's update ends before that call
// starts. A runtime with no `live` (held none) has no endpoint to wait for, and the unheld form already orders them the other way (the endpoint reads
// the custom resource's answer).
const IMAGE = `${ACCOUNT}.dkr.ecr.${REGION}.amazonaws.com/hamh-direct-worker-python@sha256:` + "a".repeat(64);

function runtimes(liveVersions?: Record<string, string>, computeInstances = "off"): Record<string, any> {
  const app = buildApp({ stage: "direct", workerImage: IMAGE, computeInstances, ...(liveVersions ? { liveVersions } : {}) });
  const stack = app.node.children.find((c: any) => c.stackName === "hamh-direct-runtimes") as any;
  return Template.fromStack(stack).toJSON().Resources;
}

const dependsOn = (r: any): string[] => (r.DependsOn === undefined ? [] : [r.DependsOn].flat());

/** The resources of the custom resource of runtime `id` (its Custom::AWS call and its policy), by logical id. */
function mmds(resources: Record<string, any>, id: string): [string, any][] {
  return Object.entries(resources).filter(([lid]) => lid.startsWith(`${id}MmdsV2`));
}

function call(resources: Record<string, any>, id: string): any {
  const calls = mmds(resources, id).filter(([, r]) => r.Type === "Custom::AWS");
  expect(calls.length, `${id}: one MmdsV2 call`).toBe(1);
  return calls[0][1];
}

describe("d1343fix: the MmdsV2 custom resource waits for the held live endpoint", () => {
  test("d1343fix_ with a held version the MmdsV2 call depends on WorkerPythonLive", () => {
    const r = runtimes({ WorkerPython: "149" });
    expect(r.WorkerPythonLive.Properties.AgentRuntimeVersion).toBe("149");
    expect(dependsOn(call(r, "WorkerPython"))).toContain("WorkerPythonLive");
    // the endpoint itself still waits on nothing but the runtime: no cycle
    for (const [lid] of mmds(r, "WorkerPython")) expect(dependsOn(r.WorkerPythonLive), lid).not.toContain(lid);
  });

  test("d1343fix_ with held none the MmdsV2 call has no endpoint to wait for", () => {
    const r = runtimes({ WorkerPython: "none" });
    expect(r.WorkerPythonLive).toBeUndefined();
    expect(dependsOn(call(r, "WorkerPython"))).not.toContain("WorkerPythonLive");
  });

  test("d1343fix_ without a hold the endpoint follows the MmdsV2 answer and the call does not wait for it", () => {
    const r = runtimes();
    expect(JSON.stringify(r.WorkerPythonLive.Properties.AgentRuntimeVersion)).toContain("WorkerPythonMmdsV2");
    expect(dependsOn(call(r, "WorkerPython"))).not.toContain("WorkerPythonLive");
  });

  test("d1343fix_ the Instances runtime has no MmdsV2 custom resource, so its held live needs no order of its own", () => {
    const r = runtimes({ WorkerPython: "3", WorkerPythonInstances: "5" }, "on");
    expect(mmds(r, "WorkerPythonInstances")).toEqual([]);
    expect(r.WorkerPythonInstancesLive.Properties.AgentRuntimeVersion).toBe("5");
    expect(dependsOn(call(r, "WorkerPython"))).toContain("WorkerPythonLive");
    expect(dependsOn(call(r, "WorkerPython"))).not.toContain("WorkerPythonInstancesLive");
  });
});
