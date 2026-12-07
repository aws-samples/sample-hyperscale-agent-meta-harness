//! The start of the rig's real `agentd serve` process says which case it was (`direct_support::Direct::start_process`).
//!
//! The rig starts the worker under a program that makes its process-id namespace (`unshare`) and waits for that program's first
//! child, then for the worker's first answer. Before this item a start that failed said one sentence for every cause: a namespace
//! program that had ended, one that was held, and one whose child had come and gone between two looks all read "agentd under the
//! namespace program <pid>" after 10 s, and a worker that had ended at once read "agentd serve did not come up" after 60 s, without
//! the worker's own words.
//!
//! Most tests here make one case from outside the rig and read the rig's sentence for it:
//! - a namespace program that is ended before it has a child: one KILL from the test to that one process;
//! - a namespace program that is held without a child: one STOP from the test to that one process, and the rig ends it;
//! - a child that came and went between two looks: a namespace program whose child ends at once, and the real worker with a listen
//!   value it refuses;
//! - a taken port: a listener of the test on the worker's port that answers every request with 200;
//! - a worker that has ended while its address takes the rig's look and never answers;
//! - a worker that runs and never listens, at the limit;
//! - an error output of more lines than a sentence carries: a namespace program that writes 60 lines and ends.
//!
//! One test fails a start itself, with words of its own, while the namespace program has a child that no look of the rig saw, and
//! checks that the rig ends the program and that child.
//!
//! One test makes a start whose error output holds a line of process 1 between two pieces of the worker's listening line and
//! checks that the start comes up: the start itself has to use the comparison that cuts the lines of process 1 out.
//!
//! Six tests start nothing. Four give the rig's comparison of the worker's listening line a text
//! (`direct_support::says_it_listens`); one gives the reader of the address in that line a text (`direct_support::listening_address`);
//! one reads, from the product's source, the prefix with which process 1 begins its lines.
//!
//! A stand-in for the namespace program is a shell script that the test wrote and that the rig starts in place of `unshare`
//! (`StartTest::namespace_program`). The real `unshare` has its child within a millisecond, so a signal from outside cannot reach it
//! before every time; a stand-in that never has a child can be signalled at any time. A signal of these tests goes only to a process
//! the rig started for the test, and only while that very process is listed (its number and the moment it began).
//!
//! No test asserts a time. Where a case ends at one of the rig's limits, the test gives the rig a short limit of its own
//! (`StartTest::child_within`, `StartTest::up_within`); the limits of every other test's start are what they were. One test bounds
//! the end of a start at twice the rig's limit for real work, so that a start that never ends fails it in place of holding it.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use direct_support::{
    Direct, Opts, PROCESS_1_PREFIX, REAL_WORK_WITHIN, StartTest, Started, first_process_possible,
    listening_address, says_it_listens,
};
use rustix::process::{Pid, Signal, kill_process};
use std::io::{Read, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// The state letter and the start time of process `pid`, from `/proc/<pid>/stat` (fields 3 and 22); `None` when no such process is listed.
fn state_and_start(pid: u32) -> Option<(char, u64)> {
    let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
    // The name may hold spaces and brackets, so the fields are read after its last bracket.
    let mut rest = stat[stat.rfind(')')? + 1..].split_whitespace();
    let state = rest.next()?.chars().next()?;
    let began = rest.nth(18)?.parse().ok()?;
    Some((state, began))
}

/// A process the rig started for this test, as the machine lists it: its number and the moment it began, so that a later process
/// that got the same number is never taken for it.
#[derive(Clone, Copy, Debug)]
struct Seen {
    pid: u32,
    began: u64,
}

impl Seen {
    fn of(pid: u32) -> Self {
        let (_, began) =
            state_and_start(pid).expect("a process the rig has just started is listed");
        Self { pid, began }
    }

    /// The state letter while this very process is listed (`T`: stopped, `Z`: ended and not yet waited for); `None` once it is gone.
    fn state(self) -> Option<char> {
        state_and_start(self.pid)
            .filter(|(_, began)| *began == self.began)
            .map(|(state, _)| state)
    }

    fn runs(self) -> bool {
        !matches!(self.state(), None | Some('Z'))
    }

    /// One signal to this process, and to no other: nothing is sent once it is no longer listed.
    fn signal(self, signal: Signal) {
        if self.state().is_some() {
            let pid = i32::try_from(self.pid)
                .ok()
                .and_then(Pid::from_raw)
                .unwrap();
            kill_process(pid, signal).unwrap();
        }
    }

    /// The children of this process that live now.
    fn children(self) -> Vec<u32> {
        std::fs::read_to_string(format!("/proc/{0}/task/{0}/children", self.pid))
            .unwrap_or_default()
            .split_whitespace()
            .filter_map(|p| p.parse().ok())
            .collect()
    }
}

/// The processes a test was told of, shared with the call the rig makes at its start.
type Told = Arc<Mutex<Vec<Seen>>>;

fn told() -> Told {
    Arc::new(Mutex::new(Vec::new()))
}

fn note(told: &Told, seen: Seen) {
    told.lock().unwrap_or_else(|e| e.into_inner()).push(seen);
}

fn all(told: &Told) -> Vec<Seen> {
    told.lock().unwrap_or_else(|e| e.into_inner()).clone()
}

/// Ends, when the test ends, whatever of its processes still runs: a run of a test that fails leaves nothing behind either.
struct AtEnd(Told);

impl Drop for AtEnd {
    fn drop(&mut self) {
        for seen in all(&self.0) {
            if seen.runs() {
                seen.signal(Signal::KILL);
            }
        }
    }
}

/// Waits, in real time, for something the test knows to be under way. The limit is the rig's own for real work; no test measures
/// against it.
fn until(what: &str, mut done: impl FnMut() -> bool) {
    let deadline = Instant::now() + REAL_WORK_WITHIN;
    while !done() {
        assert!(
            Instant::now() < deadline,
            "{what} did not happen within {REAL_WORK_WITHIN:?}"
        );
        std::thread::sleep(Duration::from_millis(2));
    }
}

/// Starts the rig's `agentd serve` process with the options `opts` makes, on a thread and a runtime of its own, and returns the
/// words of the panic the start ended with. A start that comes up fails the test: every test here makes a start that cannot.
fn words_of_the_failed_start(opts: impl FnOnce() -> Opts + Send + 'static) -> String {
    let outcome = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            // The rig's drop ends a process that came up.
            drop(Direct::start_process(opts()).await);
        });
    })
    .join();
    match outcome {
        Ok(()) => panic!(
            "the start came up, and this test makes a start that cannot: the rig took something else for its worker"
        ),
        Err(payload) => payload
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_string()))
            .expect("a panic with words"),
    }
}

