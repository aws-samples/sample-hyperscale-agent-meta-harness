// harness-rounds: the harness's observer plugin. It appends one JSON line to
// <data dir>/plugins/harness-rounds/rounds.jsonl when an engine run starts and one when it ends.
// The goal plugin queues its follow-up prompts itself, so those runs have no session/prompt response:
// these two hooks are the only place that sees when each run starts and how it ends (status, final text, error).
// The end line also carries the run's own token counts as the engine keeps them (inputTokens with both cache counts in it,
// outputTokens, cacheReadTokens, cacheWriteTokens): agentd adds the runs that no answered prompt reported to the run's usage.
// Issue 1410: both lines carry the run's id, and a run whose input holds the marks agentd writes after a user message it sends while the
// engine works by itself (`[harness message <id>]`) names those ids (`messageIds`). The input of a run is the user messages at the end of
// the conversation when the run starts that came after the end of the agent's run before it; marks are read from their text blocks
// only, never from the model's reply, a tool result or the output text. A sub-agent's input is the task the model wrote;
// the model can copy into it only a mark it read in a run's input. agentd reads a message as read only from an end line that names it.
// It writes a file and calls nothing else. Every read of what a hook is handed and every write is inside try/catch: a failed observation
// must never fail a run, and
// the supervisor in agentd falls back to the ACP stream, the silence watchdog and the deadline when the file is missing or damaged.
// The done claim never rests on this file: the model can write it, the ACP stream it cannot.
import { appendFileSync, mkdirSync } from "node:fs";
import { homedir } from "node:os";
import { dirname, join } from "node:path";

const DATA = process.env.CLINE_DATA_DIR || join(homedir(), ".cline", "data");
const PATH = join(DATA, "plugins", "harness-rounds", "rounds.jsonl");
const TEXT_TAIL = 1500;
const MARK = /\[harness message ([A-Za-z0-9]{1,64})\]/g;
const MAX_IDS = 32;
const MAX_RUNS = 64;
let started = 0;
let ended = 0;
// The ids of each run's input by run id, from its start until its end.
const runs = new Map();
// The length of each agent's conversation when its last run ended: what a later run of the agent adds after it is that run's input.
const seen = new Map();

// `make` builds the line from what the engine handed the hook; when that cannot be read, `plain` (the event, its number and its time) is
// written instead. A snapshot or a result that cannot be read costs the line its other fields, never the run.
function line(make, plain) {
  let obj = plain;
  try {
    obj = make();
  } catch {
    // what the hook was handed cannot be read: write what holds without it
  }
  try {
    mkdirSync(dirname(PATH), { recursive: true });
    appendFileSync(PATH, `${JSON.stringify(obj)}\n`);
  } catch {
    // no file, no observation
  }
}

// The ids of the marks in the input of a run: the text blocks of the user messages at the end of `messages`, after `from` (the length of
// the agent's conversation when its last run ended; a message a run that failed before it left behind is no input of this one).
function inputIds(messages, from) {
  const ids = [];
  const list = Array.isArray(messages) ? messages : [];
  let at = list.length;
  const floor = Math.min(Math.max(Number.isInteger(from) ? from : 0, 0), list.length);
  while (at > floor && list[at - 1] && list[at - 1].role === "user") at -= 1;
  // every message from `at` on is an object of role user, so a missing or odd one stops the walk and no hook throws
  for (const m of list.slice(at)) {
    for (const block of m && Array.isArray(m.content) ? m.content : []) {
      if (!block || block.type !== "text" || typeof block.text !== "string") continue;
      for (const hit of block.text.matchAll(MARK)) {
        if (ids.length < MAX_IDS && !ids.includes(hit[1])) ids.push(hit[1]);
      }
    }
  }
  return ids;
}

// The key of the agent a snapshot or a result belongs to.
function agentOf(obj) {
  return obj && typeof obj.agentId === "string" ? obj.agentId : "";
}

// Notes the length of the agent's conversation at the end of its run.
function endedAt(agent, messages) {
  if (!Array.isArray(messages)) return;
  if (!seen.has(agent) && seen.size >= MAX_RUNS) seen.delete(seen.keys().next().value);
  seen.set(agent, messages.length);
}

// Keeps the ids of a begun run until its end. With MAX_RUNS runs open (a round that begins many sub-agents at once), the oldest entry
// without ids goes first, and an entry with ids only when every entry has ids: a dropped entry with ids makes its end line name nothing,
// so agentd sends that message again (a duplicate, never a loss).
function keep(runId, ids) {
  if (!runs.has(runId) && runs.size >= MAX_RUNS) {
    let drop = runs.keys().next().value;
    for (const [id, held] of runs) {
      if (held.length === 0) {
        drop = id;
        break;
      }
    }
    runs.delete(drop);
  }
  runs.set(runId, ids);
}

function withIds(obj, ids) {
  return ids && ids.length > 0 ? { ...obj, messageIds: ids } : obj;
}

export default {
  name: "harness-rounds",
  manifest: { capabilities: ["hooks"] },
  setup() {},
  hooks: {
    beforeRun(arg) {
      const plain = { ev: "start", n: ++started, t: Date.now() };
      line(() => {
        const snapshot = (arg && arg.snapshot) || {};
        const runId = typeof snapshot.runId === "string" ? snapshot.runId : undefined;
        const ids = inputIds(snapshot.messages, seen.get(agentOf(snapshot)));
        if (runId) keep(runId, ids);
        return withIds({ ...plain, runId }, ids);
      }, plain);
      return undefined;
    },
    afterRun(arg) {
      const plain = { ev: "end", n: ++ended, t: Date.now() };
      line(() => {
        const result = (arg && arg.result) || {};
        const err = result.error ? String(result.error.message ?? result.error).slice(0, 300) : undefined;
        const ids = runs.get(result.runId);
        runs.delete(result.runId);
        const snapshot = (arg && arg.snapshot) || {};
        endedAt(agentOf(result) || agentOf(snapshot), Array.isArray(result.messages) ? result.messages : snapshot.messages);
        return withIds(
          {
            ...plain,
            runId: result.runId,
            status: result.status,
            iterations: result.iterations,
            inputTokens: result.usage?.inputTokens,
            outputTokens: result.usage?.outputTokens,
            cacheReadTokens: result.usage?.cacheReadTokens,
            cacheWriteTokens: result.usage?.cacheWriteTokens,
            error: err,
            text: String(result.outputText ?? "").slice(-TEXT_TAIL),
          },
          ids,
        );
      }, plain);
    },
  },
};
