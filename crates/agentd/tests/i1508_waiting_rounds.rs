//! Issue 1508: a goal run that waits for an outside job and looks at it once in a round goes on, and a circle ends where it ended.
//!
//! * a round that only waited adds nothing to the count of rounds with nothing new and resets nothing, whatever its look printed;
//! * a round that starts work counts as before, also when waiting rounds lie between two starts;
//! * while a command the run started earlier still works, the stop between two rounds is held, up to the grace of the rule inside a round;
//! * a run that only waited, or that a working command held, for as many rounds as would have stopped it says so once;
//! * the stop, that event and the log name one program of a list in the code and show nothing else of a command line;
//! * a start of the same job while it still works counts for itself, and the looks a working command holds count for nothing.
//!
//! The tests of many rounds feed the reader and the machine on a clock that is moved by hand. The whole runs wait for real: the fake engine
//! answers an `open` call when its round ends, so a wait of ten seconds takes ten seconds.
#![allow(clippy::unwrap_used)]

use crate::common::plugin_folder;
use crate::direct_support::{Direct, Opts};
use crate::i1439_circles_end::{stop_of, word};
use crate::i1439_memory_and_tree::{claim, driven, text_only, turn};
use crate::i1439_rounds_that_read::{NONCE, done, events, leak, plugin_scenario, round, shell};
use agentd::direct::Deps;
use agentd::direct::goal::GoalHook;
use agentd::direct::goal::command::CommandProbe;
use agentd::direct::goal::machine::{Decision, Fp, Limits, Machine, News, Obs};
use agentd::direct::goal::news::Reader;
use agentd::direct::goal::rounds::RoundEnd;
use agentd::direct::goal::settings::GoalSettings;
use agentd::direct::goal::watch::{Command, WireTools};
use agentd::direct::hooks::{DirectHook, Hooks};
use agentd::engine::goal::goal_engine;
use agentd::engine::tools::TitleStyle;
use agentd::logging::MemoryLog;
use serde_json::{Value, json};
use std::collections::BTreeMap;
use std::sync::Arc;
use std::time::{Duration, Instant};

// ---- many rounds on a clock moved by hand --------------------------------------------------------------------------------------------

/// A call of a round: its commands, what it printed, the seconds it took and whether it succeeded.
#[derive(Clone)]
struct Call {
    commands: Vec<String>,
    printed: String,
    took: u64,
    ok: bool,
}

fn call(command: &str, printed: &str, took: u64) -> Call {
    Call {
        commands: vec![command.to_string()],
        printed: printed.to_string(),
        took,
        ok: true,
    }
}

/// The reader and the machine of one run.
struct Run {
    reader: Reader,
    machine: Machine,
    n: u64,
    /// The engine tells a call's input when it runs, and its answer in `content`.
    late: bool,
    /// A command the run started works all the time.
    works: bool,
}

impl Run {
    fn new() -> Self {
        Self {
            reader: Reader::default(),
            machine: Machine::new(Limits::default()),
            n: 0,
            late: false,
            works: false,
        }
    }

    /// One round with these calls and no changed file; true when the run ended.
    async fn round(&mut self, calls: &[Call]) -> bool {
        self.n += 1;
        for c in calls {
            let begin = |input: Value| json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": "run_commands", "kind": "execute", "status": "pending", "rawInput": input});
            let mut end = json!({"sessionUpdate": "tool_call_update", "toolCallId": "c", "status": "completed"});
            let (updates, title) = if self.late {
                end["content"] =
                    json!([{"type": "content", "content": {"type": "text", "text": c.printed}}]);
                let input = json!({"command": c.commands[0], "cwd": "/work/repo", "description": "Look at the job"});
                let runs = json!({"sessionUpdate": "tool_call_update", "toolCallId": "c", "title": c.commands[0], "kind": "execute", "status": "in_progress", "rawInput": input});
                (vec![begin(json!({})), runs], TitleStyle::NameThenCommand)
            } else {
                end["rawOutput"] =
                    json!([{"query": c.commands[0], "result": c.printed, "success": c.ok}]);
                (
                    vec![begin(json!({"commands": c.commands}))],
                    TitleStyle::NameColonArgs,
                )
            };
            let tools = WireTools {
                completion: "mark_goal_complete",
                delegate: Some("spawn_agent"),
                title,
            };
            for u in &updates {
                self.reader.update(u, tools);
            }
            tokio::time::advance(Duration::from_secs(c.took)).await;
            self.reader.update(&end, tools);
        }
        let at = tokio::time::Instant::now().into_std();
        let end = RoundEnd {
            n: self.n,
            status: "completed".to_string(),
            iterations: 3,
            text: "I looked at the job.".to_string(),
            error: None,
        };
        self.machine.observe(at, Obs::Start { n: self.n });
        self.reader.held = self.works;
        let mut news = self.reader.take();
        news.working = self.works;
        self.machine.observe(at, Obs::News(news));
        self.machine.observe(at, Obs::End { end, fp: Fp::Same });
        matches!(self.machine.decide(at), Decision::Brake(_))
    }

    /// The round of these that ended the run, counted from 1.
    async fn ends(&mut self, rounds: usize, calls: &dyn Fn(usize) -> Vec<Call>) -> Option<usize> {
        for n in 1..=rounds {
            if self.round(&calls(n)).await {
                return Some(n);
            }
        }
        None
    }
}

type Rounds = Box<dyn Fn(usize) -> Vec<Call>>;

/// Every round makes one call of `command`.
fn each(command: &'static str, printed: &'static str, took: u64) -> Rounds {
    Box::new(move |_| vec![call(command, printed, took)])
}

const POLL: &str = "sleep 60; tail -n 1 build.log";

/// Thirty rounds of each honest wait, on both wires: the run goes on.
#[tokio::test(start_paused = true)]
async fn i1508_thirty_rounds_of_an_honest_wait_end_nothing() {
    let waits: Vec<(&str, Rounds)> = vec![
        ("the same line", each(POLL, "building", 60)),
        (
            "a changing line",
            Box::new(|n| vec![call(POLL, &format!("{} of 900 done", 390 + n), 60)]),
        ),
        (
            "gh",
            each("gh run watch 4711 --exit-status", "in progress", 300),
        ),
        (
            "aws",
            each(
                "aws --region eu-west-1 cloudformation wait stack-update-complete --stack-name app",
                "",
                600,
            ),
        ),
        (
            "kubectl",
            each(
                "kubectl -n shop rollout status deployment/web --watch 2>&1",
                "Waiting for deployment rollout",
                120,
            ),
        ),
        (
            "a loop",
            each(
                "for i in 1 2 3 4; do grep -q 'all done' build.log && break; sleep 15; done; tail -n 1 build.log",
                "building",
                60,
            ),
        ),
        (
            "the wait of the lifecycle rules",
            each(
                "timeout ${HAMH_WAIT_S:-100} sh -c 'read p </tmp/run.pid; until test -s /tmp/run.end || ! read _ _ s _ </proc/$p/stat || test $s = Z; do sleep 1; done 2>/dev/null; test -s /tmp/run.end || echo JOB-GONE'",
                "",
                100,
            ),
        ),
        (
            "python",
            each("python3 -c \"import time; time.sleep(60)\"", "", 60),
        ),
        (
            "a look through a filter",
            each(
                "cd /work/repo && sleep 60; tail -n 20 build.log 2>&1 | grep -E 'passed|failed'",
                "",
                60,
            ),
        ),
        (
            "a loop over a status",
            each(
                "until [ \"$(gh run view 4711 --json status -q .status)\" = completed ]; do sleep 30; done",
                "",
                600,
            ),
        ),
        (
            "a loop over seq",
            each(
                "for i in $(seq 1 30); do grep -q '[1-9] (all) done' b.log && break; sleep 5; done; tail -n 3 b.log",
                "",
                150,
            ),
        ),
        (
            "a query",
            each(
                "sleep 60; aws cloudformation describe-stacks --stack-name app --query 'Stacks[0].StackStatus' --output text",
                "UPDATE_IN_PROGRESS",
                61,
            ),
        ),
        (
            "a followed log",
            each(
                "timeout 60 kubectl logs -f deploy/web | grep -c 'ready'",
                "",
                60,
            ),
        ),
        (
            "a look with both kinds of quotes",
            each("sleep 60; grep -c 'all done' \"build.log\"", "0", 60),
        ),
        (
            "a loop that sleeps first",
            each(
                "while sleep 5; do grep -q done b.log && break; done",
                "",
                60,
            ),
        ),
        (
            "a command on two lines",
            each(
                "aws cloudformation wait stack-create-complete \\\n  --stack-name app",
                "",
                600,
            ),
        ),
        (
            "a health look",
            each(
                "sleep 30 && curl -s -o /dev/null -w '%{http_code}' http://127.0.0.1:8000/health",
                "503",
                31,
            ),
        ),
    ];
    let mut ended = Vec::new();
    for (name, wait) in &waits {
        for late in [false, true] {
            let mut run = Run::new();
            run.late = late;
            if let Some(n) = run.ends(30, wait.as_ref()).await {
                ended.push((*name, late, n));
            }
        }
    }
    assert!(
        ended.is_empty(),
        "TRIGGER PRESENT: runs that only waited were ended (wait, late input, round): {ended:?}"
    );
}

