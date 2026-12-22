//! A small Amazon States Language walker for `statemachines/direct.asl.json`: Task (Lambda invoke, the asynchronous
//! `InvocationType: Event` call and `waitForTaskToken`, whose timeout may be a `TimeoutSecondsPath`), Choice, Pass, Wait (`SecondsPath` only: the clock moves by the seconds
//! through [`Lambdas::sleep`], whose default moves the fakes' clock, and each wait is recorded), Succeed and Fail, the Choice rules `IsPresent`, `BooleanEquals`,
//! `NumericLessThanEquals` and `And`, `Parameters`, `ResultSelector`,
//! `ResultPath` (a `null` one in a Task or in a Catch leaves the state as it was), `Retry` with attempt
//! counting (no sleeping), `Catch`, `$$.Task.Token`, `$$.Execution.StartTime` ([`EXECUTION_START`]), the two intrinsic functions the definition uses,
//! `States.JsonMerge` and `States.MathAdd`, and the Choice rules `IsPresent`, `BooleanEquals`, `NumericLessThan`, `And` and
//! `TimestampGreaterThanEqualsPath` (with `$$.State.EnteredTime`, the fakes' clock). It runs the real definition against in-process fakes of the four Lambdas, so a wrong path, a
//! missing key or a mistyped error name fails a test instead of a deployed run.
//!
//! Issue 1471: it also walks `statemachines/prcheck.asl.json` ([`prcheck_definition`]): the Choice rule `StringEquals` and a Task of
//! `arn:aws:states:::codebuild:startBuild.sync` ([`BUILD_SYNC`]), whose build the fake scripts ([`Lambdas::build`]): its success, or an
//! error whose `Cause` the Catch writes as given (Step Functions puts the build's own JSON there), with `ResultPath` and no Retry.
//!
//! Not a general interpreter: a state type or field it does not know is a panic, so the definition cannot grow past
//! what the tests cover without the walker growing with it.
#![allow(clippy::unwrap_used)]

use serde_json::{Map, Value, json};
use std::collections::BTreeMap;

/// The Lambda function names the substitutions stand for.
pub const FUNCTIONS: [(&str, &str); 4] = [
    ("${RunSessionArn}", "run-session"),
    ("${RepoGatewayArn}", "repo-gateway"),
    ("${BundleValidatorArn}", "bundle-validator"),
    ("${PackagerArn}", "packager"),
];

/// Issue 1471: the resource of the build task of `statemachines/prcheck.asl.json`, which runs a CodeBuild build and waits for its end.
pub const BUILD_SYNC: &str = "arn:aws:states:::codebuild:startBuild.sync";

/// The start time of every walked execution (`$$.Execution.StartTime`): the fakes' clock `T0`, 2026-09-21T14:13:20Z.
pub const EXECUTION_START: &str = "2026-09-21T14:13:20.000Z";

/// Issue 1395: the history events a Standard execution writes, as `crates/run-session/src/hold.rs` counts them: the execution's start
/// and end (1 each); a Task state entered and exited (2) plus 3 for each attempt (scheduled, started, and succeeded or failed), and one
/// more for each attempt of a `waitForTaskToken` state (its token was submitted); a Choice, Pass, Wait, Succeed or Fail state 2.
pub const TASK_EVENTS: u64 = 2;
pub const ATTEMPT_EVENTS: u64 = 3;
pub const OTHER_STATE_EVENTS: u64 = 2;
/// Issue 1471: a task that runs a job and waits for it (`.sync`, the build task [`BUILD_SYNC`]) also writes that the job was submitted:
/// one more event per attempt, counted as a `waitForTaskToken` attempt's token is.
pub const SYNC_EVENTS: u64 = 1;

/// How a `waitForTaskToken` state ends after its Lambda returned.
#[derive(Clone, Debug)]
pub enum Wait {
    Success(Value),
    HeartbeatTimeout,
    Timeout,
    Fail(String, String),
}

