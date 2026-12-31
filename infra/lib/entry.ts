// Options for the CLI entry (bin/app.ts), the only place the app reads the environment.
// scripts/deploy.sh sets HAMH_LAMBDA_DIR to the cargo-lambda output, HAMH_WORKER_IMAGE and
// HAMH_DELIVERY_IMAGE to the digest-pinned images (unset or empty: that image's phase 1) and
// HAMH_WORKER_REVISION (default 0) to the stage's worker revision; synth checks pass test/fixtures/lambda.
// HAMH_RESEARCH_PROVIDER, HAMH_UTILITY_MODEL, HAMH_UTILITY_PURPOSES, HAMH_TOOLS_MODE, HAMH_COMPUTE_INSTANCES and HAMH_WORK_TREE_EFS are optional (below).
// Every variable is read through lib/env.ts, which also answers to the name it had before the rename for the compatibility window (COMPAT-CAH).
// There is no silent fallback: a deploy without the real Lambda directory once shipped the fixture as a worker-api.
import { existsSync } from "node:fs";
import { join } from "node:path";
import type { BuildOptions } from "./app.ts";
import { lookupEnv, resolveEnv } from "./env.ts";
import {
  LAMBDAS, REGION, RESEARCH_PROVIDERS, type ResearchProvider, resolveComputeInstances, resolveResearchAlarms, resolveStageSettings, resolveTestStorageRefusal, resolveToolsMode, statedStageKind,
  resolveUtilityModel, resolveUtilityPurposes, resolveWorkTreeEfs, DEFAULT_STAGE_NAME, resolveStageName, type StageSettingsRaw, TARGET, trimSetting,
} from "./config.ts";