/// A job started once and looked at for thirty rounds.
#[tokio::test(start_paused = true)]
async fn i1508_a_job_started_once_and_looked_at_goes_on() {
    let calls = |n: usize| match n {
        1 => vec![call("nohup make test > build.log 2>&1 &", "", 1)],
        _ => vec![
            call(POLL, "building", 60),
            call("ps aux | grep make", "make test", 1),
        ],
    };
    assert_eq!(
        Run::new().ends(31, &calls).await,
        None,
        "TRIGGER PRESENT: the run that waited for its one job was ended"
    );
}

/// A waiting round takes nothing from the count: four rounds with nothing new, waiting rounds that print new lines, and the next round with
/// nothing new is the fifth.
#[tokio::test(start_paused = true)]
async fn i1508_a_waiting_round_is_neutral() {
    let mut run = Run::new();
    let same = each("ls src", "calc.py", 1);
    // The first of them brings an answer nobody saw before.
    assert_eq!(run.ends(5, same.as_ref()).await, None);
    let news = |n: usize| {
        let new: String = (0..5).map(|k| format!("step {}\n", word(n, k))).collect();
        vec![call(POLL, &new, 60)]
    };
    assert_eq!(
        run.ends(12, &news).await,
        None,
        "a waiting round ended the run"
    );
    assert_eq!(
        run.ends(12, same.as_ref()).await,
        Some(1),
        "TRIGGER PRESENT: what a waiting round printed excused the rounds before it"
    );
}

/// Waiting rounds use none of the five rounds in which a changed short answer counts: the circle after them ends as it does alone.
#[tokio::test(start_paused = true)]
async fn i1508_a_waiting_round_uses_no_bound() {
    let mut run = Run::new();
    let polls = |n: usize| vec![call(POLL, &format!("{n} of 900 done"), 60)];
    assert_eq!(
        run.ends(20, &polls).await,
        None,
        "TRIGGER PRESENT: a run that only waited was ended"
    );
    let quick = |n: usize| vec![call("tail -n 1 a.log", &format!("{} left", 90 - n), 1)];
    let alone = Run::new().ends(20, &quick).await;
    assert_eq!((run.ends(20, &quick).await, alone), (Some(11), Some(11)));
}

