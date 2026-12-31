//! Emulation of the engine's goal plugin and of the harness's observer plugin for the fake ACP engine.
//!
//! A scenario directory with a `goal.json` makes the fake engine behave like the real one with the plugins placed: when the goal plugin's
//! folder exists in the engine's configuration directory the first prompt claims the goal that agentd wrote to the state file, and when
//! a run ends with status `completed` and the goal is still active the engine queues its own follow-up run after `gap_ms`, with no
//! `session/prompt` request. Each follow-up run is the next entry of `rounds`; the observer writes a start and an end line per run into the
//! rounds log. The completion tool is accepted only after a verification round, as the plugin does (`completed:false` before). `session/cancel`
//! is ignored. An option set during a round is confirmed at once. A client prompt that arrives while a round runs or is queued is answered at once and queued behind it; one that arrives when
//! the loop is dead runs as a normal prompt; like the plugin, its run first claims a pending goal when the session has no active one (the
//! pinned plugin's `beforeRun` calls `claimPendingGoal(setupSessionId)` at the start of every run, and that claims `pendingGoal` whenever
//! `activeGoals` holds no open goal of the session: plugins/goal/index.ts at the commit of `engine/sources/goal-plugin.toml`).
//!
//! `goal.json` (all members optional except `rounds`):
//!
//! ```json
//! {"transcripts": "writes_files", "gap_ms": 20, "claim": true, "observer": true, "repeat_last": false,
//!  "queued": {"text": "Done with your message."},
//!  "rounds": [{"text": "...", "tools": [{"title": "run_commands: pytest", "kind": "execute"}], "edit": {"path": "x.py", "text": "..."},
//!              "status": "completed", "iterations": 3, "delay_ms": 0, "hold_ms": 0, "complete": "summary", "refuse": false, "error": "..."}]}
//! ```
//!
//! `delay_ms` is silence between the start line and the first update; `hold_ms` keeps the round open after its updates.
//!
//! A run may name the tokens it spent: `"usage": {"input": 10, "output": 2, "cacheRead": 50, "cacheWrite": 20}`, input without the cache
//! tokens. The observer's end line then carries them as the pinned engine counts a run (`inputTokens` with both cache counts in it,
//! `cacheReadTokens`, `cacheWriteTokens`), and a prompt the run answers carries them as the fork's ACP `usage` (`inputTokens` without the cache
//! tokens, `cachedReadTokens`, `cachedWriteTokens`); a run that fails is answered with the error and no usage, as the engine does. A run without
//! `usage` writes the end line and the answer it always wrote.
//!
//! With the script member `"session_usage": true` each run that names its tokens also sends them as the engine's session figure when it ends
//! (`update._meta.harness.sessionUsage`, the session's running total, fork patch 0020), a round of the loop too.
//!
//! A `tools` entry with `"open": true` is a call the engine announces and does not answer while the round is open.
//! When the round ends it is answered: `completed` with a result, or, when `session/cancel` ended the round, with
//! `finishReason: "aborted"` and no text, as the pinned engine does. A run whose script names `"reply": "timeout"` and does not complete is
//! answered with the pinned engine's own request timeout (`-32603 The operation timed out.`, `TimeoutError`) in place of the 503. A run that
//! completes and names another stop reason in `reply` (`max_tokens`, `refusal`, `max_turn_requests`) answers its prompt with that `stopReason`.
//! A script member `swallow_after_cancel` (a number, default 0) makes the
//! engine answer that many client prompts after a cancelled run at once with `end_turn`, usage all zero, and do nothing: the session still
//! unwinding the run that was cancelled.
//!
//! A `tools` entry may also carry what the real engine's calls carry on the wire (the brake's credit for new information): `input`
//! becomes the call's `rawInput`, `output` the update's `rawOutput`, and `"failed": true` ends the call with the status `failed` instead of
//! `completed`. An entry with none of the three is the bare call it always was.

use serde_json::{Value, json};
use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// What the fake engine's loop reads from its input while a round runs.
#[derive(Debug)]
pub enum Recv {
    Line(String),
    Timeout,
    Closed,
}

/// The fake engine's side of a round: where messages go, what is logged, and the input that is serviced while the round waits.
pub trait SimIo {
    /// Writes one JSON-RPC message to the client (edits in its `diff` content are applied to the work tree by the implementation).
    fn emit(&mut self, msg: Value);
    fn log(&mut self, line: &str);
    fn recv(&mut self, wait: Duration) -> Recv;
}