export function entryOptions(env: Record<string, string | undefined>): BuildOptions {
  const lambda = resolveEnv(env, "LAMBDA_DIR");
  const lambdaDir = lambda.value;
  if (!lambdaDir) {
    throw new Error("HAMH_LAMBDA_DIR is required: the cargo-lambda output directory (scripts/deploy.sh sets it; synth checks use infra/test/fixtures/lambda)");
  }
  const workerRevision = resolveEnv(env, "WORKER_REVISION");
  const revision = workerRevision.value ?? "0";
  if (!/^(0|[1-9][0-9]*)$/.test(revision)) {
    throw new Error(`${workerRevision.name} must be a non-negative integer, got "${revision}"`);
  }
  const context = JSON.parse(env.CDK_CONTEXT_JSON ?? "{}") as { stage?: string; liveVersions?: string };
  // Issue 1247 part B and issue 1343: `cdk -c liveVersions=<json>` (scripts/lib/deploy.py `deploy_runtimes`): the version each runtime's `live` stays on for one pass, or `none`.
  const liveVersions = context.liveVersions === undefined ? undefined : JSON.parse(String(context.liveVersions)) as Record<string, string>;
  // Issue 1168: the stage name, `HAMH_STAGE_NAME` or the context `stage` (`cdk -c stage=<name>`, which scripts/deploy.sh and scripts/teardown.sh pass); unset is direct.
  // cdk.json gives every call the context `stage: direct`, the default, so that word in the context gives way to the variable. Another name in the context and a
  // different name in the variable stop the synth by name, so a deploy never builds one stage under the name of another.
  const stageSetting = resolveEnv(env, "STAGE_NAME");
  const named = trimSetting(stageSetting.value ?? "");
  const fromContext = context.stage === undefined ? "" : resolveStageName(String(context.stage), "the CDK context stage");
  const stage = resolveStageName(named === "" ? fromContext : named, stageSetting.name);
  if (named !== "" && fromContext !== "" && fromContext !== DEFAULT_STAGE_NAME && fromContext !== stage) {
    throw new Error(`${stageSetting.name}=${stage} and the CDK context stage=${fromContext} name two stages; give one name`);
  }
  // The binaries of the stage: worker-api, control-api, run-session and the two research functions.
  for (const name of LAMBDAS) {
    if (!existsSync(join(lambdaDir, name, "bootstrap"))) {
      throw new Error(`${lambda.name} ${lambdaDir} has no ${name}/bootstrap`);
    }
  }
  // The research route's search provider; absent or empty keeps the default. Validated here by name; whether the stage may
  // use it (fixture is for test stages only) is judged when the app is built.
  const providerSetting = resolveEnv(env, "RESEARCH_PROVIDER");
  const provider = providerSetting.value ?? "";
  if (provider !== "" && !(RESEARCH_PROVIDERS as readonly string[]).includes(provider)) {
    throw new Error(`${providerSetting.name} must be one of ${RESEARCH_PROVIDERS.join(", ")}, got "${provider}"`);
  }
  // The utility model of the run names (crates/ham-core/assets/utility-models.json). Absent or blank keeps the catalog default, `off` removes
  // the grant, an id or alias selects a row. Resolved here for the stage Region so that a bad word stops the deploy by name before any stack is
  // built; the app resolves the same word again.
  const utility = (lookupEnv(env, "UTILITY_MODEL") ?? "").trim();
  const utilityModel = resolveUtilityModel(utility, REGION);
  // The purposes the utility model serves (a comma list of run-name, run-tags, prompt-help, tag-synonyms and risk-score). Absent or blank means every purpose the catalog row has a smoke
  // record for; a word that is no purpose, or a purpose with no record, stops the deploy by name here as well.
  const purposes = (lookupEnv(env, "UTILITY_PURPOSES") ?? "").trim();
  resolveUtilityPurposes(purposes, utilityModel);
  // The stage setting of the tool layer. Absent or blank keeps the default (off, no option); `off` or `on` in any letter case selects it; any other word
  // stops the deploy here by name, before a stack is built. The app resolves the same word again.
  const tools = trimSetting(lookupEnv(env, "TOOLS_MODE") ?? "");
  resolveToolsMode(tools);
  // The Tavily key alarms. Absent or empty keeps the default; a bad value stops the deploy here by name.
  const alarms = trimSetting(lookupEnv(env, "TAVILY_ALARMS") ?? "");
  const maxAge = trimSetting(lookupEnv(env, "TAVILY_KEY_MAX_AGE_DAYS") ?? "");
  const topic = trimSetting(lookupEnv(env, "RESEARCH_ALARM_TOPIC_ARN") ?? "");
  resolveResearchAlarms({ alarms, maxKeyAgeDays: maxAge, topicArn: topic });
  // The Instances compute type is an opt-in of the deploy. Absent or blank keeps it off; `off` or `on` in any letter case selects it; any other word stops the deploy
  // here by name. The app resolves the same word again.
  const instances = trimSetting(lookupEnv(env, "COMPUTE_INSTANCES") ?? "");
  resolveComputeInstances(instances);
  // The switch of the live test row of the storage notice, an input of one deploy of a test stage. Absent or blank adds no option; `on` without the
  // kind `test` stated in the same environment (HAMH_STAGE_KIND), and any other word, stops the deploy here by name. The app resolves the same word again.
  const testStorageRefusal = trimSetting(lookupEnv(env, "TEST_STORAGE_REFUSAL") ?? "");
  resolveTestStorageRefusal(testStorageRefusal, statedStageKind(env));
  // Issue 1049: the EFS work tree of a test stage, a kept stage setting. Absent or blank adds no option; `on` without the kind `test` stated in the same environment
  // (HAMH_STAGE_KIND) or without the role `test` of the selected account entry, and any other word, stops the deploy here by name. The app resolves the same word again.
  const workTreeEfs = trimSetting(lookupEnv(env, "WORK_TREE_EFS") ?? "");
  resolveWorkTreeEfs(workTreeEfs, statedStageKind(env), TARGET.role);
  // The stage settings that were constants (log retention, the pull request check, the machine of the Instances part). Absent or blank keeps the old value;
  // a value outside its range stops the deploy here by name. The app resolves the same words again.
  const words: StageSettingsRaw = {};
  for (const [member, suffix] of [
    ["logRetentionDays", "LOG_RETENTION_DAYS"], ["providerSilenceS", "PROVIDER_SILENCE_S"], ["prCheckMinutes", "PR_CHECK_MINUTES"], ["prCheckCompute", "PR_CHECK_COMPUTE"], ["prCheckThrottleWaitS", "PR_CHECK_THROTTLE_WAIT_S"], ["instancesTypes", "INSTANCES_TYPES"],
    ["instancesRootFreeGiB", "INSTANCES_ROOT_FREE_GIB"], ["instancesWorkspaceGiB", "INSTANCES_WORKSPACE_GIB"], ["instancesLifetimeS", "INSTANCES_LIFETIME_S"],
    ["instancesIdleS", "INSTANCES_IDLE_S"], ["vpcCidr", "VPC_CIDR"], ["releaseLabelReadMs", "RELEASE_LABEL_READ_MS"],
    ["deliveryWorkflowFiles", "DELIVERY_WORKFLOW_FILES"], ["deliveryThrottleWaitS", "DELIVERY_THROTTLE_WAIT_S"],
    ["secretRepairHistory", "SECRET_REPAIR_HISTORY"],
  ] as const) {
    const word = trimSetting(lookupEnv(env, suffix) ?? "");
    if (word !== "") words[member] = word;
  }
  resolveStageSettings(words);
  return {
    stage, lambdaDir, workerImage: lookupEnv(env, "WORKER_IMAGE") || undefined, workerRevision: Number(revision),
    deliveryImage: lookupEnv(env, "DELIVERY_IMAGE") || undefined,
    ...(provider === "" ? {} : { researchProvider: provider as ResearchProvider }),
    ...(utility === "" ? {} : { utilityModel: utility }),
    ...(purposes === "" ? {} : { utilityPurposes: purposes }),
    ...(tools === "" ? {} : { toolsMode: tools }),
    ...(alarms === "" ? {} : { tavilyAlarms: alarms }),
    ...(maxAge === "" ? {} : { tavilyKeyMaxAgeDays: maxAge }),
    ...(topic === "" ? {} : { researchAlarmTopicArn: topic }),
    ...(instances === "" ? {} : { computeInstances: instances }),
    ...(testStorageRefusal === "" ? {} : { testStorageRefusal }),
    ...(workTreeEfs === "" ? {} : { workTreeEfs }),
    ...(Object.keys(words).length === 0 ? {} : { settings: words }),
    ...(liveVersions === undefined ? {} : { liveVersions }),
  };
}