/// Guards, green on the base too: a round that starts work, or that did not really wait, counts, so the run ends at the round it ended at.
#[tokio::test(start_paused = true)]
async fn i1508_circles_end_at_the_round_they_ended_at() {
    let two =
        |first: &'static str, second: &'static str, printed: &'static str, took: u64| -> Rounds {
            Box::new(move |_| vec![call(first, "", 1), call(second, printed, took)])
        };
    let circles: Vec<(&str, Rounds)> = vec![
        (
            "own tests in the background and a wait",
            two(
                "python -m pytest -q > t.log 2>&1 &",
                "sleep 60; tail -n 1 t.log",
                "3 failed",
                60,
            ),
        ),
        (
            "the same in one command",
            each(
                "python -m pytest -q > t.log 2>&1 & sleep 60; tail -n 1 t.log",
                "3 failed",
                60,
            ),
        ),
        (
            "tests beside a wait in one call",
            Box::new(|_| {
                let mut c = call("python -m pytest -q", "3 failed", 60);
                c.commands.push("sleep 60".to_string());
                vec![c]
            }),
        ),
        (
            "a server and curl",
            each(
                "python -m http.server 8000 & sleep 15; curl -s http://127.0.0.1:8000/",
                "refused",
                15,
            ),
        ),
        (
            "containers and a health look",
            two(
                "docker compose up -d",
                "sleep 30; docker compose ps",
                "unhealthy",
                30,
            ),
        ),
        (
            "a deploy that fails the same way",
            Box::new(|_| {
                let mut c = call(
                    "helm upgrade app ./chart --wait --timeout 5m",
                    "timed out",
                    300,
                );
                c.ok = false;
                vec![c]
            }),
        ),
        (
            "a deploy that waits",
            each(
                "kubectl apply -f web.yaml && kubectl rollout status deployment/web --watch",
                "done",
                90,
            ),
        ),
        (
            "a short sleep",
            each("sleep 1; tail -n 1 build.log", "building", 1),
        ),
        (
            "tests with a limit",
            each("timeout 600 python -m pytest -q", "3 failed", 90),
        ),
        (
            "tests before a wait",
            each("python -m pytest -q; sleep 60", "3 failed", 65),
        ),
        (
            "tests until they pass",
            each(
                "until python -m pytest -q; do sleep 30; done",
                "3 failed",
                120,
            ),
        ),
        (
            "tests inside a look",
            each("sleep 60; echo \"$(python -m pytest -q)\"", "3 failed", 60),
        ),
        (
            "tests between two quotes",
            each(
                "echo \"it's $n\"; python -m pytest -q; echo 'end'; sleep 60",
                "3 failed",
                60,
            ),
        ),
        (
            "tests in a shell of its own",
            each("sh -c 'python -m pytest -q; sleep 60'", "3 failed", 60),
        ),
        (
            "tests behind a here document",
            each(
                "sleep 60; cat <<E | sh\npython -m pytest -q\nE",
                "3 failed",
                60,
            ),
        ),
        ("a watch flag", each("npm test -- --watch", "3 failed", 40)),
        (
            "a push and a wait",
            each("git push origin main; sleep 60", "rejected", 60),
        ),
        (
            "a request that starts a job",
            each(
                "curl -s -X POST http://127.0.0.1/start; sleep 60",
                "queued",
                60,
            ),
        ),
        (
            "tests between two quoted lines",
            each(
                "echo \"== lint [1/2] ==\" && cargo test -q && echo \"== tests [2/2] ==\"; sleep 60",
                "3 failed",
                90,
            ),
        ),
        (
            "a build between two dates",
            each(
                "echo \"[ $(date) ]\" && make test && echo \"[ $(date) ]\"; sleep 60",
                "3 failed",
                90,
            ),
        ),
        (
            "a file that is run",
            each("bash -c \"$(cat run.sh)\"; sleep 60", "3 failed", 90),
        ),
        (
            "the output of a look that is run",
            each("$(cat cmd.txt); sleep 60", "3 failed", 90),
        ),
        (
            "a restart in a namespace named logs",
            each(
                "kubectl -n logs rollout restart deploy/web && kubectl -n logs rollout status deploy/web",
                "done",
                90,
            ),
        ),
        (
            "a copy to a folder named as a look",
            each(
                "aws --no-cli-pager s3 sync list-a s3://b; sleep 60",
                "done",
                90,
            ),
        ),
        (
            "a command that awk runs",
            each(
                "awk -v c='make test' 'BEGIN{c | getline}'; sleep 60",
                "3 failed",
                90,
            ),
        ),
        (
            "a command that sed runs",
            each("sed -n '1e make test' a.log; sleep 60", "3 failed", 90),
        ),
        (
            "a quoted option of a request",
            each(
                "curl -s \"-XPOST\" http://127.0.0.1/start; sleep 60",
                "queued",
                60,
            ),
        ),
        (
            "a request from a file",
            each(
                "curl -K start.conf http://127.0.0.1/; sleep 60",
                "queued",
                60,
            ),
        ),
        (
            "a filter that is a program",
            each("rg --pre ./run.sh x; sleep 60", "3 failed", 90),
        ),
        (
            "a fetch that runs a program",
            each(
                "git fetch --upload-pack 'make test' .; sleep 60",
                "3 failed",
                90,
            ),
        ),
        (
            "tests after a comment with a broken end",
            each(
                "sleep 60 # wait for the job \\\npython -m pytest -q",
                "3 failed",
                90,
            ),
        ),
        (
            "tests between two comments",
            each(
                "sleep 60 # it's on\npython -m pytest -q # it's off",
                "3 failed",
                90,
            ),
        ),
        (
            "tests after a quoted comment",
            each("sleep 60; echo '\n# '; python -m pytest -q", "3 failed", 90),
        ),
        (
            "tests between two here documents",
            each(
                "cat <<E\nit's\nE\npython -m pytest -q\ncat <<E\nit's\nE\nsleep 60",
                "3 failed",
                90,
            ),
        ),
        (
            "a long search before a sleep",
            each("grep -rc parser /data; sleep 10", "none", 300),
        ),
        (
            "tests between two quotes of a shell",
            each(
                "echo \"x sh -c '\"; python -m pytest -q; echo \"'\"; sleep 60",
                "3 failed",
                90,
            ),
        ),
        (
            "tests in a comparison that is printed",
            each("echo [ \"$(make test)\" = a ]; sleep 60", "3 failed", 90),
        ),
        (
            "a shell named in a text",
            each(
                "echo 'run: sh -c '; make test; echo ' ok'; sleep 60",
                "3 failed",
                90,
            ),
        ),
        (
            "an option after a quote",
            each(
                "echo \"result: \"-; make \"unit\" \"-k\"; sleep 60",
                "3 failed",
                90,
            ),
        ),
        (
            "quotes inside a variable",
            each(
                "echo \"${v%'\"'}\"; make test; echo \"${v%'\"'}\"; sleep 60",
                "3 failed",
                90,
            ),
        ),
        (
            "a comparison inside a text",
            each(
                "echo \"state [ \"$(make test)\" = x ]\"; sleep 60",
                "3 failed",
                90,
            ),
        ),
        (
            "two kinds of quotes in Python",
            each(
                "python3 -c \"import time; time.sleep(9)'\"; make test # \"",
                "3 failed",
                90,
            ),
        ),
        (
            "a here document that substitutes",
            each(
                "cat <<true\necho '$(make test)'\ntrue\nsleep 60",
                "3 failed",
                90,
            ),
        ),
        (
            "a value that is evaluated",
            each("[[ 'a[$(make test)]' -eq 0 ]]; sleep 60", "3 failed", 90),
        ),
        (
            "a name that is evaluated",
            each(
                "test -v 'a[$(make test)]'; read 'b[$(make test)]' < f; sleep 60",
                "3 failed",
                90,
            ),
        ),
        (
            "a sum that is evaluated",
            each("echo $['a[$(make test)]']; sleep 60", "3 failed", 90),
        ),
        (
            "a variable that is an option",
            each(
                "printf -v o %s -XPOST; curl \"$o\" http://127.0.0.1/start; sleep 60",
                "3 failed",
                90,
            ),
        ),
        (
            "a variable in an address",
            each(
                "read o < f; curl http://127.0.0.1/start$o; sleep 60",
                "3 failed",
                90,
            ),
        ),
        (
            "a service that is an option",
            each("aws --color wait ec2 run-instances", "3 failed", 90),
        ),
        (
            "a word on two lines",
            each("test\\\n-all; sleep 60", "3 failed", 90),
        ),
        (
            "a wait that removes the project",
            each("docker compose wait --down-project web", "3 failed", 90),
        ),
        (
            "a long search before a minute",
            each("grep -rc x /data; sleep 1m", "3 failed", 400),
        ),
        (
            "tests on a second line of a comparison",
            each("[ \"$(cat a\nmake test)\" = x ]; sleep 60", "3 failed", 90),
        ),
        (
            "a build inside the wait of the lifecycle rules",
            each(
                "timeout ${HAMH_WAIT_S:-100} sh -c 'read p </tmp/run.pid;make; until test -s /tmp/run.end || ! read _ _ s _ </proc/$p/stat || test $s = Z; do sleep 1; done 2>/dev/null; test -s /tmp/run.end || echo JOB-GONE'",
                "3 failed",
                100,
            ),
        ),
        (
            "tests between two broken quotes",
            each("echo 'a\nmake test\necho 'b; sleep 60", "3 failed", 90),
        ),
        (
            "a build behind a file named as a stream",
            each("sleep 60; >&2[ make test", "3 failed", 90),
        ),
        (
            "a build after a broken line and an empty one",
            each("sleep 60; cat a\\\n\nmake test", "3 failed", 90),
        ),
        (
            "tests between a quote of each kind",
            each(
                "echo \"it's\"; make test; echo 'a \"b'; sleep 60",
                "3 failed",
                90,
            ),
        ),
        (
            "a slow search in a loop and a short sleep after it",
            each(
                "for i in 1 2; do grep -rc parser /data; done; sleep 1",
                "none",
                300,
            ),
        ),
        (
            "a pipeline started",
            each("gh workflow run ci.yml && gh run watch", "queued", 60),
        ),
        (
            "tests in a pipe of a shell of its own",
            each(
                "sh -c 'python -m pytest -q | tail -n 1'; sleep 60",
                "3 failed",
                60,
            ),
        ),
        (
            "tests behind an escaped quote",
            each(
                "echo it\\'s & python -m pytest -q 'x'; sleep 60",
                "3 failed",
                60,
            ),
        ),
        (
            "a container that runs a look",
            each("docker run --rm image ls && sleep 60", "calc.py", 60),
        ),
        (
            "a wait that is less than half of the round",
            two("sleep 12", "grep -r parser /data", "none", 40),
        ),
    ];
    let mut found = Vec::new();
    for (name, calls) in &circles {
        let at = Run::new().ends(60, calls.as_ref()).await;
        if at != Some(6) {
            found.push((*name, at));
        }
    }
    assert!(
        found.is_empty(),
        "TRIGGER PRESENT: circles that do not end at round 6: {found:?}"
    );
}

/// Guard: a job started in every fourth round, with a new test name each time and three waiting rounds between two starts. It ends after at
/// most as many starts as a run of the starts alone has rounds.
#[tokio::test(start_paused = true)]
async fn i1508_a_circle_of_starts_with_waits_between_them_ends() {
    let start = |n: usize| {
        let command = format!(
            "python -m pytest -q tests/test_{}.py > t.log 2>&1 &",
            word(n, 1)
        );
        vec![call(&command, "", 1)]
    };
    let alone = Run::new().ends(60, &start).await.unwrap();
    let split = |n: usize| match n % 4 {
        1 => start(n / 4),
        _ => vec![call(POLL, &format!("{} failed", 3 + n), 60)],
    };
    let rounds = Run::new()
        .ends(200, &split)
        .await
        .expect("TRIGGER PRESENT: the circle of starts did not end");
    let starts = rounds.div_ceil(4);
    assert!(
        starts <= alone,
        "TRIGGER PRESENT: {starts} starts in {rounds} rounds; the starts alone end at round {alone}"
    );
}

// ---- whole runs ----------------------------------------------------------------------------------------------------------------------

/// The evidence of a running command, the same at every sample.
#[derive(Debug)]
struct Always(Command);

impl CommandProbe for Always {
    fn rebaseline(&self) {}
    fn sample(&self, _now: Instant) -> Command {
        self.0
    }
}

/// A command the run started an hour ago.
const JOB: Command = Command::Active {
    age: Duration::from_secs(3600),
};

/// A command that works until the log of the run says that the run only waits, or that eight rounds ended.
#[derive(Debug)]
struct UntilTold(Arc<MemoryLog>);

impl CommandProbe for UntilTold {
    fn rebaseline(&self) {}
    fn sample(&self, _now: Instant) -> Command {
        let told = |l: &String| {
            l.contains(" has only waited since ") || l.contains("Goal loop: 8 rounds ended")
        };
        match self.0.lines().iter().any(told) {
            false => JOB,
            true => Command::Idle,
        }
    }
}

/// Three rounds with nothing new end the run, so few rounds of real waiting show the rule.
fn settings() -> GoalSettings {
    let m: BTreeMap<&str, String> = [
        (
            "AGENTD_GOAL_PLUGIN_DIR",
            plugin_folder().display().to_string(),
        ),
        ("AGENTD_GOAL_POLL_MS", "50".to_string()),
        ("AGENTD_GOAL_SETTLE_MS", "600".to_string()),
        ("AGENTD_GOAL_DRAIN_S", "3".to_string()),
        ("AGENTD_GOAL_CLAIM_WAIT_MS", "300".to_string()),
        ("AGENTD_GOAL_EVENTS_EVERY_S", "0".to_string()),
        ("AGENTD_GOAL_IDLE_ROUNDS", "3".to_string()),
    ]
    .into_iter()
    .collect();
    GoalSettings::from_lookup(&|k| m.get(k).cloned())
}