/// What a scripted tool call carries beyond its title and kind.
#[derive(Clone, Debug, Default)]
pub struct ToolIo {
    /// The call's `rawInput`.
    pub input: Option<Value>,
    /// The update's `rawOutput`.
    pub output: Option<Value>,
    /// The call ends with the status `failed`.
    pub failed: bool,
    /// The call is not answered while the round is open (a helper agent that does not return).
    pub open: bool,
}

/// The tokens a scripted run spent: `input` without the cache tokens.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RunTokens {
    pub input: u64,
    pub output: u64,
    pub cache_read: u64,
    pub cache_write: u64,
}

impl RunTokens {
    fn of(v: &Value) -> Option<Self> {
        let n = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
        v.is_object().then(|| Self {
            input: n("input"),
            output: n("output"),
            cache_read: n("cacheRead"),
            cache_write: n("cacheWrite"),
        })
    }

    /// The fork's ACP `usage` of a prompt this run answered.
    fn acp(&self) -> Value {
        json!({"inputTokens": self.input, "outputTokens": self.output, "cachedReadTokens": self.cache_read,
            "cachedWriteTokens": self.cache_write, "totalTokens": self.input + self.output + self.cache_read + self.cache_write})
    }
}

/// One follow-up run of the engine.
#[derive(Clone, Debug, Default)]
pub struct RoundScript {
    pub text: String,
    pub tools: Vec<(String, String)>,
    /// What each of `tools` carries; as long as `tools` when the script is read.
    pub tool_io: Vec<ToolIo>,
    pub edit: Option<(String, String)>,
    /// `completed`, `aborted` or `failed`.
    pub status: String,
    /// Model calls in the run; 0 derives it from the tools.
    pub iterations: u32,
    pub delay_ms: u64,
    pub hold_ms: u64,
    pub complete: Option<String>,
    pub refuse: bool,
    pub error: Option<String>,
    /// The edit comes before the tool calls (the order of a model that writes a file and then checks it).
    pub edit_first: bool,
    /// The edit comes after this many tool calls (a model that checks, writes, checks again); the default is after all of them.
    pub edit_after_calls: Option<u32>,
    /// Silence between two tool calls, serviced like `delay_ms` (a polling loop calls over minutes, not in one burst).
    pub tool_gap_ms: u64,
    /// The tokens the run spent; `None` writes the end line and the answer without them.
    pub usage: Option<RunTokens>,
    /// `timeout`: a run that does not complete is answered with the engine's own request timeout, not the 503.
    pub reply: Option<String>,
    /// Issue 1410: the ids of the harness's marks in the prompt this run came from ([`prompt_marks`]); none for a round of the loop.
    pub marks: Vec<String>,
}

#[derive(Clone, Debug)]
pub struct GoalScript {
    /// The scenario whose transcripts serve the first prompt.
    pub transcripts: Option<String>,
    pub gap_ms: u64,
    pub claim: bool,
    pub observer: bool,
    pub repeat_last: bool,
    pub queued: RoundScript,
    pub rounds: Vec<RoundScript>,
    /// The run of the first prompt, instead of the replayed transcript: it ends when its hold is over or when `session/cancel` arrives
    /// (the engine honours a cancel of a prompt; only its follow-up rounds ignore it).
    pub first: Option<RoundScript>,
    /// How many client prompts after a cancelled run are dropped at once (`end_turn`, usage all zero): the session still unwinding.
    pub swallow_after_cancel: u32,
    /// Each run that names its tokens sends the session figure when it ends.
    pub session_usage: bool,
}

