import { existsSync, rmSync } from "node:fs";
import { App, CfnResource, Stack, Validations } from "aws-cdk-lib";
import type { IPolicyValidationContext, IPolicyValidationPlugin, PolicyValidationPluginReport } from "aws-cdk-lib";
import { CfnPolicy } from "aws-cdk-lib/aws-iam";
import { AwsSolutionsChecks } from "cdk-nag";
import type { IConstruct } from "constructs";
import { describe, expect, test } from "vitest";
import { buildApp } from "../lib/app.ts";
import { ACCOUNT, REGION, REMOTE_INFERENCE_REGIONS } from "../lib/config.ts";
import { EARLIER_REPOSITORY_PREFIX } from "./earlier-names.ts";
import { phase2Images } from "./helpers.ts";
import { I478_ACKNOWLEDGEMENTS, type I478Ack } from "./i478-cdk-nag-acks.ts";

// Issue 478: cdk-nag's AwsSolutions checks run over the nine stacks of stage `direct` with every phase-2 resource present (the stage app that
// `cdk synth` and a deploy build). cdk-nag 3.x registers its pack as a CDK validation plugin (`Validations.of(app).addPlugins`) and honours an
// acknowledgement recorded with `Validations.of(construct).acknowledge` on the resource or an ancestor.

type I478Finding = { id: string; path: string; severity: string };

/** Keeps the report of the pack the synth runs, so the findings are read as data and not parsed out of the error text. */
class I478Recorder implements IPolicyValidationPlugin {
  readonly name: string;
  report?: PolicyValidationPluginReport;
  constructor(private readonly pack: AwsSolutionsChecks) {
    this.name = pack.name;
  }
  validate(context: IPolicyValidationContext): PolicyValidationPluginReport {
    this.report = this.pack.validate(context);
    return this.report;
  }
}

/** Replaces the placeholders of the table with the account, the home Region and the two other inference Regions the app is built for, and the earlier repository prefix. */
const i478Concrete = (text: string): string =>
  text.replaceAll("<account>", ACCOUNT).replaceAll("<region>", REGION).replaceAll("<region-2>", REMOTE_INFERENCE_REGIONS[0])
    .replaceAll("<region-3>", REMOTE_INFERENCE_REGIONS[1]).replaceAll("<earlier-repo-prefix>", EARLIER_REPOSITORY_PREFIX);

function i478ConstructsByPath(app: App): Map<string, IConstruct> {
  return new Map(app.node.findAll().map((c) => [c.node.path, c] as const));
}

/** Records each entry with the CDK's own acknowledgement API on the construct its path names. An unknown path throws. */
function i478Acknowledge(app: App, table: readonly I478Ack[]): void {
  const byPath = i478ConstructsByPath(app);
  for (const ack of table) {
    const target = byPath.get(i478Concrete(ack.path));
    if (!target) throw new Error(`i478: no construct at ${ack.path}`);
    Validations.of(target).acknowledge({ id: i478Concrete(ack.id), reason: ack.reason });
  }
}

/** Adds the AwsSolutions pack the way cdk-nag 3.x attaches it, synthesizes, removes the cloud assembly the App made in a temp folder of its own (`app.outdir`), and returns every finding left unacknowledged. */
function i478Findings(app: App): I478Finding[] {
  const recorder = new I478Recorder(new AwsSolutionsChecks(app));
  Validations.of(app).addPlugins(recorder);
  let failure: unknown;
  try {
    app.synth({ force: true });
  } catch (e) {
    failure = e;
  } finally {
    rmSync(app.outdir, { recursive: true, force: true });
  }
  const report = recorder.report;
  if (!report) throw failure ?? new Error("i478: the AwsSolutions pack did not run during synth");
  // A synth error while the pack found nothing is some other failure: show it.
  if (failure && report.violations.length === 0) throw failure;
  const findings: I478Finding[] = [];
  for (const v of report.violations) {
    for (const r of v.violatingResources) {
      findings.push({ id: v.ruleName, path: r.constructPath ?? `(logical id ${r.resourceLogicalId})`, severity: v.severity ?? "" });
    }
  }
  return findings.sort((a, b) => `${a.id} ${a.path}`.localeCompare(`${b.id} ${b.path}`));
}

/** The stage app of the other infra tests: stage `direct` with the digest-pinned images, so the worker runtime and the delivery functions exist. */
const i478StageApp = (): App => buildApp({ stage: "direct", ...phase2Images("direct") });

const i478List = (findings: readonly I478Finding[]): string => findings.map((f) => `  ${f.id} ${f.path} (${f.severity})`).join("\n");

/**
 * The problems of a table against the findings of the same app built without acknowledgements: an empty reason, a duplicate, a scope other
 * than one CfnResource (a stack, the app, a construct that holds resources) and an entry that matches no finding. A valid table has none.
 */
function i478TableProblems(table: readonly I478Ack[], raw: readonly I478Finding[], app: App): string[] {
  const problems: string[] = [];
  const byPath = i478ConstructsByPath(app);
  const seen = new Set<string>();
  const found = new Set(raw.map((f) => `${f.id} ${f.path}`));
  for (const ack of table) {
    const key = `${i478Concrete(ack.id)} ${i478Concrete(ack.path)}`;
    if (ack.reason.trim() === "") problems.push(`empty reason: ${key}`);
    if (seen.has(key)) problems.push(`duplicate entry: ${key}`);
    seen.add(key);
    const target = byPath.get(i478Concrete(ack.path));
    if (!target) problems.push(`no construct at the path: ${key}`);
    else if (!CfnResource.isCfnResource(target)) {
      const under = target.node.findAll().filter((c) => CfnResource.isCfnResource(c)).length;
      problems.push(`scope wider than one resource (${under} resources under it): ${key}`);
    }
    if (!found.has(key)) problems.push(`matches no finding of the app: ${key}`);
  }
  return problems;
}