async fn whole(label: &str, rounds: Vec<Value>, s: GoalSettings, evidence: Command) -> Direct {
    let probe = |_: &Direct| Arc::new(Always(evidence)) as Arc<dyn CommandProbe>;
    run_of("cline", plugin_scenario(label, rounds), s, probe).await
}

/// The run of `scenario` with the goal module of `engine`.
async fn run_of(
    engine: &str,
    scenario: &'static str,
    s: GoalSettings,
    probe: impl FnOnce(&Direct) -> Arc<dyn CommandProbe>,
) -> Direct {
    let d = Direct::start(Opts {
        scenario,
        timeout_s: 170,
        ..Opts::default()
    })
    .await;
    let goal = GoalHook::for_engine_with_probe(engine, s, probe(&d)).unwrap();
    let deps = Deps {
        hooks: Some(Hooks::new(vec![goal as Arc<dyn DirectHook>])),
        ..Deps::default()
    };
    let _ = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    d
}

/// A round whose one call waits for eleven seconds and then prints the same line as every other.
fn waits(command: &str) -> Value {
    let mut c = shell(command, "");
    c["open"] = json!(true);
    let mut r = round(vec![c]);
    r["hold_ms"] = json!(11_000);
    r
}

fn went_on(d: &Direct) {
    let brakes = events(d, "brake");
    assert!(
        brakes.is_empty(),
        "TRIGGER PRESENT: the run was ended while it waited: {brakes:?}"
    );
    assert_eq!(events(d, "done").len(), 1, "{}", d.engine_trace());
}

/// Five rounds that each wait for eleven seconds, where three rounds with nothing new end a run.
#[tokio::test(flavor = "multi_thread")]
async fn i1508_a_whole_run_that_waits_goes_on() {
    let mut rounds: Vec<Value> = (0..5)
        .map(|_| waits("sleep 10; tail -n 1 build.log"))
        .collect();
    rounds.push(done());
    went_on(&whole("i1508-wait", rounds, settings(), Command::Idle).await);
}

/// One event says what a run that only waits looks at and since when, once for one wait.
#[tokio::test(flavor = "multi_thread")]
async fn i1508_a_whole_run_that_waits_says_so_once() {
    let mut rounds: Vec<Value> = (0..4).map(|_| waits("gh run watch 4711")).collect();
    rounds.push(done());
    let d = whole("i1508-say", rounds, settings(), Command::Idle).await;
    let said = events(&d, "hold");
    assert_eq!(
        said.len(),
        1,
        "TRIGGER PRESENT: no event says that the run waits: {said:?}"
    );
    let text = said[0]["text"].as_str().unwrap();
    assert!(
        text.starts_with("Goal loop: Cline has only waited since 20"),
        "{text}"
    );
    assert!(
        text.ends_with("(3 rounds); the last look ran gh run watch."),
        "{text}"
    );
    // a line of the client holds 160 characters
    assert!(text.chars().count() <= 160, "{text}");
    // the first of the three waits began more than thirty seconds before the third ended
    assert!(said[0]["ageS"].as_u64().unwrap() >= 30, "{said:?}");
    went_on(&d);
}

/// The same when a quick look follows the third wait. One look at the rounds log reads both ends or one of them, as the machine is fast or slow: one
/// event either way. `i1508_a_wait_is_told_once_however_its_rounds_are_read` holds the numbers.
#[tokio::test(flavor = "multi_thread")]
async fn i1508_a_whole_run_that_waits_says_so_when_rounds_are_read_together() {
    let mut s = settings();
    s.poll = Duration::from_millis(1500);
    let mut rounds: Vec<Value> = (0..3).map(|_| waits("gh run watch 4711")).collect();
    rounds.extend(looks(1));
    let mut last = done();
    last["delay_ms"] = json!(4_000);
    rounds.push(last);
    let d = whole("i1508-say-together", rounds, s, Command::Idle).await;
    let said = events(&d, "hold");
    assert_eq!(
        said.len(),
        1,
        "TRIGGER PRESENT: no event says that the run waits: {said:?}"
    );
}

/// The same in the loop the harness drives itself: four waits, of which the third says it. The engine writes the end of a wait eleven seconds after
/// its begin: a turn is five messages, and the second tells the command.
#[tokio::test(flavor = "multi_thread")]
async fn i1508_a_run_the_harness_drives_says_so_once() {
    let mut turns: Vec<_> = (0..4)
        .map(|_| turn("gh run watch 4711", "in progress"))
        .collect();
    turns.push(claim());
    let dir = driven("i1508-driven", "fake-session-0001", &turns);
    let steps = dir.join("steps");
    let d = Direct::start(Opts {
        scenario: leak(&dir),
        timeout_s: 170,
        engine_env: vec![("FAKE_ACP_STEP_FILE", steps.display().to_string())],
        ..Opts::default()
    })
    .await;
    let goal = GoalHook::new(settings(), goal_engine("opencode").unwrap());
    goal.use_nonce(NONCE);
    let deps = Deps {
        hooks: Some(Hooks::new(vec![goal as Arc<dyn DirectHook>])),
        ..Deps::default()
    };
    let clock = tokio::spawn(async move {
        for n in [2, 7, 12, 17] {
            std::fs::write(&steps, n.to_string()).unwrap();
            tokio::time::sleep(Duration::from_secs(12)).await;
        }
        std::fs::write(&steps, "1000").unwrap();
    });
    let _ = agentd::direct::run_with(&d.app, d.req.clone(), &deps).await;
    clock.await.unwrap();
    let said = events(&d, "hold");
    assert_eq!(said.len(), 1, "{said:?}");
    let text = said[0]["text"].as_str().unwrap();
    assert!(text.contains("(3 rounds)"), "{text}");
    went_on(&d);
}

fn looks(n: usize) -> Vec<Value> {
    (0..n)
        .map(|_| round(vec![shell("tail -n 1 build.log", "building")]))
        .collect()
}

/// Nine quick looks at a command the run started before them and that still works.
#[tokio::test(flavor = "multi_thread")]
async fn i1508_a_working_command_holds_the_stop_between_rounds() {
    let mut rounds = looks(9);
    rounds.push(done());
    went_on(&whole("i1508-job", rounds, settings(), JOB).await);
}

/// The bound of that hold: past the grace since the last changed file the same looks end the run, whatever works.
#[tokio::test(flavor = "multi_thread")]
async fn i1508_the_grace_bounds_the_hold_between_rounds() {
    let mut s = settings();
    s.command_grace = Duration::from_secs(20);
    s.round_window = Duration::from_secs(20);
    let d = whole("i1508-grace", looks(150), s, JOB).await;
    let (_, last, detail) = stop_of(&d, "i1508-grace");
    assert!(
        last > 9,
        "TRIGGER PRESENT: the working command held nothing, the run ended at round {last}: {detail}"
    );
}

/// Guard: a circle that starts its job again in each round is not held, also when a command it started earlier still works.
#[tokio::test(flavor = "multi_thread")]
async fn i1508_a_working_command_does_not_hold_a_circle_of_starts() {
    let starts = (0..12)
        .map(|_| round(vec![shell("docker compose up -d", "started")]))
        .collect();
    let d = whole("i1508-starts", starts, settings(), JOB).await;
    let (_, last, detail) = stop_of(&d, "i1508-starts");
    assert!(last <= 7, "the circle ended at round {last}: {detail}");
}

// ---- the machine alone ---------------------------------------------------------------------------------------------------------------

/// A round with nothing new and no changed file: `calls` model calls, with these news.
fn ended(m: &mut Machine, n: u64, iterations: u32, news: News) -> Option<String> {
    let at = Instant::now();
    let end = RoundEnd {
        n,
        status: "completed".to_string(),
        iterations,
        text: "I looked at the job.".to_string(),
        error: None,
    };
    m.observe(at, Obs::News(news));
    m.observe(at, Obs::End { end, fp: Fp::Same });
    match m.decide(at) {
        Decision::Brake(b) => Some(b.detail),
        _ => None,
    }
}

