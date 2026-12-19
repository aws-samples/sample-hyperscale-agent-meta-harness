import { describe, expect, test } from "vitest";
import { DEFAULT_DELIVERY_THROTTLE_WAIT_S, resolveStageSettings, stageConfig } from "../lib/config.ts";
import { entryOptions } from "../lib/entry.ts";
import { phase2Images, resourcesOf, template } from "./helpers.ts";

// Issue 1413: the stage setting HAMH_DELIVERY_THROTTLE_WAIT_S, the seconds a push-pr call of the repo-gateway may pause for a throttled push or
// CreatePullRequest, summed over both steps. The repo-gateway reads it as the variable of the same name (crates/delivery/src/throttle.rs
// `ThrottleWait::from_lookup`, 0 to 899; unset is 480); the CDK app gives the function the variable only when it differs from 480, so a stage
// that keeps the default has the function's environment of the release before. 900 or more, the function's timeout, is refused at synth.
const FIXTURE_LAMBDA_DIR = new URL("./fixtures/lambda", import.meta.url).pathname;
const ENV = { HAMH_LAMBDA_DIR: FIXTURE_LAMBDA_DIR };

const gatewayEnv = (settings?: { deliveryThrottleWaitS?: string }) => {
  const t = template("direct", "delivery", { ...phase2Images("direct"), ...(settings === undefined ? {} : { settings }) });
  const fns = Object.values(resourcesOf(t, "AWS::Lambda::Function")).map((r) => r.Properties as any);
  const env = (name: string) => fns.find((p) => p.FunctionName === `hamh-direct-${name}`)!.Environment.Variables as Record<string, unknown>;
  return { gateway: env("repo-gateway"), others: [env("bundle-validator"), env("packager")] };
};

describe("i1413: HAMH_DELIVERY_THROTTLE_WAIT_S, the pauses of a throttled push-pr call", () => {
  test("unset, empty and 480, the repo-gateway function gets no variable: the template of the release before", () => {
    const plain = gatewayEnv();
    expect(plain.gateway).not.toHaveProperty("HAMH_DELIVERY_THROTTLE_WAIT_S");
    for (const v of ["", " ", "480"]) {
      expect(gatewayEnv({ deliveryThrottleWaitS: v }).gateway, v).toEqual(plain.gateway);
    }
    expect(resolveStageSettings({}).deliveryThrottleWaitS).toBeUndefined();
    expect(DEFAULT_DELIVERY_THROTTLE_WAIT_S).toBe(480);
  });

  test("120 gives the repo-gateway function 120, and 0 gives 0; the other two functions get nothing", () => {
    for (const v of ["120", "0", "899"]) {
      const env = gatewayEnv({ deliveryThrottleWaitS: v });
      expect(env.gateway).toHaveProperty("HAMH_DELIVERY_THROTTLE_WAIT_S", v);
      for (const o of env.others) expect(o).not.toHaveProperty("HAMH_DELIVERY_THROTTLE_WAIT_S");
    }
    expect(stageConfig("direct", resolveStageSettings({ deliveryThrottleWaitS: " 120 " })).deliveryThrottleWaitS).toBe(120);
  });

  test("900 or more, a word or a sign is refused at synth in one sentence that names the setting and the value", () => {
    for (const bad of ["900", "3600", "ten", "-1", "+5", "1.5", "0120", "99999999999"]) {
      expect(() => resolveStageSettings({ deliveryThrottleWaitS: bad }), bad)
        .toThrow(new RegExp(`^HAMH_DELIVERY_THROTTLE_WAIT_S="${bad.replace(/[+.]/g, "\\$&")}" is not a whole number of seconds from 0 to 899`));
    }
  });

  test("the entry reads the variable of the deploy", () => {
    expect(entryOptions({ ...ENV, HAMH_DELIVERY_THROTTLE_WAIT_S: " 120 " }).settings).toEqual({ deliveryThrottleWaitS: "120" });
  });
});
