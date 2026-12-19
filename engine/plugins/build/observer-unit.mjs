// Drives the harness-rounds observer by hand (no engine): its two hooks write one line each, a failed write never throws.
// usage: node observer-unit.mjs <observer module>    (works in a new directory under the system temp directory)
import { readFileSync, existsSync, mkdtempSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
const [, , modPath] = process.argv;
const work = mkdtempSync(join(tmpdir(), "observer-unit-"));
const dataDir = join(work, "data");
// a regular file where the data directory should be: every write under it fails
const blocker = join(work, "blocker");
writeFileSync(blocker, "x");
process.env.CLINE_DATA_DIR = dataDir;
const out = [];
const check = (name, ok, detail) => out.push({ name, ok: !!ok, detail });
const mod = await import(modPath);
const plugin = mod.default;
check("name and capability", plugin.name === "harness-rounds" && plugin.manifest.capabilities.length === 1 && plugin.manifest.capabilities[0] === "hooks", JSON.stringify(plugin.manifest));
check("setup does nothing", plugin.setup() === undefined, "");
check("beforeRun returns nothing", plugin.hooks.beforeRun() === undefined, "");
plugin.hooks.afterRun({ result: { runId: "r1", status: "completed", iterations: 3, usage: { inputTokens: 7, outputTokens: 2, cacheReadTokens: 3, cacheWriteTokens: 1 }, outputText: "x".repeat(3000) + "\nBLOCKED: need the key" } });
plugin.hooks.beforeRun();
plugin.hooks.afterRun({ result: { status: "aborted", error: new Error("boom") } });
plugin.hooks.afterRun({});
plugin.hooks.afterRun(undefined);
const path = join(dataDir, "plugins", "harness-rounds", "rounds.jsonl");
const rows = existsSync(path) ? readFileSync(path, "utf8").split("\n").filter(Boolean).map((l) => JSON.parse(l)) : [];
check("start and end lines are written in order", rows.map((r) => `${r.ev}${r.n}`).join(",") === "start1,end1,start2,end2,end3,end4", rows.map((r) => `${r.ev}${r.n}`).join(","));
check("end line carries status, iterations, tokens and the tail of the text", rows[1].status === "completed" && rows[1].iterations === 3 && rows[1].inputTokens === 7 && rows[1].outputTokens === 2 && rows[1].cacheReadTokens === 3 && rows[1].cacheWriteTokens === 1 && rows[1].text.endsWith("BLOCKED: need the key") && rows[1].text.length === 1500, JSON.stringify(rows[1]).slice(0, 200));
check("an error is one short line", rows[3].status === "aborted" && rows[3].error === "boom", JSON.stringify(rows[3]));
check("a run without usage writes no token counts", !("inputTokens" in rows[3]) && !("cacheReadTokens" in rows[3]) && !("cacheWriteTokens" in rows[3]), JSON.stringify(rows[3]));
check("every line has a time", rows.every((r) => typeof r.t === "number" && r.t > 0), "");
// a data dir that cannot be written: no throw
let threw = false;
try {
  process.env.CLINE_DATA_DIR = blocker;
  const p2 = (await import(modPath + "?second")).default;
  p2.hooks.beforeRun();
  p2.hooks.afterRun({ result: { status: "completed" } });
} catch {
  threw = true;
}
check("a failed write never throws", !threw, "");
// Issue 1410, the identity read: the run's input is the user messages at the end of the conversation when the run starts. The marks agentd
// writes after a message's text (`[harness message <id>]`, a text block of its own) are read from those messages only: never from an
// earlier run's input, the model's text, a tool result or the run's output text. Both lines carry the run id; a run whose input holds a mark
// names its ids on both lines, and a run without one writes no `messageIds`. A fresh copy of the module writes into a folder of its own.
const idsDir = join(work, "ids");
process.env.CLINE_DATA_DIR = idsDir;
const p3 = (await import(modPath + "?ids")).default;
const user = (text) => ({ id: `u-${text.length}`, role: "user", content: [{ type: "text", text }] });
const said = (text) => ({ id: `a-${text.length}`, role: "assistant", content: [{ type: "text", text }] });
const tool = (text) => ({ id: `t-${text.length}`, role: "tool", content: [{ type: "tool-result", output: text }] });
const before = [user("the task [harness message mOld]"), said("I read [harness message mSaid]"), tool("[harness message mTool]")];
const input = [user('<user_input mode="act">Message A: add a line.\n[harness message mA]</user_input>'), user("[harness message mB]")];
const snapA = { runId: "run_a", messages: [...before, ...input] };
p3.hooks.beforeRun({ snapshot: snapA });
const after = [...before, ...input, said("done; [harness message mLater]"), tool("[harness message mTool2]")];
p3.hooks.afterRun({ snapshot: { ...snapA, messages: after }, result: { runId: "run_a", status: "completed", iterations: 2, messages: after, outputText: "[harness message mOut]" } });
const plain = [...after, user("a goal prompt with no mark")];
p3.hooks.beforeRun({ snapshot: { runId: "run_b", messages: plain } });
p3.hooks.afterRun({ snapshot: { runId: "run_b", messages: plain }, result: { runId: "run_b", status: "completed", iterations: 1, messages: plain, outputText: "ok" } });
// an end line of a run whose start was not seen names nothing
p3.hooks.afterRun({ result: { runId: "run_c", status: "completed", iterations: 1, messages: [user("[harness message mC]")], outputText: "ok" } });
const idsPath = join(idsDir, "plugins", "harness-rounds", "rounds.jsonl");
const idRows = existsSync(idsPath) ? readFileSync(idsPath, "utf8").split("\n").filter(Boolean).map((l) => JSON.parse(l)) : [];
const show = JSON.stringify(idRows);
check("the lines of a run with marks carry its run id and the ids of its input, in order", idRows.length === 5 && idRows[0].ev === "start" && idRows[0].runId === "run_a" && JSON.stringify(idRows[0].messageIds) === '["mA","mB"]' && idRows[1].ev === "end" && idRows[1].runId === "run_a" && JSON.stringify(idRows[1].messageIds) === '["mA","mB"]', show);
check("a run without a mark in its input writes no messageIds", idRows.length === 5 && idRows[2].runId === "run_b" && !("messageIds" in idRows[2]) && !("messageIds" in idRows[3]), show);
check("an end line whose run start was not seen names no message", idRows.length === 5 && idRows[4].runId === "run_c" && !("messageIds" in idRows[4]), show);
check("the start lines keep their numbers", idRows.length === 5 && idRows.map((r) => `${r.ev}${r.n}`).join(",") === "start1,end1,start2,end2,end3", show);
// Review of the identity read: a snapshot that cannot be read (a getter that throws) never makes a hook throw, and the start line is still
// written, with no messageIds; the run's end line follows as for any run.
const oddDir = join(work, "odd");
process.env.CLINE_DATA_DIR = oddDir;
const p4 = (await import(modPath + "?odd")).default;
const odd = { runId: "run_odd", get messages() { throw new Error("unreadable"); } };
let oddThrew = false;
try {
  p4.hooks.beforeRun({ snapshot: odd });
  p4.hooks.afterRun({ snapshot: odd, result: { runId: "run_odd", status: "completed", iterations: 1, outputText: "ok" } });
} catch {
  oddThrew = true;
}
const oddPath = join(oddDir, "plugins", "harness-rounds", "rounds.jsonl");
const oddRows = existsSync(oddPath) ? readFileSync(oddPath, "utf8").split("\n").filter(Boolean).map((l) => JSON.parse(l)) : [];
check("a snapshot that cannot be read never makes a hook throw, and both lines are written", !oddThrew && oddRows.length === 2 && oddRows[0].ev === "start" && oddRows[0].n === 1 && !("messageIds" in oddRows[0]) && oddRows[1].ev === "end", `threw=${oddThrew} ${JSON.stringify(oddRows)}`);
// Review of the identity read: a run's input is what was added since the agent's previous run ended. A run that failed before the model
// answered leaves its user message last in the conversation; the next run of the same agent (a resume) has that message among the user
// messages at the end, but it is no input of that run, so its lines do not name it. A run of another agent (a helper) between the two
// moves nothing for this agent.
const failDir = join(work, "fail");
process.env.CLINE_DATA_DIR = failDir;
const p5 = (await import(modPath + "?fail")).default;
const task = [user("the task"), said("working")];
const withM = [...task, user("Message M.\n[harness message mM]")];
p5.hooks.beforeRun({ snapshot: { agentId: "main", runId: "run_m", messages: withM } });
p5.hooks.afterRun({ snapshot: { agentId: "main", runId: "run_m", messages: withM }, result: { agentId: "main", runId: "run_m", status: "failed", iterations: 1, messages: withM, outputText: "" } });
const helper = [user("[harness message mHelper] a helper's task")];
p5.hooks.beforeRun({ snapshot: { agentId: "helper", runId: "run_h", messages: helper } });
p5.hooks.afterRun({ snapshot: { agentId: "helper", runId: "run_h", messages: [...helper, said("done")] }, result: { agentId: "helper", runId: "run_h", status: "completed", iterations: 1, messages: [...helper, said("done")], outputText: "done" } });
const resume = [...withM, user("Please continue.")];
p5.hooks.beforeRun({ snapshot: { agentId: "main", runId: "run_r", messages: resume } });
p5.hooks.afterRun({ snapshot: { agentId: "main", runId: "run_r", messages: [...resume, said("ok")] }, result: { agentId: "main", runId: "run_r", status: "completed", iterations: 2, messages: [...resume, said("ok")], outputText: "ok" } });
const failPath = join(failDir, "plugins", "harness-rounds", "rounds.jsonl");
const failRows = existsSync(failPath) ? readFileSync(failPath, "utf8").split("\n").filter(Boolean).map((l) => JSON.parse(l)) : [];
const named = failRows.map((r) => `${r.ev}:${r.runId}:${JSON.stringify(r.messageIds ?? [])}`).join(",");
check("a later run of the same agent does not name the input of a run that failed before it", named === 'start:run_m:["mM"],end:run_m:["mM"],start:run_h:["mHelper"],end:run_h:["mHelper"],start:run_r:[],end:run_r:[]', named);
// Review of the identity read: the ids of at most 64 begun runs are kept from a start to its end. When more runs are open at once (a round
// that begins many sub-agents in parallel), a full map drops an entry without ids before one with ids, so the end line of the run that
// carried M still names M; a dropped entry with ids would only send M again (a duplicate, never a loss).
const fullDir = join(work, "full");
process.env.CLINE_DATA_DIR = fullDir;
const p6 = (await import(modPath + "?full")).default;
const withMark = [user("the task"), said("working"), user("Message M.\n[harness message mM]")];
p6.hooks.beforeRun({ snapshot: { agentId: "main", runId: "run_main", messages: withMark } });
for (let k = 0; k < 70; k += 1) {
  p6.hooks.beforeRun({ snapshot: { agentId: `sub${k}`, runId: `run_sub${k}`, messages: [user(`a task the model wrote ${k}`)] } });
}
p6.hooks.afterRun({ snapshot: { agentId: "main", runId: "run_main", messages: [...withMark, said("ok")] }, result: { agentId: "main", runId: "run_main", status: "completed", iterations: 2, messages: [...withMark, said("ok")], outputText: "ok" } });
const fullPath = join(fullDir, "plugins", "harness-rounds", "rounds.jsonl");
const fullRows = existsSync(fullPath) ? readFileSync(fullPath, "utf8").split("\n").filter(Boolean).map((l) => JSON.parse(l)) : [];
const mainEnd = fullRows.find((r) => r.ev === "end" && r.runId === "run_main");
check("a full map of open runs keeps the run that carries an id ahead of runs without ids", fullRows.length === 72 && mainEnd && JSON.stringify(mainEnd.messageIds) === '["mM"]', JSON.stringify(mainEnd ?? null));
console.log(JSON.stringify({ results: out, allOk: out.every((x) => x.ok) }, null, 1));