/// A stand-in for the namespace program: the shell script `body` in `dir`, as the command the rig starts in place of `unshare`
/// (the shell with the script's path; the rig adds the arguments it gives `unshare`, which the script does not read).
fn stand_in(dir: &Path, body: &str) -> Vec<String> {
    let script = dir.join("namespace-program.sh");
    std::fs::write(&script, format!("{body}\n")).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o644)).unwrap();
    vec!["/bin/sh".to_string(), script.display().to_string()]
}

/// A namespace program that never has a child: the shell becomes one `sleep`.
const NEVER_A_CHILD: &str = "exec sleep 600";

/// A namespace program whose child comes and goes at once (`sleep 0` is a program of its own, not a part of the shell), and that
/// then ends with status 3.
const A_CHILD_THAT_GOES_AT_ONCE: &str = "sleep 0\nexit 3";

/// A namespace program that has a child and waits for it; the child never listens anywhere.
const A_CHILD_THAT_NEVER_LISTENS: &str = "sleep 600 &\nwait";

/// A listen value the worker refuses and that names no host: the worker prints its usage line and ends with status 2.
const NO_ADDRESS: &str = "127.0.0.1:no-port";

/// A port this test holds: a listener of its own that answers every request with 200, as another worker on the port would answer
/// `/ping`. Returns its address as the worker's `--listen` value.
fn a_taken_port() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    answers_200(listener);
    addr
}

/// Answers every request at `listener` with 200, on a thread of its own, as another worker would answer `/ping`.
fn answers_200(listener: std::net::TcpListener) {
    std::thread::spawn(move || {
        for stream in listener.incoming() {
            let Ok(mut stream) = stream else { continue };
            let _ = stream.set_read_timeout(Some(Duration::from_secs(5)));
            let mut head = [0u8; 2048];
            let _ = stream.read(&mut head);
            let _ = stream.write_all(
                b"HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: 2\r\nconnection: close\r\n\r\n{}",
            );
        }
    });
}

/// Issue 960: a port this test holds with a listener that takes every connection and never answers, as a process that is stuck
/// would. Returns its address as the worker's `--listen` value; the listener lives as long as the test process.
fn a_port_that_never_answers() -> String {
    let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap().to_string();
    std::thread::spawn(move || {
        let mut held = Vec::new();
        for stream in listener.incoming().flatten() {
            held.push(stream);
        }
    });
    addr
}