pub trait Lambdas {
    /// The Lambda's payload, or `(errorType, errorMessage)`.
    fn invoke(&mut self, function: &str, payload: Value) -> Result<Value, (String, String)>;
    /// An asynchronous call (`InvocationType: Event`): Lambda queues the event and answers 202 at once, so the only failure the
    /// machine sees is the call itself failing, as `(errorType, errorMessage)`. Whatever the function does with the event is not part
    /// of the walk. A fake that has no asynchronous call refuses it.
    fn event(&mut self, function: &str, payload: Value) -> Result<(), (String, String)> {
        let _ = payload;
        panic!("event not supported by this fake: {function}")
    }
    /// What happens to the task after `invoke` of a `waitForTaskToken` state returned (`token` is this attempt's).
    fn wait(&mut self, function: &str, token: &str) -> Wait;
    /// Issue 1420: what ends a `waitForTaskToken` task whose timeout is the state's `TimeoutSecondsPath` (`seconds`, read from the state's
    /// input), after its Lambda returned. The default is that no one sends the callback: the task waits its whole timeout, the clock
    /// moves by it ([`Lambdas::sleep`]), and the task fails with `States.Timeout`.
    fn wait_timed(&mut self, function: &str, token: &str, seconds: u64) -> Wait {
        let _ = (function, token);
        self.sleep(seconds);
        Wait::Timeout
    }
    /// A Wait state of the machine (`Pause` of issue 1402, `PlanningWait` of issue 1395) sleeps `seconds`. The default moves the fakes'
    /// clock by it and records it ([`super::fakes::sleep_in_machine`]); no Lambda runs and no time passes. A fake with a clock of its own
    /// moves that one instead.
    fn sleep(&mut self, seconds: u64) {
        super::fakes::sleep_in_machine(seconds * 1000);
    }
    /// Issue 1471: one CodeBuild build of a [`BUILD_SYNC`] task, started with `params` (the state's evaluated `Parameters`): the
    /// build's JSON when it succeeded, or `(Error, Cause)` as Step Functions reports the task's failure. A fake without builds refuses it.
    fn build(&mut self, params: Value) -> Result<Value, (String, String)> {
        panic!("build not supported by this fake: {params}")
    }
}

#[derive(Debug)]
pub struct Walked {
    pub output: Value,
    /// Every state entered, in order (a retried state appears once per entry, not per attempt).
    pub trace: Vec<String>,
    /// The same states with the data each one was entered with.
    pub entered: Vec<(String, Value)>,
    /// `(state, retries)` for the states that retried.
    pub retries: Vec<(String, u32)>,
    /// `(state, error name)` of every Catch that fired.
    pub caught: Vec<(String, String)>,
    /// `(state, seconds)` of every Wait state entered, in order.
    pub waits: Vec<(String, u64)>,
    /// Issue 1420: the pause each decision of `NextSlice` to go on asked for (`$.loop.pauseS` as `SliceChoice` is entered from
    /// `NextSlice`), in order, 0 for none. The machine waits a pause through `PauseCheck` (inside its Lambda) and the Wait state
    /// `Pause`, so one pause is no longer one entry of [`Walked::waits`].
    pub pauses: Vec<u64>,
    /// `(Error, Cause)` of the Fail state the execution ended in; `None` for an execution that ended in a Succeed state or at
    /// a state with `End`.
    pub failed: Option<(String, String)>,
    /// Issue 1395: the history events the walk wrote, counted as [`TASK_EVENTS`], [`ATTEMPT_EVENTS`] and [`OTHER_STATE_EVENTS`] say.
    pub events: u64,
}

impl Walked {
    /// Issue 1395: the seconds each Wait state slept, in order, without the state names of [`Walked::waits`].
    pub fn wait_seconds(&self) -> Vec<u64> {
        self.waits.iter().map(|(_, s)| *s).collect()
    }
}

pub fn definition(path: &str) -> Value {
    let mut text = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"));
    for (placeholder, name) in FUNCTIONS {
        text = text.replace(placeholder, name);
    }
    serde_json::from_str(&text).unwrap()
}

pub fn direct_definition() -> Value {
    definition(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../statemachines/direct.asl.json"
    ))
}

/// Issue 1471: `statemachines/prcheck.asl.json`, the machine the pull request rule starts. `${ProjectName}` stays as written: no
/// Lambda stands for it.
pub fn prcheck_definition() -> Value {
    definition(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../statemachines/prcheck.asl.json"
    ))
}

/// `statemachines/direct-run-ended.asl.json`: the machine the run-ended rule starts.
pub fn reaper_definition() -> Value {
    definition(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../statemachines/direct-run-ended.asl.json"
    ))
}

fn get<'a>(v: &'a Value, path: &str) -> Option<&'a Value> {
    let rest = path.strip_prefix('$')?;
    let mut cur = v;
    for part in rest.split('.').filter(|p| !p.is_empty()) {
        cur = cur.get(part)?;
    }
    Some(cur)
}

