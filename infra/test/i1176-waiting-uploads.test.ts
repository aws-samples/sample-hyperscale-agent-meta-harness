import { readFileSync } from "node:fs";
import { describe, expect, test } from "vitest";
import { resourcesOf, template } from "./helpers.ts";
import { ACCOUNT } from "../lib/config.ts";

// Issue 1176: a start that keeps waiting for its uploads (202 until every file is there) starts no run, so no end of a run deletes the files it
// did upload. control-api's presigned PUT of such a start signs the tag hamh-upload=waiting, and the bucket expires the current version of an
// object under runs/ that carries it WAITING_UPLOADS_EXPIRE_DAYS after it was written; the bucket's rule for replaced versions removes the bytes
// 30 days later. A start that got every file tags each one hamh-upload=started before the run starts, so the rule never meets a started run's
// files. These tests hold the rule to the constants of crates/control-api/src/direct.rs.
const source = readFileSync(new URL("../../crates/control-api/src/direct.rs", import.meta.url), "utf8");
const constant = (name: string): string => {
  const m = new RegExp(`pub const ${name}: [^=]+= "?([^";]+)"?;`).exec(source);
  expect(m, `${name} in crates/control-api/src/direct.rs`).not.toBeNull();
  return m![1];
};

describe("i1176 the files of a start that keeps waiting for its uploads leave the bucket", () => {
  const data = template("direct", "data");
  const bucket = Object.values(resourcesOf(data, "AWS::S3::Bucket")).map((b) => b.Properties as any)
    .find((b) => b.BucketName === `hamh-direct-harness-${ACCOUNT}`);
  const rules: any[] = bucket.LifecycleConfiguration.Rules;

  test("one enabled rule expires the current versions under runs/ tagged as waiting, after the days control-api names", () => {
    const rule = rules.find((r) => r.Id === "expire-waiting-uploads");
    expect(rule).toEqual({
      Id: "expire-waiting-uploads", Status: "Enabled",
      Prefix: "runs/",
      TagFilters: [{ Key: constant("UPLOAD_TAG_KEY"), Value: constant("UPLOAD_TAG_WAITING") }],
      ExpirationInDays: Number(constant("WAITING_UPLOADS_EXPIRE_DAYS")),
    });
    // More than one day, so a start that is still uploading its files is not cut off by the rule's next daily run.
    expect(Number(constant("WAITING_UPLOADS_EXPIRE_DAYS"))).toBeGreaterThan(1);
  });

  test("no other rule expires current versions: everything else stays until teardown", () => {
    const expiring = rules.filter((r) => r.ExpirationInDays !== undefined || r.ExpirationDate !== undefined);
    expect(expiring.map((r) => r.Id).sort()).toEqual(["expire-started-uploads", "expire-waiting-uploads"]);
  });

  // Review of issue 1176, rule (b): a file of a start that started no run never stays for good. control-api puts the waiting tag back when
  // a tag write or the start is refused, but that is best effort, and a start whose answer was lost keeps started because it may have
  // started a run. This rule expires started files once no run can still need them, so rule (a) holds as well: the days a file may wait
  // before its start (the waiting rule's days plus the day S3 rounds up to), the longest hold (a Standard execution lasts at most one
  // year: the hold machine's own limit, MAX_START_AHEAD_S keeps a time within 364 days) and the longest run (the run machine's
  // TimeoutSeconds) all end before it.
  test("one enabled rule expires started files under runs/ after the longest wait, hold and run", () => {
    const rule = rules.find((r) => r.Id === "expire-started-uploads");
    expect(rule).toEqual({
      Id: "expire-started-uploads", Status: "Enabled",
      Prefix: "runs/",
      TagFilters: [{ Key: constant("UPLOAD_TAG_KEY"), Value: constant("UPLOAD_TAG_STARTED") }],
      ExpirationInDays: Number(constant("STARTED_UPLOADS_EXPIRE_DAYS")),
    });
    const asl = JSON.parse(readFileSync(new URL("../../statemachines/direct.asl.json", import.meta.url), "utf8"));
    const runDays = Math.ceil(asl.TimeoutSeconds / 86_400);
    const holdDays = 365;
    const waitDays = Number(constant("WAITING_UPLOADS_EXPIRE_DAYS")) + 1;
    expect(Number(constant("STARTED_UPLOADS_EXPIRE_DAYS"))).toBeGreaterThan(waitDays + holdDays + runDays);
  });

  // Review of issue 1176: a 202 reads the tags of the files that are there (GetObjectTagging, the tag set only) to give the waiting tag to
  // the files a stage before this change took with none.
  test("control-api may read and set the tags of the uploaded files of a run and of nothing else", () => {
    const control = template("direct", "control");
    const role = Object.values(resourcesOf(control, "AWS::IAM::Role")).map((r) => r.Properties as any)
      .find((r) => r.RoleName === "hamh-direct-control-api");
    const stmts = role.Policies.flatMap((p: any) => p.PolicyDocument.Statement);
    const id = "?".repeat(26);
    expect(stmts.find((x: any) => x.Sid === "TagRunUploads")).toEqual({
      Sid: "TagRunUploads", Effect: "Allow", Action: ["s3:GetObjectTagging", "s3:PutObjectTagging"],
      Resource: `arn:aws:s3:::hamh-direct-harness-${ACCOUNT}/runs/${id}/input/upload/*`,
    });
    const tagging = stmts.filter((x: any) => [x.Action].flat().some((a: string) => a.includes("Tagging")));
    expect(tagging.map((x: any) => x.Sid)).toEqual(["TagRunUploads"]);
  });
});