/// The one process the rig told the test of first: the program it started.
fn the_started(told: &Told) -> Seen {
    *all(told)
        .first()
        .expect("the rig told the test which program it started")
}

fn skipped() -> bool {
    if first_process_possible() {
        return false;
    }
    eprintln!(
        "SKIPPED: this machine cannot start a process as the first one of a process-id namespace (unshare --user --pid --fork)"
    );
    true
}

#[test]
fn b1013_a_namespace_program_that_is_ended_before_it_has_a_child_is_named_with_its_signal() {
    let dir = common::scratch("b1013-ended");
    let program = stand_in(&dir, NEVER_A_CHILD);
    let told = told();
    let _at_end = AtEnd(told.clone());
    let tells = told.clone();
    let words = words_of_the_failed_start(move || Opts {
        first_process: true,
        start_test: StartTest {
            namespace_program: Some(program),
            started: Some(Arc::new(move |started: &Started| {
                let seen = Seen::of(started.pid);
                note(&tells, seen);
                // The one signal of this test, to the one process the rig has just started for it.
                seen.signal(Signal::KILL);
            })),
            ..StartTest::default()
        },
        ..Opts::default()
    });
    let program = the_started(&told);
    assert!(
        words.starts_with(&format!(
            "agentd under the namespace program {}: that program has ended (signal: 9 (SIGKILL))",
            program.pid
        )),
        "the sentence of a namespace program that a signal ended:\n{words}"
    );
    assert!(
        words.contains("; no look saw a child of it and it waited for none"),
        "the sentence says that no look saw a child of the program and that it waited for none:\n{words}"
    );
    assert!(
        words.contains("the error output ("),
        "the sentence names the error output file:\n{words}"
    );
    assert!(
        !program.runs(),
        "nothing of the start is left running: {program:?} {:?}",
        program.state()
    );
}

#[test]
fn b1013_a_namespace_program_that_is_held_without_a_child_is_named_at_the_limit_and_the_rig_ends_it()
 {
    let dir = common::scratch("b1013-held");
    let program = stand_in(&dir, NEVER_A_CHILD);
    let told = told();
    let _at_end = AtEnd(told.clone());
    let tells = told.clone();
    let words = words_of_the_failed_start(move || Opts {
        first_process: true,
        start_test: StartTest {
            namespace_program: Some(program),
            started: Some(Arc::new(move |started: &Started| {
                let seen = Seen::of(started.pid);
                note(&tells, seen);
                // The one signal of this test: the program is held. The rig ends it; the test sends it nothing more.
                seen.signal(Signal::STOP);
                until("the namespace program is stopped", || {
                    seen.state() == Some('T')
                });
            })),
            // The case ends at the rig's limit, so this start gets a short one of its own.
            child_within: Some(Duration::from_millis(300)),
            ..StartTest::default()
        },
        ..Opts::default()
    });
    let program = the_started(&told);
    assert!(
        words.starts_with(&format!(
            "agentd under the namespace program {}: that program is still without a child after 300 ms (state T: stopped by a signal)",
            program.pid
        )),
        "the sentence of a namespace program that is held:\n{words}"
    );
    assert!(
        words.contains("the error output ("),
        "the sentence names the error output file:\n{words}"
    );
    until("the rig ended the held namespace program", || {
        !program.runs()
    });
}

#[test]
fn b1013_a_child_that_came_and_went_is_named_with_the_status_the_namespace_program_ended_with() {
    let dir = common::scratch("b1013-went");
    let program = stand_in(&dir, A_CHILD_THAT_GOES_AT_ONCE);
    let told = told();
    let _at_end = AtEnd(told.clone());
    let tells = told.clone();
    let words = words_of_the_failed_start(move || Opts {
        first_process: true,
        start_test: StartTest {
            namespace_program: Some(program),
            started: Some(Arc::new(move |started: &Started| {
                let seen = Seen::of(started.pid);
                note(&tells, seen);
                // No signal: the child has come and gone before the rig's first look when its parent has ended.
                until("the namespace program has ended", || {
                    seen.state() == Some('Z')
                });
            })),
            ..StartTest::default()
        },
        ..Opts::default()
    });
    let program = the_started(&told);
    assert!(
        words.starts_with(&format!(
            "agentd under the namespace program {}: a child came and went: that program has ended (exit status: 3)",
            program.pid
        )),
        "the sentence of a child that no look saw:\n{words}"
    );
    assert!(
        words.contains("no look saw the child"),
        "the sentence says that no look saw the child:\n{words}"
    );
    assert!(
        !program.runs(),
        "nothing of the start is left running: {program:?} {:?}",
        program.state()
    );
}