fn set(root: &mut Value, path: &str, value: Value) {
    if path == "$" {
        *root = value;
        return;
    }
    let parts: Vec<&str> = path
        .strip_prefix("$.")
        .unwrap_or_else(|| panic!("ResultPath {path}"))
        .split('.')
        .collect();
    let mut cur = root;
    for (i, p) in parts.iter().enumerate() {
        if !cur.is_object() {
            *cur = json!({});
        }
        let map = cur.as_object_mut().unwrap();
        if i + 1 == parts.len() {
            map.insert((*p).to_string(), value);
            return;
        }
        cur = map.entry((*p).to_string()).or_insert_with(|| json!({}));
    }
}

struct Ctx<'a> {
    input: &'a Value,
    token: Option<&'a str>,
}

fn resolve(path: &str, cx: &Ctx<'_>) -> Value {
    if path == "$$.Execution.StartTime" {
        return json!(EXECUTION_START);
    }
    if path == "$$.Task.Token" {
        return json!(
            cx.token
                .expect("$$.Task.Token outside a waitForTaskToken state")
        );
    }
    get(cx.input, path)
        .unwrap_or_else(|| panic!("the path {path} does not exist in {}", cx.input))
        .clone()
}

fn intrinsic(expr: &str, cx: &Ctx<'_>) -> Value {
    // Issue 1395 part two: `States.MathAdd(<path>, <integer>)`, whose path must select an integer (Step Functions fails the execution
    // otherwise, so the walker panics).
    if let Some(inner) = expr
        .strip_prefix("States.MathAdd(")
        .and_then(|s| s.strip_suffix(')'))
    {
        let args: Vec<&str> = inner.split(',').map(str::trim).collect();
        assert_eq!(args.len(), 2, "{expr}");
        let a = resolve(args[0], cx)
            .as_i64()
            .unwrap_or_else(|| panic!("{expr}: {} selects no integer", args[0]));
        let b: i64 = args[1]
            .parse()
            .unwrap_or_else(|_| panic!("{expr}: {}", args[1]));
        return json!(a + b);
    }
    let inner = expr
        .strip_prefix("States.JsonMerge(")
        .and_then(|s| s.strip_suffix(')'))
        .unwrap_or_else(|| panic!("unsupported intrinsic function {expr}"));
    let args: Vec<&str> = inner.split(',').map(str::trim).collect();
    assert_eq!(args.len(), 3, "{expr}");
    assert_eq!(
        args[2], "false",
        "{expr}: only a shallow merge is supported"
    );
    let (a, b) = (resolve(args[0], cx), resolve(args[1], cx));
    let mut out: Map<String, Value> = a.as_object().expect("JsonMerge needs objects").clone();
    for (k, v) in b.as_object().expect("JsonMerge needs objects") {
        out.insert(k.clone(), v.clone());
    }
    Value::Object(out)
}

