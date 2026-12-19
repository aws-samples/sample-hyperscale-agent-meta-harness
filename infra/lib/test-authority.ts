// Issue 773 part A: the optional `testAuthority` of an accounts.json entry. Pure rules, no read of the accounts file: lib/config.ts parses the key with
// `parseTestAuthority` and lib/app.ts resolves it for the stage with `resolveTestAuthority`. scripts/lib/aws_target.py applies the same rules to the same words
// (infra/test/fixtures/test-authority.json is their one table).
//
//   "testAuthority": {"level": "builders", "account": "<12 digits>", "region": "<Region>"}
//
// The key lets an operator's run of the entry's stage ask for the stage's test-account access (`ham ... --test-account`): the control-api function then
// carries TEST_ACCOUNT_AUTHORITY=builders (lib/stacks/control.ts) and gives the access to an operator principal's start. It is for an entry of role `test`
// only, with the entry's own account and Region, and for a stage whose stated kind is `test` (HAMH_STAGE_KIND). The committed accounts.json carries no such
// key: a generated account file (HAMH_ACCOUNTS_FILE) does. Without the key every template of the stage is what it was before the key existed.

/** The one level of the authority in this part: test machines and builders in the stage's own account (a later part starts them). */
export const TEST_AUTHORITY_LEVEL = "builders";
/** The control-api variable that carries the authority; present only when the stage has it (crates/control-api/src/test_account.rs). */
export const TEST_AUTHORITY_VAR = "TEST_ACCOUNT_AUTHORITY";

export interface TestAuthority {
  level: typeof TEST_AUTHORITY_LEVEL;
  account: string;
  region: string;
}

const KEYS = ["level", "account", "region"];

/**
 * The `testAuthority` an entry names, or a refusal of one sentence that starts with `where` (the place in the file). `entry` is the entry's own role, account
 * and Region: the key is for an entry of role `test`, and its account and Region are the entry's own.
 */
export function parseTestAuthority(raw: unknown, where: string, entry: { role: string; account: string; region: string }): TestAuthority {
  if (raw === null || typeof raw !== "object" || Array.isArray(raw)) {
    throw new Error(`${where}: testAuthority must be an object with level, account and region, like {"level": "${TEST_AUTHORITY_LEVEL}", "account": the entry's own account, "region": the entry's own Region}`);
  }
  if (entry.role !== "test") throw new Error(`${where}: testAuthority is for an entry of role test, and this entry's role is ${entry.role}`);
  const o = raw as Record<string, unknown>;
  if (o.level !== TEST_AUTHORITY_LEVEL) throw new Error(`${where}: testAuthority.level must be ${TEST_AUTHORITY_LEVEL}`);
  if (o.account !== entry.account) throw new Error(`${where}: testAuthority.account must be the entry's own account`);
  if (o.region !== entry.region) throw new Error(`${where}: testAuthority.region must be the entry's own Region`);
  if (Object.keys(o).some((k) => !KEYS.includes(k))) throw new Error(`${where}: testAuthority has the keys level, account and region only`);
  return { level: TEST_AUTHORITY_LEVEL, account: entry.account, region: entry.region };
}

/**
 * Whether the stage of `target` has the test-account authority: `false` for an entry without the key; `true` for an entry with it on a stage whose stated kind
 * (`statedStageKind()`, HAMH_STAGE_KIND) is `test`. The key on any other stage throws in one sentence, so a stage never gets the authority by accident.
 */
export function resolveTestAuthority(target: { testAuthority?: TestAuthority }, stated: string | undefined): boolean {
  if (target.testAuthority === undefined) return false;
  if (stated !== "test") {
    throw new Error(`testAuthority is for a stage of the kind test, and the kind stated for this stage is ${stated ?? "none"} (HAMH_STAGE_KIND)`);
  }
  return true;
}