#[test]
fn b1013_a_listen_value_the_worker_refuses_is_named_as_a_child_that_came_and_went_with_the_workers_words()
 {
    if skipped() {
        return;
    }
    let told = told();
    let _at_end = AtEnd(told.clone());
    let tells = told.clone();
    let words = words_of_the_failed_start(move || Opts {
        first_process: true,
        start_test: StartTest {
            listen: Some(NO_ADDRESS.to_string()),
            started: Some(Arc::new(move |started: &Started| {
                let seen = Seen::of(started.pid);
                note(&tells, seen);
                // No signal: the real worker refuses its listen value and ends, and the real namespace program ends with it.
                until("the namespace program has ended", || {
                    seen.state() == Some('Z')
                });
            })),
            ..StartTest::default()
        },
        ..Opts::default()
    });
    let program = the_started(&told);
    assert!(
        words.starts_with(&format!(
            "agentd under the namespace program {}: a child came and went: that program has ended (exit status: 2)",
            program.pid
        )),
        "the sentence of a worker that ended before a look saw it:\n{words}"
    );
    assert!(
        words.contains("usage: agentd serve"),
        "the worker's own words are in the sentence:\n{words}"
    );
    assert!(
        !program.runs(),
        "nothing of the start is left running: {program:?} {:?}",
        program.state()
    );
}

#[test]
fn b1013_a_taken_port_under_the_namespace_program_is_named_with_the_workers_words() {
    if skipped() {
        return;
    }
    let taken = a_taken_port();
    let told = told();
    let _at_end = AtEnd(told.clone());
    let tells = told.clone();
    let listen = taken.clone();
    let words = words_of_the_failed_start(move || Opts {
        first_process: true,
        start_test: StartTest {
            listen: Some(listen),
            started: Some(Arc::new(move |started: &Started| {
                note(&tells, Seen::of(started.pid));
            })),
            ..StartTest::default()
        },
        ..Opts::default()
    });
    let program = the_started(&told);
    // The worker lives about as long as one look of the rig: a look may see it or not, and the rig names the end either way.
    let went = format!(
        "agentd under the namespace program {}: a child came and went: that program has ended (exit status: 1)",
        program.pid
    );
    let seen_first = format!(
        "agentd serve did not come up: the namespace program {} has ended (exit status: 1)",
        program.pid
    );
    assert!(
        words.starts_with(&went) || words.starts_with(&seen_first),
        "the sentence of a worker whose port is taken, under the namespace program:\n{words}"
    );
    assert!(
        words.contains("Address already in use"),
        "the worker's own words are in the sentence:\n{words}"
    );
    assert!(
        !program.runs(),
        "nothing of the start is left running: {program:?} {:?}",
        program.state()
    );
}

#[test]
fn b1013_a_taken_port_is_named_and_another_process_that_answers_there_is_not_taken_for_the_worker()
{
    let taken = a_taken_port();
    let told = told();
    let _at_end = AtEnd(told.clone());
    let tells = told.clone();
    let listen = taken.clone();
    let words = words_of_the_failed_start(move || Opts {
        start_test: StartTest {
            listen: Some(listen),
            started: Some(Arc::new(move |started: &Started| {
                note(&tells, Seen::of(started.pid));
            })),
            ..StartTest::default()
        },
        ..Opts::default()
    });
    let worker = the_started(&told);
    assert!(
        words.starts_with(&format!(
            "agentd serve did not come up: agentd serve {} has ended (exit status: 1)",
            worker.pid
        )),
        "the sentence of a worker whose port is taken:\n{words}"
    );
    assert!(
        words.contains(&format!("another process answers at http://{taken}/ping")),
        "the sentence says that another process answers at the worker's address:\n{words}"
    );
    assert!(
        words.contains("Address already in use"),
        "the worker's own words are in the sentence:\n{words}"
    );
    assert!(
        !worker.runs(),
        "nothing of the start is left running: {worker:?} {:?}",
        worker.state()
    );
}