fn evaluate(template: &Value, cx: &Ctx<'_>) -> Value {
    match template {
        Value::Object(m) => {
            let mut out = Map::new();
            for (k, v) in m {
                match k.strip_suffix(".$") {
                    Some(name) => {
                        let s = v.as_str().unwrap_or_else(|| panic!("{k} must be a string"));
                        let val = if s.starts_with("States.") {
                            intrinsic(s, cx)
                        } else {
                            resolve(s, cx)
                        };
                        out.insert(name.to_string(), val);
                    }
                    None => {
                        out.insert(k.clone(), evaluate(v, cx));
                    }
                }
            }
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(a.iter().map(|x| evaluate(x, cx)).collect()),
        other => other.clone(),
    }
}

/// `$$.State.EnteredTime` of the state the walk is in: the fakes' clock, as Step Functions writes it (milliseconds, `Z`).
fn entered_time() -> String {
    let ms = super::fakes::clock_ms();
    let secs = i64::try_from(ms / 1000).unwrap();
    let whole = harness_protocol::common::rfc3339_of_unix(secs);
    format!("{}.{:03}Z", whole.trim_end_matches('Z'), ms % 1000)
}

/// A timestamp of a Choice rule as Unix milliseconds (`YYYY-MM-DDTHH:MM:SS[.fff]Z`); a value that is none compares false.
fn timestamp_ms(v: &Value) -> Option<u64> {
    let t = v.as_str()?;
    let secs = harness_protocol::common::parse_utc_unix(&format!("{}Z", t.get(..19)?))?;
    let frac = t
        .get(19..)
        .and_then(|f| f.strip_prefix('.'))
        .map_or(0, |f| {
            let digits: String = f.chars().take_while(char::is_ascii_digit).take(3).collect();
            format!("{digits:0<3}").parse::<u64>().unwrap_or(0)
        });
    Some(u64::try_from(secs).ok()? * 1000 + frac)
}

fn choice(rule: &Value, state: &Value) -> bool {
    // Issue 1395 part two: `And` of rules, evaluated in order (a later rule is not evaluated once one is false, as Step Functions does,
    // so an `IsPresent` first keeps a missing path from failing the execution).
    if let Some(all) = rule.get("And").and_then(Value::as_array) {
        return all.iter().all(|r| choice(r, state));
    }
    let var = rule["Variable"].as_str().unwrap();
    let entered;
    let found = if var == "$$.State.EnteredTime" {
        entered = json!(entered_time());
        Some(&entered)
    } else {
        get(state, var)
    };
    if let Some(bound) = rule.get("NumericLessThanEquals").and_then(Value::as_f64) {
        return found.and_then(Value::as_f64).is_some_and(|v| v <= bound);
    }
    if let Some(want) = rule.get("IsPresent").and_then(Value::as_bool) {
        return found.is_some() == want;
    }
    if let Some(want) = rule.get("BooleanEquals").and_then(Value::as_bool) {
        return found.and_then(Value::as_bool) == Some(want);
    }
    // Issue 1471: a string compared with a string; a value that is no string compares false, as in Step Functions.
    if let Some(want) = rule.get("StringEquals").and_then(Value::as_str) {
        return found.and_then(Value::as_str) == Some(want);
    }
    // A comparison over a path that is not there fails the execution in Step Functions (States.Runtime): the walker panics.
    let value = || found.unwrap_or_else(|| panic!("the path {var} does not exist in {state}"));
    if let Some(bound) = rule.get("NumericLessThan").and_then(Value::as_f64) {
        return value().as_f64().is_some_and(|v| v < bound);
    }
    if let Some(path) = rule
        .get("TimestampGreaterThanEqualsPath")
        .and_then(Value::as_str)
    {
        let other =
            get(state, path).unwrap_or_else(|| panic!("the path {path} does not exist in {state}"));
        return matches!((timestamp_ms(value()), timestamp_ms(other)), (Some(a), Some(b)) if a >= b);
    }
    panic!("unsupported Choice rule {rule}");
}

fn error_object(name: &str, message: &str) -> Value {
    json!({"Error": name, "Cause": json!({"errorMessage": message, "errorType": name}).to_string()})
}

fn matches(errors: &Value, name: &str) -> bool {
    errors.as_array().unwrap().iter().any(|e| {
        e == name || e == "States.ALL" || (e == "States.TaskFailed" && !name.starts_with("States."))
    })
}

pub fn walk(def: &Value, input: Value, lambdas: &mut dyn Lambdas) -> Walked {
    let states = def["States"].as_object().unwrap();
    let mut name = def["StartAt"].as_str().unwrap().to_string();
    let mut state = input;
    let mut trace = Vec::new();
    let mut entered = Vec::new();
    let mut retries: BTreeMap<String, u32> = BTreeMap::new();
    let mut caught = Vec::new();
    let mut waits = Vec::new();
    let mut pauses = Vec::new();
    let mut failed = None;
    let mut token_n = 0u32;
    // The execution's start; its end is added after the walk.
    let mut events = 1u64;
    for _ in 0..4_000 {
        let st = &states[&name];
        if name == "SliceChoice"
            && trace.last().map(String::as_str) == Some("NextSlice")
            && get(&state, "$.loop.continue").and_then(Value::as_bool) == Some(true)
        {
            pauses.push(
                get(&state, "$.loop.pauseS")
                    .and_then(Value::as_u64)
                    .unwrap_or(0),
            );
        }
        events += if st["Type"] == "Task" {
            TASK_EVENTS
        } else {
            OTHER_STATE_EVENTS
        };
        trace.push(name.clone());
        entered.push((name.clone(), state.clone()));
        match st["Type"].as_str().unwrap() {
            "Choice" => {
                let next = st["Choices"]
                    .as_array()
                    .unwrap()
                    .iter()
                    .find(|r| choice(r, &state))
                    .map(|r| r["Next"].as_str().unwrap())
                    .unwrap_or_else(|| {
                        st["Default"]
                            .as_str()
                            .expect("Choice with no match and no Default")
                    });
                name = next.to_string();
            }
            "Pass" => {
                let cx = Ctx {
                    input: &state,
                    token: None,
                };
                let result = match (st.get("Parameters"), st.get("Result")) {
                    (Some(p), _) => evaluate(p, &cx),
                    (None, Some(r)) => r.clone(),
                    (None, None) => state.clone(),
                };
                match st.get("ResultPath").and_then(Value::as_str) {
                    Some(path) => set(&mut state, path, result),
                    None => state = result,
                }
                match st.get("Next").and_then(Value::as_str) {
                    Some(n) => name = n.to_string(),
                    None => break,
                }
            }
            // A Wait state with `SecondsPath` (the one form the definition uses: `Pause` of issue 1402, `PlanningWait` of issue 1395), which
            // must select a non-negative integer; the state passes its input on unchanged.
            "Wait" => {
                let path = st["SecondsPath"].as_str().unwrap_or_else(|| {
                    panic!("{name}: this walker reads a Wait state's SecondsPath only")
                });
                let seconds = get(&state, path)
                    .and_then(Value::as_u64)
                    .unwrap_or_else(|| {
                        panic!("{name}: {path} is no whole number of seconds in {state}")
                    });
                waits.push((name.clone(), seconds));
                lambdas.sleep(seconds);
                name = st["Next"].as_str().unwrap().to_string();
            }
            "Succeed" => break,
            "Fail" => {
                // `Error` and `Cause` are text, or `ErrorPath` and `CausePath` name where the state holds them.
                let text = |plain: &str, path: &str| match (st.get(plain), st.get(path)) {
                    (Some(v), None) => v.as_str().unwrap().to_string(),
                    (None, Some(p)) => {
                        let found = get(&state, p.as_str().unwrap())
                            .unwrap_or_else(|| panic!("{path} {p} does not exist in {state}"));
                        found.as_str().unwrap().to_string()
                    }
                    (None, None) => String::new(),
                    (Some(_), Some(_)) => panic!("{name}: {plain} and {path} together"),
                };
                failed = Some((text("Error", "ErrorPath"), text("Cause", "CausePath")));
                break;
            }
            // Issue 1471: a CodeBuild build that the state waits for. One attempt (the definition gives it no Retry); its failure is caught
            // with the Cause as given.
            "Task" if st["Resource"] == BUILD_SYNC => {
                assert!(
                    st.get("Retry").is_none(),
                    "{name}: this walker gives a build task no Retry"
                );
                events += ATTEMPT_EVENTS + SYNC_EVENTS;
                let cx = Ctx {
                    input: &state,
                    token: None,
                };
                match lambdas.build(evaluate(&st["Parameters"], &cx)) {
                    Ok(build) => {
                        match st.get("ResultPath") {
                            Some(Value::Null) => {}
                            Some(Value::String(path)) => set(&mut state, path, build),
                            None => state = build,
                            Some(other) => panic!("{name}: ResultPath {other}"),
                        }
                        match st.get("Next").and_then(Value::as_str) {
                            Some(n) => name = n.to_string(),
                            None => break,
                        }
                    }
                    Err((e, cause)) => {
                        let catcher = st
                            .get("Catch")
                            .and_then(Value::as_array)
                            .and_then(|cs| cs.iter().find(|c| matches(&c["ErrorEquals"], &e)))
                            .unwrap_or_else(|| {
                                panic!("state {name} failed with {e} and has no Catch for it")
                            });
                        caught.push((name.clone(), e.clone()));
                        let failure = json!({"Error": e, "Cause": cause});
                        match catcher.get("ResultPath") {
                            Some(Value::Null) => {}
                            Some(Value::String(path)) => set(&mut state, path, failure),
                            None => state = failure,
                            Some(other) => panic!("{name}: Catch ResultPath {other}"),
                        }
                        name = catcher["Next"].as_str().unwrap().to_string();
                    }
                }
            }
            "Task" => {
                let wait_for_token = st["Resource"]
                    .as_str()
                    .unwrap()
                    .ends_with("invoke.waitForTaskToken");
                let mut attempts: BTreeMap<usize, u32> = BTreeMap::new();
                let outcome: Result<Value, (String, String)> = loop {
                    events += ATTEMPT_EVENTS + u64::from(wait_for_token);
                    token_n += 1;
                    let token = format!("token-{token_n}");
                    let cx = Ctx {
                        input: &state,
                        token: wait_for_token.then_some(token.as_str()),
                    };
                    let params = evaluate(&st["Parameters"], &cx);
                    let function = params["FunctionName"].as_str().unwrap().to_string();
                    let payload = params.get("Payload").cloned().unwrap_or(Value::Null);
                    let asynchronous =
                        params.get("InvocationType").and_then(Value::as_str) == Some("Event");
                    assert!(
                        !(asynchronous && wait_for_token),
                        "{name}: an Event invocation cannot wait for a task token"
                    );
                    let mut result = if asynchronous {
                        lambdas
                            .event(&function, payload)
                            .map(|()| json!({"StatusCode": 202}))
                    } else {
                        lambdas
                            .invoke(&function, payload)
                            .map(|p| json!({"Payload": p, "StatusCode": 200}))
                    };
                    if wait_for_token && result.is_ok() {
                        // Issue 1420: a callback task whose timeout the state's input names (the pause of `PauseCheck`).
                        let timed = st.get("TimeoutSecondsPath").and_then(Value::as_str).map(|p| {
                            get(&state, p).and_then(Value::as_u64).unwrap_or_else(|| {
                                panic!("{name}: TimeoutSecondsPath {p} is no whole number of seconds in {state}")
                            })
                        });
                        let ended = match timed {
                            Some(seconds) => lambdas.wait_timed(&function, &token, seconds),
                            None => lambdas.wait(&function, &token),
                        };
                        result = match ended {
                            Wait::Success(v) => Ok(v),
                            Wait::HeartbeatTimeout => {
                                Err(("States.HeartbeatTimeout".into(), "heartbeat".into()))
                            }
                            Wait::Timeout => Err(("States.Timeout".into(), "timeout".into())),
                            Wait::Fail(e, c) => Err((e, c)),
                        };
                    }
                    match result {
                        Ok(v) => break Ok(v),
                        Err((e, msg)) => {
                            let retrier =
                                st.get("Retry").and_then(Value::as_array).and_then(|rs| {
                                    rs.iter()
                                        .enumerate()
                                        .find(|(_, r)| matches(&r["ErrorEquals"], &e))
                                });
                            match retrier {
                                Some((i, r)) => {
                                    let n = attempts.entry(i).or_insert(0);
                                    if *n < r["MaxAttempts"].as_u64().unwrap_or(3) as u32 {
                                        *n += 1;
                                        *retries.entry(name.clone()).or_insert(0) += 1;
                                        continue;
                                    }
                                    break Err((e, msg));
                                }
                                None => break Err((e, msg)),
                            }
                        }
                    }
                };
                match outcome {
                    Ok(raw) => {
                        let cx = Ctx {
                            input: &raw,
                            token: None,
                        };
                        let result = match st.get("ResultSelector") {
                            Some(sel) => evaluate(sel, &cx),
                            None => raw.clone(),
                        };
                        match st.get("ResultPath") {
                            // `null` discards the result: the state's output is its input.
                            Some(Value::Null) => {}
                            Some(Value::String(path)) => set(&mut state, path, result),
                            None => state = result,
                            Some(other) => panic!("{name}: ResultPath {other}"),
                        }
                        match st.get("Next").and_then(Value::as_str) {
                            Some(n) => name = n.to_string(),
                            None => break,
                        }
                    }
                    Err((e, msg)) => {
                        let catcher = st
                            .get("Catch")
                            .and_then(Value::as_array)
                            .and_then(|cs| cs.iter().find(|c| matches(&c["ErrorEquals"], &e)))
                            .unwrap_or_else(|| {
                                panic!(
                                    "state {name} failed with {e} ({msg}) and has no Catch for it"
                                )
                            });
                        caught.push((name.clone(), e.clone()));
                        match catcher.get("ResultPath") {
                            // `null` drops the error: the next state gets the state's input.
                            Some(Value::Null) => {}
                            Some(Value::String(path)) => {
                                set(&mut state, path, error_object(&e, &msg))
                            }
                            None => state = error_object(&e, &msg),
                            Some(other) => panic!("{name}: Catch ResultPath {other}"),
                        }
                        name = catcher["Next"].as_str().unwrap().to_string();
                    }
                }
            }
            other => panic!("unsupported state type {other} in {name}"),
        }
    }
    Walked {
        output: state,
        trace,
        entered,
        retries: retries.into_iter().collect(),
        caught,
        waits,
        pauses,
        failed,
        events: events + 1,
    }
}