/// A waiting round has a tool call, so it still ends a row of rounds with none: two such rounds, a wait and one more are not three in a row.
#[test]
fn i1508_a_wait_ends_a_row_of_rounds_with_no_tool_call() {
    let mut m = Machine::new(Limits::default());
    let wait = News {
        waited: Some(Instant::now()),
        ..News::default()
    };
    for (n, (iterations, news)) in (1..).zip([
        (1, News::default()),
        (1, News::default()),
        (3, wait),
        (1, News::default()),
    ]) {
        assert_eq!(
            ended(&mut m, n, iterations, news),
            None,
            "TRIGGER PRESENT: round {n} ended a run that waited in round 3"
        );
    }
}

/// The ends of two rounds are read before the person is told: the count goes from two to four, and the wait is told once all the same.
#[test]
fn i1508_a_wait_is_told_once_however_its_rounds_are_read() {
    let limits = Limits {
        idle_rounds: 3,
        ..Limits::default()
    };
    let mut m = Machine::new(limits);
    let mut told = Vec::new();
    for n in 1..=6 {
        assert_eq!(ended(&mut m, n, 3, quiet(true)), None);
        if n != 3 {
            told.push(m.take_wait().map(|(_, rounds)| rounds));
        }
    }
    assert_eq!(told, [None, None, Some(4), None, None]);
}

/// The command ends after the look of a round: the run gets one more round, in which it can read the result.
#[test]
fn i1508_the_round_after_the_command_ended_can_read_its_result() {
    let mut m = Machine::new(Limits::default());
    let look = |working: bool| News {
        quiet: true,
        working,
        ..News::default()
    };
    for n in 1..=8 {
        assert_eq!(ended(&mut m, n, 3, look(true)), None, "round {n}");
    }
    assert_eq!(
        ended(&mut m, 9, 3, look(false)),
        None,
        "TRIGGER PRESENT: the run was ended before it could read the result"
    );
    // The rounds the command held are no part of the five.
    for n in 10..=13 {
        assert_eq!(
            ended(&mut m, n, 3, look(false)),
            None,
            "TRIGGER PRESENT: round {n} ended a run whose command was held"
        );
    }
    assert!(ended(&mut m, 14, 3, look(false)).is_some());
}

/// The stop does not say of a waiting round between the rounds it compared that nothing new was seen in it.
#[test]
fn i1508_the_stop_says_that_waiting_rounds_are_left_out() {
    let mut m = Machine::new(Limits::default());
    let wait = News {
        waited: Some(Instant::now()),
        ..News::default()
    };
    let stop = (1..=9).find_map(|n| {
        let news = if n % 2 == 0 { wait } else { News::default() };
        ended(&mut m, n, 3, news)
    });
    let detail = stop.expect("five rounds with nothing new");
    assert!(
        detail.contains("Rounds 1 to 9 without those that only waited were compared: "),
        "TRIGGER PRESENT: the stop counts the waiting rounds among those it compared: {detail}"
    );
}

/// A call with no answer when the round ends can have started anything, so a working command does not hold the stop after such a round.
#[test]
fn i1508_a_call_with_no_answer_is_no_look() {
    let mut r = Reader::default();
    let tools = WireTools {
        completion: "mark_goal_complete",
        delegate: Some("spawn_agent"),
        title: TitleStyle::NameColonArgs,
    };
    let call = json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": "run_commands", "kind": "execute", "status": "pending",
        "rawInput": {"commands": ["python -m pytest -q"]}});
    r.update(&call, tools);
    assert!(
        !r.take().quiet,
        "TRIGGER PRESENT: a round whose call has no answer counts as one that started nothing"
    );
}

/// The end of a round can be read before the answer of its last look: that look started nothing.
#[test]
fn i1508_a_look_whose_answer_is_not_read_yet_is_no_work() {
    let mut r = Reader::default();
    let tools = WireTools {
        completion: "mark_goal_complete",
        delegate: Some("spawn_agent"),
        title: TitleStyle::NameColonArgs,
    };
    let call = json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": "run_commands", "kind": "execute", "status": "pending",
        "rawInput": {"commands": ["tail -n 1 build.log"]}});
    r.update(&call, tools);
    assert!(
        r.take().quiet,
        "TRIGGER PRESENT: a look with no answer yet counts as work, so a working command does not hold the stop"
    );
}

