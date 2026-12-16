// Issue 551: `RUN_SUPPORTED_MODELS` of lib/config.ts names only models the product can select: each entry is the `id` of a row of
// engine/catalog/models.json with a smoke record (control-api refuses every other id). The comment above the declaration says what reads
// the list, so each file it names exists.
import { existsSync, readFileSync } from "node:fs";
import { describe, expect, test } from "vitest";
import { RUN_SUPPORTED_MODELS } from "../lib/config.ts";

const REPO = new URL("../../", import.meta.url);
const catalog = JSON.parse(readFileSync(new URL("engine/catalog/models.json", REPO), "utf8"));
const smoked = new Set(
  (catalog.models as any[])
    .filter((m) => typeof m.smokeRecordId === "string" && m.smokeRecordId.trim() !== "")
    .map((m) => m.id as string),
);
const configText = () => readFileSync(new URL("infra/lib/config.ts", REPO), "utf8");

/** The doc comment right above the declaration of RUN_SUPPORTED_MODELS. */
function commentAbove(text: string): string {
  const at = text.indexOf("export const RUN_SUPPORTED_MODELS");
  const start = text.lastIndexOf("/**", at);
  const end = text.indexOf("*/", start);
  expect(at, "the declaration is in config.ts").toBeGreaterThan(0);
  expect(start >= 0 && end > start && end < at, "a doc comment ends right above the declaration").toBe(true);
  return text.slice(start, end);
}

describe("issue 551: the supported models", () => {
  test("i551_ every supported model is the id of a catalog row with a smoke record", () => {
    for (const id of RUN_SUPPORTED_MODELS) {
      expect(smoked.has(id), `${id} is a catalog id with a smokeRecordId`).toBe(true);
    }
  });

  test("i551_ the Z.ai entry is the catalog's GLM row, and the unlisted zai.glm-5 is gone", () => {
    expect(RUN_SUPPORTED_MODELS).toContain("us.zai.glm-5.3");
    expect(RUN_SUPPORTED_MODELS).not.toContain("zai.glm-5");
    expect(RUN_SUPPORTED_MODELS.length).toBe(new Set(RUN_SUPPORTED_MODELS).size);
  });

  test("i551_ each file the comment above the declaration names exists", () => {
    const paths = commentAbove(configText()).match(/[A-Za-z0-9_.-]+(?:\/[A-Za-z0-9_.-]+)+\.(?:rs|ts|py|sh|json)/g) ?? [];
    for (const p of paths) {
      expect(existsSync(new URL(p.startsWith("test/") || p.startsWith("lib/") ? `infra/${p}` : p, REPO)), `${p} exists`).toBe(true);
    }
  });
});