fn round_of(v: &Value) -> RoundScript {
    let s = |k: &str| v.get(k).and_then(Value::as_str).map(String::from);
    let n = |k: &str| v.get(k).and_then(Value::as_u64).unwrap_or(0);
    RoundScript {
        text: s("text").unwrap_or_default(),
        tools: v
            .get("tools")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .map(|t| {
                        (
                            t["title"].as_str().unwrap_or("tool").to_string(),
                            t["kind"].as_str().unwrap_or("execute").to_string(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default(),
        tool_io: v
            .get("tools")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .map(|t| ToolIo {
                        input: t.get("input").cloned(),
                        output: t.get("output").cloned(),
                        failed: t.get("failed").and_then(Value::as_bool).unwrap_or(false),
                        open: t.get("open").and_then(Value::as_bool).unwrap_or(false),
                    })
                    .collect()
            })
            .unwrap_or_default(),
        edit: v.get("edit").map(|e| {
            (
                e["path"].as_str().unwrap_or_default().to_string(),
                e["text"].as_str().unwrap_or_default().to_string(),
            )
        }),
        status: s("status").unwrap_or_else(|| "completed".into()),
        iterations: u32::try_from(n("iterations")).unwrap_or(0),
        delay_ms: n("delay_ms"),
        hold_ms: n("hold_ms"),
        complete: s("complete"),
        refuse: v.get("refuse").and_then(Value::as_bool).unwrap_or(false),
        error: s("error"),
        edit_first: v
            .get("edit_first")
            .and_then(Value::as_bool)
            .unwrap_or(false),
        edit_after_calls: v
            .get("edit_after_calls")
            .and_then(Value::as_u64)
            .and_then(|n| u32::try_from(n).ok()),
        tool_gap_ms: n("tool_gap_ms"),
        usage: v.get("usage").and_then(RunTokens::of),
        reply: s("reply"),
        marks: Vec::new(),
    }
}

/// Issue 1410: the ids of the harness's marks (`[harness message <id>]`, an id of letters and digits) in the text blocks of a `session/prompt`
/// request, in order, each once: what the observer names on the lines of the run the prompt becomes.
pub fn prompt_marks(req: &Value) -> Vec<String> {
    let mut ids: Vec<String> = Vec::new();
    for block in req
        .pointer("/params/prompt")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
    {
        if let Some(text) = block.get("text").and_then(Value::as_str) {
            for id in text_marks(text) {
                if !ids.contains(&id) {
                    ids.push(id);
                }
            }
        }
    }
    ids
}

/// Issue 1410: the ids of the harness's marks (`[harness message <id>]`) in one text, in order, each once ([`prompt_marks`]).
pub fn text_marks(text: &str) -> Vec<String> {
    const OPEN: &str = "[harness message ";
    let mut ids: Vec<String> = Vec::new();
    let mut rest = text;
    while let Some(at) = rest.find(OPEN) {
        rest = &rest[at + OPEN.len()..];
        let id: String = rest
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect();
        if !id.is_empty()
            && id.len() <= 64
            && rest[id.len()..].starts_with(']')
            && !ids.contains(&id)
        {
            ids.push(id);
        }
    }
    ids
}

impl GoalScript {
    pub fn parse(text: &str) -> Result<Self, String> {
        let v: Value = serde_json::from_str(text).map_err(|e| format!("goal.json: {e}"))?;
        let rounds = v
            .get("rounds")
            .and_then(Value::as_array)
            .ok_or("goal.json: no rounds")?
            .iter()
            .map(round_of)
            .collect();
        Ok(Self {
            transcripts: v
                .get("transcripts")
                .and_then(Value::as_str)
                .map(String::from),
            gap_ms: v.get("gap_ms").and_then(Value::as_u64).unwrap_or(20),
            claim: v.get("claim").and_then(Value::as_bool).unwrap_or(true),
            observer: v.get("observer").and_then(Value::as_bool).unwrap_or(true),
            repeat_last: v
                .get("repeat_last")
                .and_then(Value::as_bool)
                .unwrap_or(false),
            queued: v.get("queued").map_or_else(
                || RoundScript {
                    text: "Done with your message.".into(),
                    status: "completed".into(),
                    ..RoundScript::default()
                },
                round_of,
            ),
            rounds,
            first: v.get("first").map(round_of),
            session_usage: v.get("session_usage") == Some(&json!(true)),
            swallow_after_cancel: v
                .get("swallow_after_cancel")
                .and_then(Value::as_u64)
                .and_then(|n| u32::try_from(n).ok())
                .unwrap_or(0),
        })
    }

    /// The scenario directory's script, when it has one.
    pub fn load(dir: &Path) -> Result<Option<Self>, String> {
        match std::fs::read_to_string(dir.join("goal.json")) {
            Ok(t) => Self::parse(&t).map(Some),
            Err(_) => Ok(None),
        }
    }
}

pub(crate) fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| u64::try_from(d.as_millis()).unwrap_or(0))
}

/// What a run of the loop needs the main loop to know.
#[derive(Debug)]
pub enum Flow {
    Go,
    /// The client closed the connection.
    Exit,
}