/// Issue 960: a worker that has ended ends the start's wait at once with its own words, also when what sits at its address takes the
/// rig's `/ping` and never answers. The test's listener holds the port, so the worker ends with "Address already in use"; before this
/// item the rig's `/ping` waited for an answer without a limit and the start never ended. The test gives the start's end twice the
/// rig's own limit for real work, a bound that no start that ends at once comes near, so that a start that never ends fails the test
/// in place of holding it. It sends no signal.
#[test]
fn issue960_a_worker_that_has_ended_ends_the_wait_while_its_address_never_answers() {
    let stuck = a_port_that_never_answers();
    let told = told();
    let _at_end = AtEnd(told.clone());
    let tells = told.clone();
    let listen = stuck.clone();
    let (sends, ended) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = sends.send(words_of_the_failed_start(move || Opts {
            start_test: StartTest {
                listen: Some(listen),
                started: Some(Arc::new(move |started: &Started| {
                    note(&tells, Seen::of(started.pid));
                })),
                ..StartTest::default()
            },
            ..Opts::default()
        }));
    });
    let words = ended.recv_timeout(REAL_WORK_WITHIN * 2).unwrap_or_else(|_| {
        panic!(
            "the start's wait did not end within {:?} although the worker had ended: the rig's look at its address never \
             answered",
            REAL_WORK_WITHIN * 2
        )
    });
    let worker = the_started(&told);
    assert!(
        words.starts_with(&format!(
            "agentd serve did not come up: agentd serve {} has ended (exit status: 1)",
            worker.pid
        )),
        "the sentence of a worker that has ended while its address never answers:\n{words}"
    );
    assert!(
        words.contains("Address already in use"),
        "the worker's own words are in the sentence:\n{words}"
    );
    assert!(
        !worker.runs(),
        "nothing of the start is left running: {worker:?} {:?}",
        worker.state()
    );
}

#[test]
fn b1013_a_listen_value_the_worker_refuses_is_named_when_the_worker_is_an_ordinary_process() {
    let told = told();
    let _at_end = AtEnd(told.clone());
    let tells = told.clone();
    let words = words_of_the_failed_start(move || Opts {
        start_test: StartTest {
            listen: Some(NO_ADDRESS.to_string()),
            started: Some(Arc::new(move |started: &Started| {
                note(&tells, Seen::of(started.pid));
            })),
            ..StartTest::default()
        },
        ..Opts::default()
    });
    let worker = the_started(&told);
    assert!(
        words.starts_with(&format!(
            "agentd serve did not come up: agentd serve {} has ended (exit status: 2)",
            worker.pid
        )),
        "the sentence of a worker that refused its listen value:\n{words}"
    );
    assert!(
        words.contains("usage: agentd serve"),
        "the worker's own words are in the sentence:\n{words}"
    );
    assert!(
        !worker.runs(),
        "nothing of the start is left running: {worker:?} {:?}",
        worker.state()
    );
}

#[test]
fn b1013_a_namespace_program_whose_child_never_listens_is_named_at_the_limit_and_both_are_ended() {
    let dir = common::scratch("b1013-silent");
    let program = stand_in(&dir, A_CHILD_THAT_NEVER_LISTENS);
    let told = told();
    let _at_end = AtEnd(told.clone());
    let tells = told.clone();
    let words = words_of_the_failed_start(move || Opts {
        first_process: true,
        start_test: StartTest {
            namespace_program: Some(program),
            started: Some(Arc::new(move |started: &Started| {
                let seen = Seen::of(started.pid);
                note(&tells, seen);
                // No signal: the rig's first look must find the child, so the test waits until the program has it.
                until("the namespace program has its child", || {
                    !seen.children().is_empty()
                });
                note(&tells, Seen::of(seen.children()[0]));
            })),
            // The case ends at the rig's limit, so this start gets a short one of its own.
            up_within: Some(Duration::from_millis(300)),
            ..StartTest::default()
        },
        ..Opts::default()
    });
    let seen = all(&told);
    let (program, child) = (seen[0], seen[1]);
    assert!(
        words.starts_with(&format!(
            "agentd serve did not come up: no answer from its own listener within 300 ms; the namespace program {} still runs",
            program.pid
        )),
        "the sentence of a start whose worker never listens:\n{words}"
    );
    assert!(
        words.contains(&format!("its first child {}", child.pid)),
        "the sentence names the namespace program's first child:\n{words}"
    );
    assert!(
        words.contains("the error output ("),
        "the sentence names the error output file:\n{words}"
    );
    until("the rig ended the namespace program", || !program.runs());
    until("the rig ended the namespace program's child", || {
        !child.runs()
    });
}

