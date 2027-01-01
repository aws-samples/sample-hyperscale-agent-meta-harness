// Issue 1502: a run may call its model in any Region its catalog row lists. The worker's role, the network allowlist and the inference Regions of the
// dispatcher's session policy cover each of them, and none covers a Region outside the inference Regions.
import { readFileSync } from "node:fs";
import { describe, expect, test } from "vitest";
import { INFERENCE_REGIONS } from "../lib/config.ts";
import { egressDomains } from "../lib/stacks/network.ts";
import { template } from "./helpers.ts";

const read = (path: string) => readFileSync(new URL(`../../${path}`, import.meta.url), "utf8");
const rows = JSON.parse(read("engine/catalog/models.json")).models as any[];
const catalog = new Set<string>(rows.flatMap((m) => [m, ...(m.moreRegions ?? []), ...(m.alternateRoutes ?? [])]).map((r) => r.region));
const inference = [...INFERENCE_REGIONS].sort();

describe("issue 1502: the Regions a run may call its model in", () => {
  test("i1502 every Region of the catalog is an inference Region, and the dispatcher holds the same list", () => {
    expect(catalog.size).toBeGreaterThan(0);
    for (const region of catalog) expect(inference).toContain(region);
    const list = /INFERENCE_REGIONS: \[&str; \d+\] = \[([^\]]*)\]/.exec(read("crates/dispatcher/src/stage.rs"))![1]!;
    expect([...list.matchAll(/"([^"]+)"/g)].map((m) => m[1]).sort()).toEqual(inference);
  });

  test("i1502 the network allowlist reaches Bedrock in each inference Region but the home one, which has an endpoint, and in no other", () => {
    for (const home of INFERENCE_REGIONS) {
      const open = egressDomains(home).flatMap((d) => /^bedrock-runtime\.(.+)\.amazonaws\.com$/.exec(d)?.[1] ?? []);
      expect([...open, home].sort()).toEqual(inference);
    }
  });

  test("i1502 the worker's role names inference profiles in each inference Region and in no other", () => {
    const text = JSON.stringify(template("direct", "security").toJSON());
    const found = [...text.matchAll(/arn:aws:bedrock:([a-z0-9-]+):\d+:inference-profile\//g)].map((m) => m[1]);
    expect([...new Set(found)].sort()).toEqual(inference);
  });
});