#[derive(Debug)]
pub struct GoalSim {
    script: GoalScript,
    data_dir: PathBuf,
    config_dir: PathBuf,
    /// The first prompt has been answered.
    first_done: bool,
    claimed: bool,
    /// The session that claimed the goal: the plugin claims goals per session.
    claimed_sid: String,
    next: usize,
    due: Option<Instant>,
    queue: VecDeque<RoundScript>,
    /// `session/cancel` ends the round that runs now (the run of the first prompt) instead of being ignored.
    honor_cancel: bool,
    cancelled: bool,
    /// Client prompts still to be dropped after a cancelled run (`swallow_after_cancel`).
    swallow_left: u32,
    /// The calls of the round that run now that the script leaves open, by id; answered when the round ends.
    open_calls: Vec<String>,
    starts: u64,
    ends: u64,
    ids: u64,
    /// Issue 1410: the id of the run whose start line was written last, and the marks of its input; its end line names both.
    run: String,
    run_marks: Vec<String>,
    /// What the runs of the session spent so far, for `session_usage`.
    spent: RunTokens,
}

impl GoalSim {
    pub fn new(script: GoalScript, data_dir: PathBuf, config_dir: PathBuf) -> Self {
        Self {
            script,
            data_dir,
            config_dir,
            first_done: false,
            claimed: false,
            claimed_sid: String::new(),
            next: 0,
            due: None,
            queue: VecDeque::new(),
            honor_cancel: false,
            cancelled: false,
            swallow_left: 0,
            spent: RunTokens::default(),
            open_calls: Vec::new(),
            starts: 0,
            ends: 0,
            ids: 0,
            run: String::new(),
            run_marks: Vec::new(),
        }
    }

    fn state_path(&self) -> PathBuf {
        self.data_dir.join("plugins/goal/goals.json")
    }

    fn rounds_path(&self) -> PathBuf {
        self.data_dir.join("plugins/harness-rounds/rounds.jsonl")
    }

    /// The goal plugin is placed in the configuration directory (agentd put it there).
    fn plugin_present(&self) -> bool {
        self.config_dir.join("plugins/goal/index.js").is_file()
    }

    fn observer_present(&self) -> bool {
        self.script.observer
            && self
                .config_dir
                .join("plugins/harness-rounds/index.js")
                .is_file()
    }

    /// The goal loop is engaged: the plugin is placed and the goal was claimed.
    pub fn engaged(&self) -> bool {
        self.first_done && self.claimed
    }

    /// The loop is engaged for the session `sid`: it is the session that claimed the goal. A prompt of another session (the harness
    /// started a fresh one) begins a first run of its own.
    pub fn engaged_for(&self, sid: &str) -> bool {
        self.engaged() && self.claimed_sid == sid
    }

    pub fn next_due(&self) -> Option<Instant> {
        self.due
    }

    fn read_state(&self) -> Value {
        std::fs::read_to_string(self.state_path())
            .ok()
            .and_then(|t| serde_json::from_str(&t).ok())
            .filter(Value::is_object)
            .unwrap_or_else(|| json!({"version": 1, "activeGoals": {}}))
    }

    fn write_state(&self, v: &Value) {
        let path = self.state_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        // Like the plugin: written in place, no lock, no rename.
        let _ = std::fs::write(
            path,
            format!("{}\n", serde_json::to_string_pretty(v).unwrap_or_default()),
        );
    }

    /// The plugin's `readActiveGoal`: an active goal of the session, else the pending one.
    fn goal_active(&self, sid: &str) -> bool {
        let s = self.read_state();
        let open = |g: &Value| g.get("goal").is_some() && g.get("completedAt").is_none();
        s["activeGoals"].get(sid).is_some_and(open) || s.get("pendingGoal").is_some_and(open)
    }