/// Issue 960: the rig picks no port for the worker and lets none go. It gives `--listen` port 0 of the loopback address, the worker
/// takes a free port of its own and names it in its listening line. (Issue 1013 had the rig hold a port it picked; another listener
/// with address reuse could still take that port, `issue960_another_listener_on_the_address_the_rig_gives_does_not_stop_the_start`.)
#[test]
fn issue960_the_rig_gives_the_worker_port_0_and_picks_no_port() {
    let dir = common::scratch("issue960-port-0");
    let program = stand_in(&dir, NEVER_A_CHILD);
    let told = told();
    let _at_end = AtEnd(told.clone());
    let tells = told.clone();
    let given: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let gives = given.clone();
    let words = words_of_the_failed_start(move || Opts {
        first_process: true,
        start_test: StartTest {
            namespace_program: Some(program),
            started: Some(Arc::new(move |started: &Started| {
                let seen = Seen::of(started.pid);
                note(&tells, seen);
                *gives.lock().unwrap() = Some(started.listen.clone());
                seen.signal(Signal::KILL);
            })),
            ..StartTest::default()
        },
        ..Opts::default()
    });
    assert!(
        words.starts_with("agentd under the namespace program "),
        "the start ended with the namespace program:\n{words}"
    );
    assert_eq!(
        given.lock().unwrap().clone(),
        Some("127.0.0.1:0".to_string()),
        "the rig gives the worker port 0, so that the worker takes its own port"
    );
    assert!(
        !the_started(&told).runs(),
        "nothing of the start is left running"
    );
}

/// A start that fails between the rig's spawn and its first look, while the namespace program already has a child that no look
/// saw: the rig ends that child too (`Process::end_unseen_children`, which the drop calls). The test fails the start itself, with
/// words of its own, in the call the rig makes before its first look. It sends no signal.
/// Issue 960: two tests of one process each start a worker. The address the rig gives one worker must be no port that the rig
/// picked and let go: another test of the process that binds and listens on that very address must not stop the worker's start.
/// The test stands in for that other test's worker: in the call the rig makes right after it started the worker, it binds the
/// rig's `--listen` value with address reuse on, listens, answers every request with 200, and keeps that listener for the whole
/// start. The start must still come up, at an address that is not the test's. It sends no signal and asserts no time.
#[test]
fn issue960_another_listener_on_the_address_the_rig_gives_does_not_stop_the_start() {
    let theirs: Arc<Mutex<Vec<std::net::TcpListener>>> = Arc::new(Mutex::new(Vec::new()));
    let keeps = theirs.clone();
    let tried: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let tries = tried.clone();
    let outcome = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            let d = Direct::start_process(Opts {
                start_test: StartTest {
                    started: Some(Arc::new(move |started: &Started| {
                        let socket = tokio::net::TcpSocket::new_v4().unwrap();
                        socket.set_reuseaddr(true).unwrap();
                        let outcome = socket
                            .bind(started.listen.parse().unwrap())
                            .and_then(|()| socket.listen(16))
                            .and_then(|listener| listener.into_std());
                        *tries.lock().unwrap() = Some(match outcome {
                            Ok(listener) => {
                                keeps.lock().unwrap().push(listener.try_clone().unwrap());
                                answers_200(listener);
                                "listens".to_string()
                            }
                            Err(e) => format!("refused: {:?}", e.kind()),
                        });
                    })),
                    ..StartTest::default()
                },
                ..Opts::default()
            })
            .await;
            d.base.clone()
        })
    })
    .join();
    let base = match outcome {
        Ok(base) => base,
        Err(payload) => panic!(
            "another listener on the address the rig gave the worker stopped the start:\n{}",
            payload
                .downcast_ref::<String>()
                .cloned()
                .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_string()))
                .unwrap_or_default()
        ),
    };
    assert_eq!(
        tried.lock().unwrap().clone(),
        Some("listens".to_string()),
        "the other test's listener got the address the rig gave the worker"
    );
    let other = theirs.lock().unwrap()[0].local_addr().unwrap();
    assert_ne!(
        base,
        format!("http://{other}"),
        "the rig took the other test's listener for its worker"
    );
}

#[test]
fn b1013_a_start_that_fails_before_its_first_look_ends_the_child_the_namespace_program_already_has()
{
    let dir = common::scratch("b1013-unseen");
    let program = stand_in(&dir, A_CHILD_THAT_NEVER_LISTENS);
    let told = told();
    let _at_end = AtEnd(told.clone());
    let tells = told.clone();
    let words = words_of_the_failed_start(move || Opts {
        first_process: true,
        start_test: StartTest {
            namespace_program: Some(program),
            started: Some(Arc::new(move |started: &Started| {
                let seen = Seen::of(started.pid);
                note(&tells, seen);
                until("the namespace program has its child", || {
                    !seen.children().is_empty()
                });
                note(&tells, Seen::of(seen.children()[0]));
                // No signal: the start fails here, before the rig's first look, while the program has a child no look saw.
                panic!("the test ends this start before the rig's first look");
            })),
            ..StartTest::default()
        },
        ..Opts::default()
    });
    let seen = all(&told);
    let (program, child) = (seen[0], seen[1]);
    assert_eq!(
        words, "the test ends this start before the rig's first look",
        "the start ended with the test's own words"
    );
    until("the rig ended the namespace program", || !program.runs());
    until("the rig ended the child no look saw", || !child.runs());
}

