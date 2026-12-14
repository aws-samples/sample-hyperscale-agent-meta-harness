import { describe, expect, test } from "vitest";
import { Template } from "aws-cdk-lib/assertions";
import { buildApp } from "../lib/app.ts";
import { ACCOUNT, REGION } from "../lib/config.ts";
import { resourcesOf } from "./helpers.ts";

// Issue 1343: scripts/lib/deploy.py deploys the runtimes stack in two passes whenever it has a worker image. Pass 1 holds each runtime's `live` endpoint
// (the CDK context liveVersions): on the version it serves, or, for a runtime that has no `live` yet, with the word `none`, which leaves the endpoint out, so
// no endpoint is made on a version that is not READY. The deploy waits for the new version READY, then pass 2 pins `live` to that version.
const IMAGE = `${ACCOUNT}.dkr.ecr.${REGION}.amazonaws.com/hamh-direct-worker-python@sha256:` + "a".repeat(64);

function runtimes(liveVersions?: Record<string, string>, computeInstances = "off"): Template {
  const app = buildApp({ stage: "direct", workerImage: IMAGE, computeInstances, ...(liveVersions ? { liveVersions } : {}) });
  return Template.fromStack(app.node.children.find((c: any) => c.stackName === "hamh-direct-runtimes") as any);
}

const endpoints = (t: Template) => Object.entries(resourcesOf(t, "AWS::BedrockAgentCore::RuntimeEndpoint")) as [string, any][];

describe("issue 1343: the held forms of live", () => {
  test("pass 1 of a runtime without live leaves the endpoint out and keeps the rest of the stack", () => {
    const held = runtimes({ WorkerPython: "none" });
    expect(endpoints(held).map(([id]) => id)).toEqual([]);
    const a = runtimes().toJSON();
    const b = held.toJSON();
    for (const [id, r] of Object.entries(a.Resources)) if (id !== "WorkerPythonLive") expect(b.Resources[id], id).toEqual(r);
    // the version the stack makes is still an output, for the deploy to wait on
    expect(b.Outputs.WorkerPythonVersion).toEqual(a.Outputs.WorkerPythonVersion);
  });

  test("a held live is pinned to the held version, a literal, and never to the custom resource's answer", () => {
    const held = runtimes({ WorkerPython: "149" });
    const [[id, live]] = endpoints(held);
    expect(id).toBe("WorkerPythonLive");
    expect(live.Properties.AgentRuntimeVersion).toBe("149");
    expect(JSON.stringify(live)).not.toContain("MmdsV2");
  });

  test("the Instances runtime takes the same held forms", () => {
    const none = runtimes({ WorkerPython: "3", WorkerPythonInstances: "none" }, "on");
    expect(endpoints(none).map(([id, e]) => [id, e.Properties.AgentRuntimeVersion])).toEqual([["WorkerPythonLive", "3"]]);
    const pinned = runtimes({ WorkerPython: "3", WorkerPythonInstances: "5" }, "on");
    expect(Object.fromEntries(endpoints(pinned).map(([id, e]) => [id, e.Properties.AgentRuntimeVersion]))).toEqual({ WorkerPythonLive: "3", WorkerPythonInstancesLive: "5" });
  });

  test("a held value is a version number or none", () => {
    for (const bad of ["07", "None", "", "0", "v3"]) {
      expect(() => runtimes({ WorkerPython: bad }), bad).toThrow(/runtime version number or none/);
    }
  });
});