    fn observer_line(&self, v: &Value) {
        if !self.observer_present() {
            return;
        }
        let path = self.rounds_path();
        if let Some(dir) = path.parent() {
            let _ = std::fs::create_dir_all(dir);
        }
        use std::io::Write;
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(f, "{v}");
        }
    }

    /// The observer's `beforeRun`: the start line of a run with the marks of its input (issue 1410: its run id, and the ids of the marks when
    /// there are any, as the observer writes them).
    fn start_line(&mut self, marks: &[String]) {
        self.starts += 1;
        self.run = format!("run-{}", self.starts);
        self.run_marks = marks.to_vec();
        let mut line = json!({"ev": "start", "n": self.starts, "t": now_ms(), "runId": self.run});
        if !marks.is_empty() {
            line["messageIds"] = json!(marks);
        }
        self.observer_line(&line);
    }

    fn end_line(
        &mut self,
        status: &str,
        iterations: u32,
        text: &str,
        error: Option<&str>,
        usage: Option<RunTokens>,
    ) {
        self.ends += 1;
        let tail: String = {
            let chars: Vec<char> = text.chars().collect();
            chars[chars.len().saturating_sub(1500)..].iter().collect()
        };
        let mut line = json!({"ev": "end", "n": self.ends, "t": now_ms(), "runId": self.run, "status": status,
            "iterations": iterations, "inputTokens": 100, "outputTokens": 10, "text": tail});
        let marks = std::mem::take(&mut self.run_marks);
        if !marks.is_empty() {
            line["messageIds"] = json!(marks);
        }
        if let Some(e) = error {
            line["error"] = json!(e);
        }
        if let Some(u) = usage {
            line["inputTokens"] = json!(u.input + u.cache_read + u.cache_write);
            line["outputTokens"] = json!(u.output);
            line["cacheReadTokens"] = json!(u.cache_read);
            line["cacheWriteTokens"] = json!(u.cache_write);
        }
        self.observer_line(&line);
    }

    /// The plugin's `beforeRun` of the first run: claim the pending goal for the session.
    pub fn begin_first_run(&mut self, sid: &str, io: &mut dyn SimIo) {
        // A session that has not claimed a goal starts over: the plugin looks for a pending goal at the start of each run of a session
        // without one, and a fresh session has no rounds behind it.
        self.first_done = false;
        self.claimed = false;
        self.due = None;
        self.queue.clear();
        self.next = 0;
        if !self.plugin_present() {
            return;
        }
        if self.script.claim {
            self.claim_pending(sid, false, io);
        } else {
            io.log("goal not claimed (the scenario's plugin never loads)");
        }
        self.start_line(&[]);
    }

    /// The plugin claims the pending goal for the session `sid`: at the start of a session's first run, and (`unless_active`) at the
    /// start of a later run of a session that has no active goal.
    fn claim_pending(&mut self, sid: &str, unless_active: bool, io: &mut dyn SimIo) {
        if !self.script.claim || !self.plugin_present() {
            return;
        }
        let mut s = self.read_state();
        if unless_active && s["activeGoals"].get(sid).is_some() {
            return;
        }
        if let Some(mut pending) = s.as_object_mut().and_then(|o| o.remove("pendingGoal"))
            && pending.get("completedAt").is_none()
        {
            let goal = pending["goal"]
                .as_str()
                .unwrap_or_default()
                .chars()
                .take(60)
                .collect::<String>();
            pending["sessionId"] = json!(sid);
            s["activeGoals"][sid] = pending;
            self.write_state(&s);
            self.claimed = true;
            self.claimed_sid = sid.to_string();
            io.log(&format!("goal claimed for {sid}: {goal}"));
        }
    }

    /// The first run ended and its messages were written: the plugin's `afterRun`.
    pub fn end_first_run(&mut self, sid: &str, out: &[Value], io: &mut dyn SimIo) {
        self.first_done = true;
        if !self.plugin_present() {
            return;
        }
        let tools = out
            .iter()
            .filter(|m| {
                m.pointer("/params/update/sessionUpdate")
                    .and_then(Value::as_str)
                    == Some("tool_call")
            })
            .count();
        let text = out
            .iter()
            .rev()
            .find_map(|m| {
                (m.pointer("/params/update/sessionUpdate")
                    .and_then(Value::as_str)
                    == Some("agent_message_chunk"))
                .then(|| {
                    m.pointer("/params/update/content/text")
                        .and_then(Value::as_str)
                        .map(String::from)
                })
                .flatten()
            })
            .unwrap_or_default();
        let stop = out
            .iter()
            .rev()
            .find_map(|m| {
                m.pointer("/result/stopReason")
                    .and_then(Value::as_str)
                    .map(String::from)
            })
            .unwrap_or_else(|| "end_turn".into());
        let status = if stop == "end_turn" {
            "completed"
        } else {
            "aborted"
        };
        self.end_line(
            status,
            u32::try_from(tools).unwrap_or(0) + 1,
            &text,
            None,
            None,
        );
        self.after_run(sid, status, io);
    }

    /// The plugin's `afterRun`: a completed run with a goal still active queues the verification prompt.
    fn after_run(&mut self, sid: &str, status: &str, io: &mut dyn SimIo) {
        if status != "completed" || !self.claimed || !self.goal_active(sid) {
            self.due = None;
            if status != "completed" {
                io.log("the loop stopped: a run that did not complete queues nothing");
            }
            return;
        }
        let mut s = self.read_state();
        if let Some(g) = s["activeGoals"].get_mut(sid) {
            // The plugin's verification prompt quotes the goal of the file at this moment (issue 1155).
            io.log(&format!(
                "verification queued for the goal {:?}",
                g["goal"].as_str().unwrap_or("")
            ));
            g["awaitingVerification"] = json!(true);
            self.write_state(&s);
        }
        self.due = Some(Instant::now() + Duration::from_millis(self.script.gap_ms));
    }

    fn pick(&mut self) -> Option<RoundScript> {
        if let Some(q) = self.queue.pop_front() {
            return Some(q);
        }
        if self.next < self.script.rounds.len() {
            self.next += 1;
            return self.script.rounds.get(self.next - 1).cloned();
        }
        if self.script.repeat_last {
            return self.script.rounds.last().cloned();
        }
        None
    }

    fn update(&self, sid: &str, u: Value) -> Value {
        json!({"jsonrpc": "2.0", "method": "session/update", "params": {"sessionId": sid, "update": u}})
    }

    /// Services the input for `wait`: a prompt is answered at once and queued, a cancel is ignored. `Closed` when the client is gone.
    fn busy(&mut self, wait: Duration, io: &mut dyn SimIo) -> Flow {
        let end = Instant::now() + wait;
        loop {
            let left = end.saturating_duration_since(Instant::now());
            match io.recv(left) {
                Recv::Timeout => return Flow::Go,
                Recv::Closed => return Flow::Exit,
                Recv::Line(l) => {
                    let Ok(v) = serde_json::from_str::<Value>(&l) else {
                        continue;
                    };
                    match v["method"].as_str() {
                        // Like the engine: the switch is confirmed at once and holds from the next run on.
                        Some("session/set_config_option") => {
                            io.log("option set during a round");
                            let value = &v["params"]["value"];
                            io.emit(json!({"jsonrpc": "2.0", "id": v["id"], "result": {"configOptions": [{"id": "model", "category": "model", "currentValue": value, "options": []}]}}));
                        }
                        Some("session/prompt") => {
                            io.log("prompt queued during a round");
                            io.emit(json!({"jsonrpc": "2.0", "id": v["id"], "result": {"stopReason": "end_turn"}}));
                            self.queue.push_back(RoundScript {
                                marks: prompt_marks(&v),
                                ..self.script.queued.clone()
                            });
                        }
                        Some("session/cancel") if self.honor_cancel => {
                            io.log("session/cancel ends the round");
                            self.cancelled = true;
                            return Flow::Go;
                        }
                        Some("session/cancel") => io.log("session/cancel ignored by the goal loop"),
                        _ => {}
                    }
                }
            }
            if left.is_zero() {
                return Flow::Go;
            }
        }
    }

    /// Emits the edit of a round as a tool call that carries the diff; returns the number of calls made.
    fn emit_edit(&mut self, sid: &str, path: &str, text: &str, io: &mut dyn SimIo) -> u32 {
        self.ids += 1;
        let id = format!("g-{}", self.ids);
        io.emit(self.update(sid, json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": format!("Edit {path}"), "kind": "edit", "status": "pending"})));
        io.emit(self.update(
            sid,
            json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed",
                "content": [{"type": "diff", "path": path, "oldText": null, "newText": text}]}),
        ));
        1
    }

    /// Runs one follow-up round (or the run a client prompt asked for) and returns how it ended.
    fn exec_round(&mut self, sid: &str, r: &RoundScript, io: &mut dyn SimIo) -> (String, Flow) {
        self.cancelled = false;
        self.start_line(&r.marks);
        io.log(&format!("round {} starts", self.starts));
        if r.delay_ms > 0 && matches!(self.busy(Duration::from_millis(r.delay_ms), io), Flow::Exit)
        {
            return (r.status.clone(), Flow::Exit);
        }
        let mut calls = 0u32;
        let edit_at = if r.edit_first {
            Some(0)
        } else {
            r.edit_after_calls
        };
        let mut edited = false;
        for (i, (title, kind)) in r.tools.iter().enumerate() {
            if self.cancelled {
                break;
            }
            if let (Some(at), Some((path, text))) = (edit_at, &r.edit)
                && !edited
                && u32::try_from(i).is_ok_and(|i| i == at)
            {
                calls += self.emit_edit(sid, path, text, io);
                edited = true;
            }
            if i > 0
                && r.tool_gap_ms > 0
                && matches!(
                    self.busy(Duration::from_millis(r.tool_gap_ms), io),
                    Flow::Exit
                )
            {
                return (r.status.clone(), Flow::Exit);
            }
            if self.cancelled {
                break;
            }
            self.ids += 1;
            let id = format!("g-{}", self.ids);
            let carried = r.tool_io.get(i).cloned().unwrap_or_default();
            let mut call = json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": title, "kind": kind, "status": "pending"});
            if let Some(input) = carried.input {
                call["rawInput"] = input;
            }
            io.emit(self.update(sid, call));
            if carried.open {
                // not answered while the round is open: the answer comes when the round ends
                self.open_calls.push(id);
                calls += 1;
                continue;
            }
            let status = if carried.failed {
                "failed"
            } else {
                "completed"
            };
            let mut done =
                json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": status});
            if let Some(output) = carried.output {
                done["rawOutput"] = output;
            }
            io.emit(self.update(sid, done));
            calls += 1;
        }
        if !edited
            && !self.cancelled
            && let Some((path, text)) = &r.edit
        {
            calls += self.emit_edit(sid, path, text, io);
        }
        if let Some(summary) = r.complete.as_ref().filter(|_| !self.cancelled) {
            self.ids += 1;
            let id = format!("g-{}", self.ids);
            let title = format!("mark_goal_complete: {}", json!({"summary": summary}));
            io.emit(self.update(sid, json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": title, "kind": "other", "status": "pending", "rawInput": {"summary": summary}})));
            let mut s = self.read_state();
            let awaiting = s["activeGoals"]
                .get(sid)
                .is_some_and(|g| g["awaitingVerification"] == json!(true));
            let out = if r.refuse || !awaiting {
                io.log("completion refused (not after a verification prompt)");
                json!({"completed": false, "message": "Do not call mark_goal_complete until the follow-up verification prompt asks whether the goal is complete."})
            } else {
                let goal = s["activeGoals"][sid]["goal"].clone();
                if let Some(o) = s["activeGoals"].as_object_mut() {
                    o.remove(sid);
                }
                self.write_state(&s);
                json!({"completed": true, "goal": goal, "summary": summary})
            };
            io.emit(self.update(sid, json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed", "rawOutput": out})));
            calls += 1;
        }
        // the model's words come after its tool calls, so they are the run's final message
        if !r.text.is_empty() && !self.cancelled {
            io.emit(self.update(sid, json!({"sessionUpdate": "agent_message_chunk", "content": {"type": "text", "text": r.text}})));
        }
        if r.hold_ms > 0
            && !self.cancelled
            && matches!(self.busy(Duration::from_millis(r.hold_ms), io), Flow::Exit)
        {
            return (r.status.clone(), Flow::Exit);
        }
        // the calls the script left open end with the round: a cancel aborts them and brings no text back
        for id in std::mem::take(&mut self.open_calls) {
            let out = if self.cancelled {
                json!({"finishReason": "aborted", "iterations": 3, "text": "", "usage": {"inputTokens": 100, "outputTokens": 10}})
            } else {
                json!({"finishReason": "completed", "iterations": 3, "text": "The review is finished.", "usage": {"inputTokens": 100, "outputTokens": 10}})
            };
            io.emit(self.update(sid, json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed", "rawOutput": out})));
        }
        if self.cancelled {
            self.swallow_left = self.script.swallow_after_cancel;
        }
        let status = if self.cancelled {
            "aborted".to_string()
        } else {
            r.status.clone()
        };
        let iterations = if r.iterations > 0 {
            r.iterations
        } else {
            calls + 1
        };
        if let Some(u) = r.usage.filter(|_| self.script.session_usage) {
            self.spent.input += u.input;
            self.spent.output += u.output;
            self.spent.cache_read += u.cache_read;
            self.spent.cache_write += u.cache_write;
            let figure = json!({"sessionUpdate": "session_info_update", "_meta": {"harness": {"sessionUsage": self.spent.acp()}}});
            io.emit(self.update(sid, figure));
        }
        self.end_line(&status, iterations, &r.text, r.error.as_deref(), r.usage);
        io.log(&format!("round {} ends {}", self.ends, status));
        self.after_run(sid, &status, io);
        (status, Flow::Go)
    }

    /// The next follow-up round is due: run it. When the script has no more rounds the loop simply stops.
    pub fn run_due(&mut self, sid: &str, io: &mut dyn SimIo) -> Flow {
        self.due = None;
        if !self.goal_active(sid) {
            io.log("the goal is no longer active: the loop ends");
            return Flow::Go;
        }
        let Some(r) = self.pick() else {
            io.log("the scenario has no more rounds: the loop ends");
            return Flow::Go;
        };
        self.exec_round(sid, &r, io).1
    }

    /// A client prompt after the first. While a round runs or is queued it is answered at once and queued; when the loop is dead it runs
    /// as a normal prompt and is answered when it ends.
    pub fn client_prompt(&mut self, sid: &str, id: &Value, io: &mut dyn SimIo) -> Flow {
        self.client_prompt_marked(sid, id, Vec::new(), io)
    }

    /// [`Self::client_prompt`] for a prompt whose text carries the harness's marks `marks` ([`prompt_marks`], issue 1410): the run it becomes
    /// names them on its start and its end line.
    pub fn client_prompt_marked(
        &mut self,
        sid: &str,
        id: &Value,
        marks: Vec<String>,
        io: &mut dyn SimIo,
    ) -> Flow {
        if self.swallow_left > 0 {
            self.swallow_left -= 1;
            io.log("prompt dropped: the cancelled run is still unwinding");
            io.emit(json!({"jsonrpc": "2.0", "id": id, "result": {"stopReason": "end_turn", "usage": {"inputTokens": 0, "outputTokens": 0, "totalTokens": 0}}}));
            return Flow::Go;
        }
        if self.due.is_some() {
            io.log("prompt queued during a round");
            io.emit(json!({"jsonrpc": "2.0", "id": id, "result": {"stopReason": "end_turn"}}));
            self.queue.push_back(RoundScript {
                marks,
                ..self.script.queued.clone()
            });
            return Flow::Go;
        }
        io.log("prompt runs on a dead loop");
        // The plugin's `beforeRun` (`claimPendingGoal`, called at the start of every run): a session with no active goal claims the pending
        // one.
        self.claim_pending(sid, true, io);
        // The run is this prompt's: its input holds this prompt's marks, whatever script it plays.
        let r = RoundScript {
            marks,
            ..self.pick().unwrap_or_else(|| self.script.queued.clone())
        };
        // a prompt's own run honours `session/cancel`, as the first prompt's does
        self.honor_cancel = true;
        let (status, flow) = self.exec_round(sid, &r, io);
        self.honor_cancel = false;
        io.emit(reply_for(&status, id, r.usage, r.reply.as_deref()));
        flow
    }

    /// The script names a run for the first prompt.
    pub fn first_scripted(&self) -> bool {
        self.script.first.is_some()
    }

    /// The first prompt of a script with a `first` run: the run is the scripted round, `session/cancel` ends it, and the prompt is answered
    /// by how it ended. Call `begin_first_run` first (the plugin claims the goal at the start of the run).
    pub fn first_prompt_scripted(&mut self, sid: &str, id: &Value, io: &mut dyn SimIo) -> Flow {
        let r = self.script.first.clone().unwrap_or_default();
        self.honor_cancel = true;
        let (status, flow) = self.exec_round(sid, &r, io);
        self.honor_cancel = false;
        self.first_done = true;
        if matches!(flow, Flow::Go) {
            io.emit(reply_for(&status, id, r.usage, r.reply.as_deref()));
        }
        flow
    }

    /// The client closed or a request was a cancel with no round to cancel.
    pub fn cancel_seen(&mut self, io: &mut dyn SimIo) {
        io.log("session/cancel ignored by the goal loop");
    }
}

/// The stop reasons a run that completes may answer its prompt with in place of `end_turn` (`reply` of its script).
const COMPLETED_STOPS: [&str; 3] = ["max_tokens", "refusal", "max_turn_requests"];

/// The answer to a prompt, by how its run ended; a run that names its tokens reports them, unless it failed (the engine answers an error).
/// A run that failed and names `reply: timeout` gets the pinned engine's own request timeout, as the real engine sends it.
fn reply_for(status: &str, id: &Value, usage: Option<RunTokens>, reply: Option<&str>) -> Value {
    let answer = |stop: &str| {
        let mut result = json!({"stopReason": stop});
        if let Some(u) = usage {
            result["usage"] = u.acp();
        }
        json!({"jsonrpc": "2.0", "id": id, "result": result})
    };
    match status {
        "completed" => answer(
            reply
                .filter(|r| COMPLETED_STOPS.contains(r))
                .unwrap_or("end_turn"),
        ),
        "aborted" => answer("cancelled"),
        _ if reply == Some("timeout") => {
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "data": {"errorName": "TimeoutError", "isRetryable": true,
                "message": "The operation timed out.", "phase": "request"}, "message": "Internal error: The operation timed out."}})
        }
        _ => {
            json!({"jsonrpc": "2.0", "id": id, "error": {"code": -32603, "data": {"errorName": "ServiceUnavailableException", "isRetryable": true, "statusCode": 503}, "message": "Internal error: Service unavailable"}})
        }
    }
}