/// How many lines the stand-in of the test below writes to the error output: more than the 40 that a sentence carries.
const LINES_WRITTEN: usize = 60;

/// A sentence of a start that failed carries the LAST 40 lines of the error output (`ERROR_OUTPUT_LINES` of the rig). The stand-in
/// writes 60 numbered lines to the error output, one `echo` each (a part of the shell: no child), and ends with status 3.
#[test]
fn b1013_a_sentence_carries_the_last_40_lines_of_a_longer_error_output_and_not_its_first() {
    let dir = common::scratch("b1013-lines");
    let line = |n: usize| format!("line {n:02} of {LINES_WRITTEN} of the stand-in");
    let body = (1..=LINES_WRITTEN)
        .map(|n| format!("echo '{}' >&2", line(n)))
        .chain(std::iter::once("exit 3".to_string()))
        .collect::<Vec<_>>()
        .join("\n");
    let program = stand_in(&dir, &body);
    let told = told();
    let _at_end = AtEnd(told.clone());
    let tells = told.clone();
    let words = words_of_the_failed_start(move || Opts {
        first_process: true,
        start_test: StartTest {
            namespace_program: Some(program),
            started: Some(Arc::new(move |started: &Started| {
                let seen = Seen::of(started.pid);
                note(&tells, seen);
                // No signal: the program has written every line once it has ended, so the rig's first look reads the whole output.
                until("the namespace program has ended", || {
                    seen.state() == Some('Z')
                });
            })),
            ..StartTest::default()
        },
        ..Opts::default()
    });
    let last_40 = (LINES_WRITTEN - 39..=LINES_WRITTEN)
        .map(line)
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        words.ends_with(&format!(
            "), its last 40 of {LINES_WRITTEN} lines:\n{last_40}"
        )) && !words.contains(&line(1))
            && !words.contains(&line(LINES_WRITTEN - 40)),
        "the sentence ends with the last 40 of the {LINES_WRITTEN} lines of the error output, in their order, and holds none of the \
         first 20:\n{words}"
    );
    assert!(
        !the_started(&told).runs(),
        "nothing of the start is left running"
    );
}

/// Issue 960: the start reads the address of the worker's listening line, with the lines of process 1 cut out as the comparison of
/// the line cuts them; a text without the line, or with only a line of process 1 that holds the words, gives none.
#[test]
fn issue960_the_start_reads_the_address_of_the_listening_line() {
    assert_eq!(
        listening_address(&format!("agentd: open files limit lowered\n{LISTENS}\n")).as_deref(),
        Some("127.0.0.1:4242")
    );
    let broken = format!(
        "agentd: listening {}on 127.0.0.1:4242\n",
        of_process_1("the worker is process 2")
    );
    assert_eq!(
        listening_address(&broken).as_deref(),
        Some("127.0.0.1:4242")
    );
    assert_eq!(
        listening_address("agentd: bind 127.0.0.1:0: refused\n"),
        None
    );
    assert_eq!(listening_address(&of_process_1(LISTENS)), None);
    assert_eq!(listening_address("agentd: listening on \n"), None);
}

/// The worker's own line in the texts of the four tests below, as `agentd serve --listen 127.0.0.1:4242` writes it.
const LISTENS: &str = "agentd: listening on 127.0.0.1:4242";

/// One line of process 1 as the product writes it: its prefix, the words and the line end, in one piece.
fn of_process_1(words: &str) -> String {
    format!("{PROCESS_1_PREFIX}{words}\n")
}

/// Under a namespace program process 1 and the worker write the one error output file. The worker writes a line in pieces, so a
/// whole line of process 1 can land between two of them. The worker has then said that it listens, and the start is up.
#[test]
fn b1013_a_line_of_process_1_between_the_pieces_of_the_listening_line_does_not_hide_it() {
    let between = of_process_1(
        "the worker is process 2; ended processes that are handed to process 1 are collected here",
    );
    for (piece, rest) in [
        ("agentd: ", "listening on 127.0.0.1:4242\n"),
        ("agentd: listening on ", "127.0.0.1:4242\n"),
        ("agentd: listening on 127.0.0.1:4242", "\n"),
    ] {
        let text = format!("{piece}{between}{rest}");
        assert!(
            says_it_listens(&text, LISTENS),
            "a line of process 1 between two pieces of the worker's listening line hid it:\n{text}"
        );
    }
}