/** A stack of its own with one inline policy: `Action: s3:*` breaks AwsSolutions-IAM5 twice (the action and the resource); `s3:GetObject` once. */
function i478OffenderApp(stackName: string, action: string): App {
  const app = new App();
  const stack = new Stack(app, stackName, { env: { account: ACCOUNT, region: REGION } });
  new CfnPolicy(stack, "WildPolicy", {
    policyName: "i478-wild",
    roles: ["i478-role"],
    policyDocument: { Version: "2012-10-17", Statement: [{ Effect: "Allow", Action: action, Resource: "*" }] },
  });
  return app;
}

/** The offender app read only for its construct paths, never synthesized: the temp folder `new App()` made for its cloud assembly is removed at once. */
function i478Tree(stackName: string, action: string): App {
  const app = i478OffenderApp(stackName, action);
  rmSync(app.outdir, { recursive: true, force: true });
  return app;
}

describe("issue 478: cdk-nag AwsSolutions checks over the stage app", () => {
  test("i478 the stage app synthesizes with no unacknowledged AwsSolutions finding, and the table holds one valid entry per finding", () => {
    const rawApp = i478StageApp();
    const raw = i478Findings(rawApp);
    expect(raw.length, "the pack found nothing: is it attached?").toBeGreaterThan(0);
    expect(i478TableProblems(I478_ACKNOWLEDGEMENTS, raw, rawApp), "the acknowledgement table of test/i478-cdk-nag-acks.ts").toEqual([]);
    const app = i478StageApp();
    i478Acknowledge(app, I478_ACKNOWLEDGEMENTS);
    const left = i478Findings(app);
    expect(left, `unacknowledged AwsSolutions findings (rule id, construct path); fix the resource or add an entry with a true reason to test/i478-cdk-nag-acks.ts:\n${i478List(left)}`).toEqual([]);
  });

  test("i478 a stack with one offending resource fails and names its rule and resource; an entry for that resource clears it", () => {
    const findings = i478Findings(i478OffenderApp("I478Offender", "s3:*"));
    expect(findings.length).toBeGreaterThan(0);
    for (const f of findings) {
      expect(f.path).toBe("I478Offender/WildPolicy");
      expect(f.id).toMatch(/^AwsSolutions-IAM5\[/);
    }
    expect(i478List(findings)).toContain("AwsSolutions-IAM5[Resource::*] I478Offender/WildPolicy");
    const app = i478OffenderApp("I478Offender", "s3:*");
    i478Acknowledge(app, findings.map((f) => ({ id: f.id, path: f.path, reason: "The test stack's policy breaks the rule on purpose." })));
    expect(i478Findings(app)).toEqual([]);
  });

  test("i478 a check leaves no cloud assembly behind: the temp folder of each app is gone afterwards", () => {
    // The app's own folder, not a listing of the shared temp folder: other test files write cloud assemblies there at the same time.
    for (const app of [i478OffenderApp("I478Leak", "s3:GetObject"), i478StageApp()]) {
      expect(existsSync(app.outdir), app.outdir).toBe(true);
      i478Findings(app);
      expect(existsSync(app.outdir), `the cloud assembly of ${app.node.children.length} stacks is still at ${app.outdir}`).toBe(false);
    }
    expect(existsSync(i478Tree("I478LeakTree", "s3:GetObject").outdir)).toBe(false);
  });

  describe("i478 a table entry is refused", () => {
    const app = i478Tree("I478Table", "s3:GetObject");
    const raw = i478Findings(i478OffenderApp("I478Table", "s3:GetObject"));
    const id = "AwsSolutions-IAM5[Resource::*]";
    const path = "I478Table/WildPolicy";
    const good: I478Ack = { id, path, reason: "The stand-in policy grants one read action on a test bucket that has no name yet." };

    test("i478 a valid entry has no problem", () => {
      expect(raw.map((f) => `${f.id} ${f.path}`)).toEqual([`${id} ${path}`]);
      expect(i478TableProblems([good], raw, app)).toEqual([]);
    });
    test("i478 an empty reason", () => {
      expect(i478TableProblems([{ ...good, reason: "  " }], raw, app)).toEqual([`empty reason: ${id} ${path}`]);
    });
    test("i478 a duplicate entry", () => {
      expect(i478TableProblems([good, good], raw, app)).toEqual([`duplicate entry: ${id} ${path}`]);
    });
    test("i478 a scope wider than one resource: the stack and the app", () => {
      expect(i478TableProblems([{ ...good, path: "I478Table" }], raw, app)).toEqual([
        `scope wider than one resource (1 resources under it): ${id} I478Table`,
        `matches no finding of the app: ${id} I478Table`,
      ]);
      expect(i478TableProblems([{ ...good, path: "" }], raw, app)).toEqual([
        `scope wider than one resource (1 resources under it): ${id} `,
        `matches no finding of the app: ${id} `,
      ]);
    });
    test("i478 a whole rule without its finding part matches no finding", () => {
      expect(i478TableProblems([{ ...good, id: "AwsSolutions-IAM5" }], raw, app)).toEqual([`matches no finding of the app: AwsSolutions-IAM5 ${path}`]);
    });
    test("i478 an entry that matches no finding of the app", () => {
      expect(i478TableProblems([{ ...good, id: "AwsSolutions-S1" }], raw, app)).toEqual([`matches no finding of the app: AwsSolutions-S1 ${path}`]);
    });
  });
});
