import { readFileSync } from "node:fs";
import { describe, expect, test } from "vitest";
import * as config from "../lib/config.ts";

// Issue 1168 review, finding 1: a stage name is never the first word of a name that is no stage's.
// The cases are one table, scripts/tests/fixtures/stage-name-cases.json, which every copy of the rule is tested with
// (scripts/tests/test_stage_name_reserved.py finds the words in the repository's sources).
const CASES = JSON.parse(readFileSync(new URL("../../scripts/tests/fixtures/stage-name-cases.json", import.meta.url), "utf8"));
const message = (word: string): string => CASES.message.replaceAll("{word}", word);

describe("the reserved first words", () => {
  test("the list of the CDK app is the case table", () => {
    expect((config as Record<string, unknown>).RESERVED_STAGE_WORDS).toEqual(CASES.reserved);
  });

  test("each reserved word is refused with the message that names it, and qa2 is accepted", () => {
    for (const word of CASES.reserved as string[]) {
      expect(() => config.resolveStageName(word), word).toThrow(message(word));
      expect(() => config.resolveStageName(word, "the CDK context stage"), word).toThrow(message(word));
    }
    for (const word of CASES.accept as string[]) expect(config.resolveStageName(word)).toBe(word);
    for (const word of [...CASES.malformed, ...CASES.earlier] as string[]) expect(() => config.resolveStageName(word), word).toThrow(/stage name/);
  });
});