#[test]
fn b1013_the_plain_listening_line_counts_as_up_and_only_as_a_whole_line() {
    let text = format!("a line of the worker\n{LISTENS}\nanother line of the worker\n");
    assert!(
        says_it_listens(&text, LISTENS),
        "the worker's whole listening line counts:\n{text}"
    );
    for text in [
        // Another address that begins with the same characters.
        format!("{LISTENS}0\n"),
        // The same words after other words of a line.
        format!("it says {LISTENS}\n"),
        // No line at all.
        String::new(),
    ] {
        assert!(
            !says_it_listens(&text, LISTENS),
            "only a whole line that equals the worker's listening line counts:\n{text}"
        );
    }
}

#[test]
fn b1013_lines_of_process_1_before_and_after_the_listening_line_leave_it_whole() {
    let text = format!(
        "{}{LISTENS}\n{}",
        of_process_1(
            "the worker is process 2; ended processes that are handed to process 1 are collected here"
        ),
        of_process_1("SIGTERM held until the worker is ready")
    );
    assert!(
        says_it_listens(&text, LISTENS),
        "lines of process 1 around the worker's listening line took it away:\n{text}"
    );
}

/// Words of process 1 are never the worker's: a line of process 1 that holds the listening line's words does not make a start up.
#[test]
fn b1013_a_line_of_process_1_that_holds_the_listening_words_does_not_count_as_up() {
    for text in [
        of_process_1(LISTENS),
        of_process_1(&format!("the worker said {LISTENS}")),
        format!("a line of the worker\n{}", of_process_1(LISTENS)),
        // A line of process 1 without its line end is the end of the text.
        format!("{PROCESS_1_PREFIX}{LISTENS}"),
    ] {
        assert!(
            !says_it_listens(&text, LISTENS),
            "a line of process 1 was taken for the worker's listening line:\n{text}"
        );
    }
}

/// The product's source file that defines the prefix of a line of process 1 (its function `say`).
const FIRST_RS: &str = include_str!("../src/first.rs");

/// `direct_support::PROCESS_1_PREFIX` is the product's own text. The product holds it in the `format!` of `say` and in no constant,
/// so this test reads that source line. A change of the prefix there fails here and names the rig's two places that follow it.
#[test]
fn b1013_the_prefix_of_process_1_in_the_rig_is_the_one_the_product_writes() {
    let defined = format!("format!(\"{PROCESS_1_PREFIX}{{text}}\\n\")");
    assert!(
        FIRST_RS.contains(&defined),
        "`say` of crates/agentd/src/first.rs no longer builds a line of process 1 as `{defined}`; \
         `PROCESS_1_PREFIX` and `says_it_listens` of tests/direct_support/mod.rs follow the product's prefix"
    );
}

/// A START whose error output holds a line of process 1 between two pieces of the worker's listening line comes up. The
/// stand-in for the namespace program writes that error output itself (the address is the last argument the rig gives it), then has
/// a child and waits for it; a listener of the test answers `/ping` at the address. The four tests of `says_it_listens` give the
/// comparison a text; this one makes the case through the rig's start, and fails when the start compares whole lines of the error
/// output without the cut. It sends no signal and asserts no time.
#[test]
fn b1013_a_start_whose_listening_line_a_line_of_process_1_breaks_comes_up() {
    let dir = common::scratch("b1013-broken-line");
    let body = format!(
        "for a in \"$@\"; do addr=$a; done\n\
         printf 'agentd: listening ' >&2\n\
         printf '{PROCESS_1_PREFIX}the worker is process 2; ended processes that are handed to process 1 are collected here\\n' >&2\n\
         printf 'on %s\\n' \"$addr\" >&2\n\
         sleep 600 &\n\
         wait"
    );
    let program = stand_in(&dir, &body);
    let listen = a_taken_port();
    let told = told();
    let _at_end = AtEnd(told.clone());
    let tells = told.clone();
    let outcome = std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            // The rig's drop ends what came up.
            drop(
                Direct::start_process(Opts {
                    first_process: true,
                    start_test: StartTest {
                        namespace_program: Some(program),
                        listen: Some(listen),
                        started: Some(Arc::new(move |started: &Started| {
                            note(&tells, Seen::of(started.pid));
                        })),
                        ..StartTest::default()
                    },
                    ..Opts::default()
                })
                .await,
            );
        });
    })
    .join();
    let words = outcome.err().map(|payload| {
        payload
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_string()))
            .unwrap_or_default()
    });
    assert!(
        words.is_none(),
        "a line of process 1 between two pieces of the worker's listening line kept the start from coming up:\n{}",
        words.unwrap_or_default()
    );
    let program = the_started(&told);
    until("the rig ended the namespace program", || !program.runs());
}