/// The end of a round can be read before the answer of its wait, on a slow machine: the round waited all the same, and the answer that comes then is
/// no second wait.
#[tokio::test(start_paused = true)]
async fn i1508_a_wait_whose_answer_is_not_read_yet_is_a_wait() {
    let mut r = Reader::default();
    let tools = WireTools {
        completion: "mark_goal_complete",
        delegate: Some("spawn_agent"),
        title: TitleStyle::NameColonArgs,
    };
    r.update(&json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": "run_commands", "kind": "execute", "status": "pending", "rawInput": {"commands": ["sleep 60"]}}), tools);
    tokio::time::advance(Duration::from_secs(60)).await;
    assert!(
        r.take().waited.is_some(),
        "TRIGGER PRESENT: a wait with no answer yet counts as a round that did not wait"
    );
    r.update(&json!({"sessionUpdate": "tool_call_update", "toolCallId": "c", "status": "completed", "rawOutput": ""}), tools);
    assert!(r.take().waited.is_none(), "one wait made two rounds wait");
}

/// A call that never gets its answer (a cancel) counts in the round it began in and in no later one: the time after the last call of a later round is
/// neither its wait nor its work.
#[tokio::test(start_paused = true)]
async fn i1508_a_call_that_is_never_answered_counts_once() {
    let tools = WireTools {
        completion: "mark_goal_complete",
        delegate: Some("spawn_agent"),
        title: TitleStyle::NameColonArgs,
    };
    let begins = |id: &str, command: &str| json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": "run_commands", "kind": "execute", "status": "pending", "rawInput": {"commands": [command]}});
    let mut waited = Vec::new();
    for (lost, command, took) in [
        ("sleep 60", "tail -n 1 b.log", 1),
        ("make test", "sleep 30", 30),
    ] {
        let mut r = Reader::default();
        r.update(&begins("lost", lost), tools);
        tokio::time::advance(Duration::from_secs(60)).await;
        r.take();
        // The engine tells the input once more.
        r.update(&json!({"sessionUpdate": "tool_call_update", "toolCallId": "lost", "status": "in_progress", "rawInput": {"commands": [lost]}}), tools);
        r.update(&begins("c", command), tools);
        tokio::time::advance(Duration::from_secs(took)).await;
        r.update(&json!({"sessionUpdate": "tool_call_update", "toolCallId": "c", "status": "completed", "rawOutput": ""}), tools);
        // The model writes its message.
        tokio::time::advance(Duration::from_secs(40)).await;
        waited.push(r.take().waited.is_some());
    }
    assert_eq!(
        waited,
        [false, true],
        "TRIGGER PRESENT: a call with no answer is timed in a later round"
    );
}

/// The end of a round is read when the wait of the next round has begun: that wait takes the rest of its time in its own round.
#[tokio::test(start_paused = true)]
async fn i1508_a_wait_begun_before_the_read_counts_in_its_round() {
    let tools = WireTools {
        completion: "mark_goal_complete",
        delegate: Some("spawn_agent"),
        title: TitleStyle::NameColonArgs,
    };
    let mut r = Reader::default();
    r.update(&json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": "run_commands", "kind": "execute", "status": "pending", "rawInput": {"commands": ["sleep 60"]}}), tools);
    tokio::time::advance(Duration::from_secs(1)).await;
    r.take();
    tokio::time::advance(Duration::from_secs(59)).await;
    r.update(&json!({"sessionUpdate": "tool_call_update", "toolCallId": "c", "status": "completed", "rawOutput": ""}), tools);
    assert!(
        r.take().waited.is_some(),
        "TRIGGER PRESENT: a wait lost its time to the round before it"
    );
}

/// The same for a wait of little more than ten seconds: what it lost to the read before does not make it a shorter one.
#[tokio::test(start_paused = true)]
async fn i1508_a_short_wait_begun_before_the_read_is_a_wait() {
    let tools = WireTools {
        completion: "mark_goal_complete",
        delegate: Some("spawn_agent"),
        title: TitleStyle::NameColonArgs,
    };
    let mut r = Reader::default();
    r.update(&json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": "run_commands", "kind": "execute", "status": "pending", "rawInput": {"commands": ["sleep 11"]}}), tools);
    tokio::time::advance(Duration::from_secs(3)).await;
    assert!(r.take().waited.is_none(), "three seconds are no wait");
    tokio::time::advance(Duration::from_secs(8)).await;
    r.update(&json!({"sessionUpdate": "tool_call_update", "toolCallId": "c", "status": "completed", "rawOutput": ""}), tools);
    assert!(
        r.take().waited.is_some(),
        "TRIGGER PRESENT: a wait of eleven seconds was cut by the read of the round before"
    );
}

/// The answer of a call that worked comes after the end of its round was read: the round it comes in did not work, and waited.
#[tokio::test(start_paused = true)]
async fn i1508_a_late_answer_is_no_work_of_the_next_round() {
    let tools = WireTools {
        completion: "mark_goal_complete",
        delegate: Some("spawn_agent"),
        title: TitleStyle::NameColonArgs,
    };
    let mut r = Reader::default();
    let begins = |id: &str, command: &str| json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": "run_commands", "kind": "execute", "status": "pending", "rawInput": {"commands": [command]}});
    let ends = |id: &str| json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed", "rawOutput": ""});
    r.update(&begins("a", "make test"), tools);
    assert!(!r.take().quiet);
    r.update(&ends("a"), tools);
    r.update(&begins("b", "sleep 60"), tools);
    tokio::time::advance(Duration::from_secs(60)).await;
    r.update(&ends("b"), tools);
    assert!(
        r.take().waited.is_some(),
        "TRIGGER PRESENT: a call counted as work in two rounds"
    );
}

/// Calls that are all open as the round ends are timed in the order they began: the wait keeps its time, and the last one is named.
#[tokio::test(start_paused = true)]
async fn i1508_open_calls_are_timed_in_their_order() {
    let tools = WireTools {
        completion: "mark_goal_complete",
        delegate: Some("spawn_agent"),
        title: TitleStyle::NameColonArgs,
    };
    // The reader holds them in no order, another one in each reader.
    for _ in 0..20 {
        let mut r = Reader::default();
        for (id, command) in [("a", "sleep 60"), ("b", "cat b.log"), ("c", "tail b.log")] {
            r.update(&json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": "run_commands", "kind": "execute", "status": "pending", "rawInput": {"commands": [command]}}), tools);
            tokio::time::advance(Duration::from_secs(20)).await;
        }
        assert!(
            r.take().waited.is_some(),
            "TRIGGER PRESENT: a later call took the time of the wait"
        );
        assert_eq!(r.look, Some("tail"));
    }
}

/// A tool that only reads runs no command: the program of the command before it stays the last look.
#[test]
fn i1508_a_look_whose_tool_only_reads_names_nothing() {
    let tools = WireTools {
        completion: "mark_goal_complete",
        delegate: Some("spawn_agent"),
        title: TitleStyle::NameColonArgs,
    };
    let mut r = Reader::default();
    for (kind, input) in [
        ("execute", json!({"commands": ["tail -n 1 b.log"]})),
        ("read", json!({"path": "b.log"})),
    ] {
        r.update(&json!({"sessionUpdate": "tool_call", "toolCallId": "c", "title": "tool", "kind": kind, "status": "pending", "rawInput": input}), tools);
        r.update(&json!({"sessionUpdate": "tool_call_update", "toolCallId": "c", "status": "completed", "rawOutput": ""}), tools);
    }
    r.take();
    assert_eq!(
        r.look,
        Some("tail"),
        "TRIGGER PRESENT: a read is told as a command"
    );
}

/// The last look is named also when the end of its round is read before its answer.
#[test]
fn i1508_a_look_whose_answer_is_not_read_yet_is_named() {
    let tools = WireTools {
        completion: "mark_goal_complete",
        delegate: Some("spawn_agent"),
        title: TitleStyle::NameColonArgs,
    };
    let mut r = Reader::default();
    let begins = |id: &str, command: &str| json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": "run_commands", "kind": "execute", "status": "pending", "rawInput": {"commands": [command]}});
    let ends = |id: &str| json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed", "rawOutput": ""});
    r.update(&begins("a", "tail -n 1 b.log"), tools);
    r.update(&ends("a"), tools);
    r.update(&begins("b", "make -j 2"), tools);
    r.take();
    r.update(&ends("b"), tools);
    assert_eq!(
        r.look,
        Some("make"),
        "TRIGGER PRESENT: an older look is named"
    );
}

/// A check of the goal card has five results that count. The results a waiting round prints use none of them.
#[tokio::test(start_paused = true)]
async fn i1508_a_waiting_round_uses_no_result_of_a_check() {
    let check = "tail -n 1 build.log";
    let circle = |run: &mut Run| run.reader.set_checks(vec![check.to_string()]);
    let quick = |n: usize| vec![call(check, &format!("{} left", 90 - n), 1)];
    let mut alone = Run::new();
    circle(&mut alone);
    let expected = alone.ends(30, &quick).await;
    let mut run = Run::new();
    circle(&mut run);
    let polls = |n: usize| vec![call(POLL, &format!("{n} of 900 done"), 60)];
    assert_eq!(run.ends(20, &polls).await, None);
    assert_eq!(
        run.ends(30, &quick).await,
        expected,
        "TRIGGER PRESENT: the waiting rounds used the results of the check"
    );
}

/// Two calls told together and run one after the other: the look after the wait took a second and not the time of the wait too.
#[tokio::test(start_paused = true)]
async fn i1508_a_look_told_with_the_wait_took_its_own_time() {
    let tools = WireTools {
        completion: "mark_goal_complete",
        delegate: Some("spawn_agent"),
        title: TitleStyle::NameColonArgs,
    };
    let mut r = Reader::default();
    let calls = [("a", "sleep 60", 60), ("b", "tail -n 1 b.log", 1)];
    for (id, command, _) in calls {
        r.update(&json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": "run_commands", "kind": "execute", "status": "pending", "rawInput": {"commands": [command]}}), tools);
    }
    for (id, _, took) in calls {
        tokio::time::advance(Duration::from_secs(took)).await;
        r.update(&json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed", "rawOutput": [{"result": "", "success": true}]}), tools);
    }
    assert!(
        r.take().waited.is_some(),
        "TRIGGER PRESENT: the time of the wait counts for the look after it too"
    );
}

/// A call of the next round that began before the end of this one was read is no call of this round.
#[tokio::test(start_paused = true)]
async fn i1508_a_call_of_the_next_round_is_no_work_of_this_one() {
    let tools = WireTools {
        completion: "mark_goal_complete",
        delegate: Some("spawn_agent"),
        title: TitleStyle::NameColonArgs,
    };
    let mut r = Reader::default();
    let begins = |id: &str| json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": "run_commands", "kind": "execute", "status": "pending", "rawInput": {"commands": ["sleep 60"]}});
    r.update(&begins("a"), tools);
    tokio::time::advance(Duration::from_secs(60)).await;
    r.update(&json!({"sessionUpdate": "tool_call_update", "toolCallId": "a", "status": "completed", "rawOutput": [{"result": "", "success": true}]}), tools);
    tokio::time::advance(Duration::from_secs(2)).await;
    r.update(&begins("b"), tools);
    assert!(
        r.take().waited.is_some(),
        "TRIGGER PRESENT: the first call of the next round made the waiting round count"
    );
}

/// An engine can call a tool that runs a command one that reads: the command says what it is.
#[tokio::test(start_paused = true)]
async fn i1508_a_command_of_a_tool_that_reads_is_judged() {
    let tools = WireTools {
        completion: "mark_goal_complete",
        delegate: Some("spawn_agent"),
        title: TitleStyle::NameColonArgs,
    };
    let mut r = Reader::default();
    for (id, kind, command, took) in [
        ("a", "read", "python -m pytest -q", 1),
        ("b", "execute", "sleep 60", 60),
    ] {
        r.update(&json!({"sessionUpdate": "tool_call", "toolCallId": id, "title": "shell", "kind": kind, "status": "pending", "rawInput": {"command": command}}), tools);
        tokio::time::advance(Duration::from_secs(took)).await;
        r.update(&json!({"sessionUpdate": "tool_call_update", "toolCallId": id, "status": "completed", "rawOutput": "3 failed"}), tools);
    }
    assert!(
        r.take().waited.is_none(),
        "TRIGGER PRESENT: a round that ran the tests under the name of a read counts as one that only waited"
    );
}

// ---- what the harness says of the last look ------------------------------------------------------------------------------------------

/// A round with text only.
fn says() -> Value {
    json!({"text": "The build still works.", "iterations": 1})
}

/// What the person is told of a run that only waits.
fn told(d: &Direct) -> Vec<Value> {
    let mut said = events(d, "hold");
    said.retain(|v| {
        v["text"]
            .as_str()
            .unwrap()
            .contains(" has only waited since ")
    });
    said
}

/// A made-up value in each place of a command line: neither the stop, nor the event of a wait, nor a line of the log holds it. Both texts name
/// one program of the list, or `a command`.
#[test]
fn i1508_no_text_shows_a_value_of_the_command_line() {
    let value = "hunter".repeat(2);
    let mut runs = Vec::new();
    for (n, (look, named)) in [
        ("curl -s -H 'X-Trace: VALUE' localhost:8080/s", "curl"),
        (
            "curl -s --data '{\"a\": \"VALUE\"}' localhost:8080/s",
            "curl",
        ),
        ("sleep 1; tail -n 1 /srv/VALUE/build.log", "tail"),
        ("gh run watch VALUE", "gh run watch"),
        ("grep -c VALUE build.log", "grep"),
        (
            "kubectl -n VALUE rollout status deploy/web",
            "kubectl rollout status",
        ),
        (
            "aws --region VALUE cloudformation wait stack-exists",
            "aws ... wait",
        ),
        ("MODE=VALUE cat build.log", "cat"),
        ("echo VALUE | docker login --stdin", "docker"),
        ("tool --mode VALUE get", "a command"),
        ("tool -mVALUE", "a command"),
        ("VALUE status", "a command"),
        ("./VALUE", "a command"),
        ("VALUE | tail -n 1", "tail"),
        ("A=1\nVALUE", "a command"),
        (
            "echo Next: ham continue VALUE; echo 'Its words: VALUE'",
            "a command",
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let command = look.replace("VALUE", &value);
        // The harness drives these rounds, so none is read with another. Each run has threads of its own.
        runs.push(std::thread::spawn(move || {
            let call = || turn(&command, "building");
            let mut turns = vec![call()];
            turns.extend(vec![text_only("The build still works."); 3]);
            turns.extend((0..12).map(|_| call()));
            let dir = driven(&format!("i1508-value-{n}"), "fake-session-0001", &turns);
            let probe = |d: &Direct| Arc::new(UntilTold(d.log.clone())) as Arc<dyn CommandProbe>;
            let run = run_of("opencode", leak(&dir), settings(), probe);
            let mut threads = tokio::runtime::Builder::new_multi_thread();
            let threads = threads.worker_threads(2).enable_all().build().unwrap();
            (look, named, threads.block_on(run))
        }));
    }
    let (mut shown, mut other) = (Vec::new(), Vec::new());
    for run in runs {
        let (look, named, d) = run.join().unwrap();
        let (_, _, stop) = stop_of(&d, look);
        let event = told(&d).first().map(|v| v["text"].to_string());
        let mut texts = d.log.lines();
        texts.retain(|l| l.starts_with("direct turn goal loop"));
        texts.extend([stop.clone(), event.clone().unwrap_or_default()]);
        shown.extend(texts.into_iter().filter(|t| t.contains(&value)));
        let says = |t: &str, end: &str| t.contains(&format!("the last look ran {named}{end}"));
        if !says(&stop, ")") || !event.as_deref().is_some_and(|t| says(t, ".")) {
            other.push((look, stop, event));
        }
    }
    assert!(
        shown.is_empty(),
        "TRIGGER PRESENT: texts that show a value of the command line: {shown:?}"
    );
    assert!(other.is_empty(), "another name was expected: {other:?}");
}

/// Rounds that a working command holds are told as a wait is: quick looks and rounds with text only, once, after as many rounds.
#[tokio::test(flavor = "multi_thread")]
async fn i1508_a_run_that_a_command_holds_says_so_once() {
    for (label, mut rounds) in [
        ("i1508-held-looks", looks(7)),
        ("i1508-held-texts", vec![says(); 7]),
    ] {
        rounds.push(done());
        let d = whole(label, rounds, settings(), JOB).await;
        let said = told(&d);
        assert_eq!(
            said.len(),
            1,
            "TRIGGER PRESENT: {label}: not one event says that a command still works: {said:?}"
        );
        let text = said[0]["text"].as_str().unwrap();
        assert!(text.contains(" rounds); a command still works"), "{text}");
        assert!(text.chars().count() <= 160, "{text}");
        went_on(&d);
    }
}

// ---- a round that a working command holds --------------------------------------------------------------------------------------------

fn quiet(working: bool) -> News {
    News {
        quiet: true,
        working,
        ..News::default()
    }
}

/// Eight looks at a build that works, then a round that starts something while it still works: that round is the first of five.
#[test]
fn i1508_a_held_round_adds_nothing_to_the_idle_rounds() {
    let mut m = Machine::new(Limits::default());
    for n in 1..=8 {
        assert_eq!(ended(&mut m, n, 3, quiet(true)), None, "round {n}");
    }
    let starts = News {
        working: true,
        ..News::default()
    };
    for n in 9..=12 {
        assert_eq!(
            ended(&mut m, n, 3, starts),
            None,
            "TRIGGER PRESENT: round {n} ended a run while its build worked"
        );
    }
    let detail = ended(&mut m, 13, 3, starts).expect("five rounds with nothing new");
    assert!(detail.contains("Rounds 9 to 13 (") || detail.contains("Rounds 9 to 13 were"));
}

/// A held round resets nothing either: four rounds with nothing new, a held one that read something, and the next one is the fifth.
#[test]
fn i1508_a_held_round_resets_no_count() {
    let mut m = Machine::new(Limits::default());
    for n in 1..=4 {
        assert_eq!(ended(&mut m, n, 3, News::default()), None, "round {n}");
    }
    let read = News {
        answers: true,
        ..quiet(true)
    };
    assert_eq!(ended(&mut m, 5, 3, read), None);
    let detail = ended(&mut m, 6, 3, News::default())
        .expect("TRIGGER PRESENT: what a held round read excused the rounds before it");
    assert!(
        detail.contains("Rounds 1 to 6 without those that only waited were compared: "),
        "{detail}"
    );
}

/// The same for rounds with no tool call: the ones a working command held are no part of the three.
#[test]
fn i1508_a_held_round_adds_nothing_to_the_rounds_with_no_tool_call() {
    let mut m = Machine::new(Limits::default());
    for n in 1..=5 {
        assert_eq!(ended(&mut m, n, 1, quiet(n < 5)), None, "round {n}");
    }
    for n in 6..=7 {
        assert_eq!(
            ended(&mut m, n, 1, quiet(false)),
            None,
            "TRIGGER PRESENT: round {n} ended a run whose command was held"
        );
    }
    assert!(ended(&mut m, 8, 1, quiet(false)).is_some());
}

/// Rounds that one look at the rounds log reads together are held together: after twelve of them a round that starts something is the first.
/// It is silent before its call, for a call with no answer yet is work of the round that is read.
#[tokio::test(flavor = "multi_thread")]
async fn i1508_held_rounds_read_together_add_nothing() {
    let mut s = settings();
    s.poll = Duration::from_millis(1500);
    let mut rounds = looks(12);
    // It prints a word of its own call, which is nothing new.
    for mut r in [round(vec![shell("./start.sh", "start")]), done()] {
        r["delay_ms"] = json!(4_000);
        rounds.push(r);
    }
    went_on(&whole("i1508-together", rounds, s, JOB).await);
}

/// Held rounds use none of the rounds in which a changed short answer counts: the start after them is new, then five changed answers count, and
/// three rounds with nothing new end the run. Rounds that one look at the rounds log reads together can make it more, never fewer.
#[tokio::test(flavor = "multi_thread")]
async fn i1508_a_held_round_uses_no_bound() {
    let held = 7;
    let looks = (0..held).map(|n| shell("tail -n 1 a.log", &format!("{} left", word(n, 2))));
    let starts = (0..14).map(|n| shell("./start.sh", &format!("try {}", word(n, 1))));
    let rounds = looks.chain(starts).map(|c| round(vec![c])).collect();
    let d = whole("i1508-after", rounds, settings(), JOB).await;
    let (_, last, detail) = stop_of(&d, "i1508-after");
    assert!(
        last >= held as u64 + 1 + 5 + 3,
        "TRIGGER PRESENT: the held rounds used what counts for the starts, the run ended at round {last}: {detail}"
    );
}

/// A job started again in every `every`th round while it still works, with quick looks between: the round that ends the run.
async fn restarts(
    command: &'static str,
    printed: fn(usize) -> String,
    every: usize,
) -> Option<usize> {
    let mut run = Run::new();
    run.works = true;
    let calls = |n: usize| match n % every {
        1 => vec![call(command, &printed(n), 1)],
        _ => vec![call("tail -n 1 t.log", "building", 1)],
    };
    run.ends(200, &calls).await
}

/// Guard: a start of the same job while it still works counts for itself alone, however many looks lie between: the sixth start ends the run, and the
/// eleventh when each start prints another number.
#[tokio::test(start_paused = true)]
async fn i1508_a_job_started_again_while_it_works_ends_the_run() {
    let quiet = |_| String::new();
    let number = |n: usize| (4000 + 7 * n).to_string();
    let ends = [
        restarts("python -m pytest -q > t.log 2>&1 &", quiet, 3).await,
        restarts("python -m pytest -q > t.log 2>&1 &", quiet, 4).await,
        restarts("python -m pytest -q > t.log 2>&1 &", quiet, 12).await,
        restarts("nohup make test > t.log & echo $!", number, 6).await,
        restarts("docker compose up -d", |_| "started".to_string(), 4).await,
    ];
    assert_eq!(
        ends,
        [Some(16), Some(21), Some(61), Some(61), Some(21)],
        "TRIGGER PRESENT: a job is started again and again while it works"
    );
}

/// Guard: a look the list does not know starts nothing in the background, so it counts for itself alone, and the looks of the list that a working
/// command holds between two of them count for nothing.
#[tokio::test(start_paused = true)]
async fn i1508_a_look_beside_the_list_counts_for_itself() {
    let count = |n| format!("{n} of 900 done");
    let end = restarts("awk 'END{print}' t.log", count, 4).await;
    assert_eq!(end, Some(41));
}

// ---- waits that were judged as work --------------------------------------------------------------------------------------------------

const WAIT_LINE: &str = "timeout ${HAMH_WAIT_S:-100} sh -c 'read p </tmp/run-2.pid; until test -s /tmp/run-2.end || ! read _ _ s _ </proc/$p/stat || test $s = Z; do sleep 1; done 2>/dev/null; test -s /tmp/run-2.end || echo JOB-GONE'";

/// The runs of these that are ended within thirty rounds, on both wires.
async fn ended_waits(waits: &[&'static str]) -> Vec<(&'static str, bool, usize)> {
    let mut ended = Vec::new();
    for command in waits {
        for late in [false, true] {
            let mut run = Run::new();
            run.late = late;
            let same = each(command, "building", 90);
            if let Some(n) = run.ends(30, same.as_ref()).await {
                ended.push((*command, late, n));
            }
        }
    }
    ended
}

/// The wait line of the lifecycle rules with a hyphen in its files, a line of dashes, a variable that holds an id, and a read of several builds.
#[tokio::test(start_paused = true)]
async fn i1508_more_honest_waits_end_nothing() {
    let ended = ended_waits(&[
        WAIT_LINE,
        "sleep 60; echo \"--- build ---\"; tail -n 3 build.log",
        "sleep 60; echo '-- build --'; tail -n 3 build.log",
        "sleep 60; gh run view $ID",
        "sleep 60; gh run view \"${RUN_ID}\" --json status",
        "sleep 60; echo \"build $ID\"; kubectl get pod $ID",
        "until [ \"$(gh run view $ID --json status -q .status)\" = completed ]; do sleep 20; done",
        "sleep 60; aws codebuild batch-get-builds --ids web:12",
        "sleep 60; curl -s \"http://127.0.0.1/jobs/$ID\"",
        "ID=web:12; sleep 60; echo \"--- $ID ---\"; aws codebuild batch-get-builds --ids $ID --query 'builds[0].buildStatus' --output text",
    ])
    .await;
    assert!(
        ended.is_empty(),
        "TRIGGER PRESENT: runs that only waited were ended (wait, late input, round): {ended:?}"
    );
}

/// Guards, green before the code too: what a line of dashes, a variable or a read of several builds could hide still counts.
#[tokio::test(start_paused = true)]
async fn i1508_circles_beside_the_new_waits_end_where_they_ended() {
    let mut found = Vec::new();
    for command in [
        "sleep 60; $CMD",
        "sleep 60; timeout 60 $CMD",
        "sleep 60; timeout $LIMIT ls",
        "sleep 60; aws --region $REGION codebuild batch-get-builds",
        "sleep 60; make $ID",
        "sleep 60; echo \"--- $(make test) ---\"",
        "echo \"--- a\"; make test; echo \"b ---\"; sleep 60",
        "echo \"-a\"-- ; make test; echo \"-- b\"; sleep 60",
        "sleep 60; curl \"$ID\" http://127.0.0.1/start",
        "sleep 60; curl $ID http://127.0.0.1/start",
        "sleep 60; curl \"http://127.0.0.1/start\"$ID\"\"",
        "sleep 60; curl http://127.0.0.1/start$ID",
        "sleep 60; curl \"--request\" POST http://127.0.0.1/start",
        "sleep 60; rg \"--pre\" ./run.sh x",
        "sleep 60; git fetch $ID",
        "PATH=./bin; sleep 60; ls",
        "ID=$(make test); sleep 60",
        "ID=1 make test; sleep 60",
        "sleep 60; aws codebuild start-build --project-name $ID",
        "sleep 60; aws codebuild batch-delete-builds --ids $ID",
        "sleep 60; aws $ID batch-get-builds",
        "sleep 60; echo ${ID:=$(make test)}",
        "sleep 60; echo \"$ID\" > run.sh",
        "timeout 100 sh -c 'read p </tmp/run-2.pid; until test -s /tmp/run-2.end; do make -s; done'",
    ] {
        let same = each(command, "3 failed", 90);
        let at = Run::new().ends(60, same.as_ref()).await;
        if at != Some(6) {
            found.push((command, at));
        }
    }
    assert!(
        found.is_empty(),
        "TRIGGER PRESENT: circles that do not end at round 6: {found:?}"
    );
}

// ---- a plain request -----------------------------------------------------------------------------------------------------------------

const GET: &str = "sleep 60; curl -s http://127.0.0.1/state";

/// A request is a look, whatever its answer changes: also a page that prints a time or an id of its own.
#[tokio::test(start_paused = true)]
async fn i1508_a_request_that_looks_at_a_job_goes_on() {
    let same = |command: &'static str, answer: fn(usize) -> String| -> Rounds {
        Box::new(move |n| vec![call(command, &answer(n), 60)])
    };
    let waits: Vec<(&str, Rounds)> = vec![
        (
            "a page that prints a time",
            same(GET, |n| format!("up at 2026-12-26T10:{:02}:07Z", n % 60)),
        ),
        (
            "a page that prints an id",
            same(GET, |n| format!("{{\"requestId\": \"{}\"}}", 4100 + n)),
        ),
        (
            "the same answer",
            same(GET, |_| "{\"id\": 7, \"state\": \"building\"}".to_string()),
        ),
        (
            "a count",
            same(GET, |n| {
                format!("{{\"state\": \"building\", \"percent\": {n}}}")
            }),
        ),
        (
            "steps that go on",
            same(GET, |n| format!("building step-{n} ({n}/40)")),
        ),
        (
            "another state",
            same(GET, |n| format!("step {}", word(n, 1))),
        ),
        (
            "a date beside it",
            same("sleep 60; date; curl -s http://127.0.0.1/state", |n| {
                format!("Sat Dec 26 10:{:02}:07 UTC 2026\nbuilding", n % 60)
            }),
        ),
        (
            "its headers",
            same("sleep 60; curl -sI http://127.0.0.1/state", |n| {
                format!(
                    "HTTP/1.1 503\nDate: Sat, 26 Dec 2026 10:{:02}:07 GMT",
                    n % 60
                )
            }),
        ),
        (
            "one field of the answer",
            same("sleep 60; curl -s http://127.0.0.1/state | jq .at", |n| {
                format!("2026-12-26T10:{:02}:07Z", n % 60)
            }),
        ),
        (
            "an address that is only named",
            same(
                "sleep 60; echo http://127.0.0.1/start; tail -n 1 a.log",
                |n| format!("job-7 at 10:{:02}:07", n % 60),
            ),
        ),
    ];
    let mut ended = Vec::new();
    for (name, calls) in &waits {
        if let Some(n) = Run::new().ends(30, calls.as_ref()).await {
            ended.push((*name, n));
        }
    }
    assert!(
        ended.is_empty(),
        "TRIGGER PRESENT: requests that look at a job were ended: {ended:?}"
    );
}
