//! Issue 1322: the as-process form of the rig (`direct_support::Direct::start_process`) gives `agentd serve` port 0
//! and checks the port the worker names in its listening line. A ham session runs the tests inside the
//! worker's Landlock domain, which closes a few TCP ports to connect and bind; the worker's own `bind` to port 0 can be handed one of
//! them, and a worker there is never reached. The rig tries one connection to the named port: a refusal by the machine (`EACCES`,
//! `EPERM`) ends that worker and starts another, at most `AS_PROCESS_PORT_TRIES` times, and a start whose every try was refused names
//! every refused port.
//!
//! A build host has no Landlock domain, so these tests inject the refusal through the rig's seam (`StartTest::connect`); the worker
//! is the real `agentd serve`.
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use direct_support::{Direct, Opts, PortConnect, StartTest, Started, StartedCall};
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};

type Asked = Arc<Mutex<Vec<SocketAddr>>>;
type Told = Arc<Mutex<Vec<(u32, String)>>>;
/// The addresses the seam was asked for, and each `agentd*.log` file of the rig's folder as its name and text.
type AskedAndLogs = (Vec<SocketAddr>, Vec<(String, String)>);

/// Whether process `pid` is still listed as a process that has not ended.
fn runs(pid: u32) -> bool {
    std::fs::read_to_string(format!("/proc/{pid}/stat")).is_ok_and(|stat| {
        stat.rfind(')')
            .and_then(|at| stat[at + 1..].split_whitespace().next())
            .is_some_and(|state| state != "Z")
    })
}

/// The rig's seam: notes every address it is asked to connect to and refuses the first `refuse` of them with `EACCES`, as the
/// session's Landlock domain refuses; the rest get a real connect.
fn refusing(refuse: usize, asked: Asked) -> PortConnect {
    Arc::new(move |addr: SocketAddr| {
        let mut seen = asked.lock().unwrap();
        seen.push(addr);
        if seen.len() <= refuse {
            return Err(std::io::Error::from_raw_os_error(libc::EACCES));
        }
        std::net::TcpStream::connect(addr).map(drop)
    })
}

/// The call the rig makes after each start: notes the started program's process id and the value it gave `--listen`.
fn noting(told: Told) -> StartedCall {
    Arc::new(move |s: &Started| told.lock().unwrap().push((s.pid, s.listen.clone())))
}

/// Starts the rig's real `agentd serve` with `start` on a runtime of its own thread and returns the rig's base and the status of a
/// `/ping` there, or the words of the start's panic.
fn start_with(start: StartTest) -> Result<(String, u16), String> {
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            let d = Direct::start_process(Opts {
                start_test: start,
                ..Opts::default()
            })
            .await;
            let (status, _) = direct_support::http("GET", &format!("{}/ping", d.base), None).await;
            (d.base.clone(), status)
        })
    })
    .join()
    .map_err(|payload| {
        payload
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_string()))
            .unwrap_or_default()
    })
}

#[test]
fn i1322_an_as_process_worker_on_a_refused_port_is_started_again_on_another() {
    let (asked, told): (Asked, Told) = Default::default();
    let (base, status) = start_with(StartTest {
        connect: Some(refusing(1, asked.clone())),
        started: Some(noting(told.clone())),
        ..StartTest::default()
    })
    .unwrap_or_else(|words| panic!("the start did not come up after one refused port:\n{words}"));
    let asked = asked.lock().unwrap().clone();
    let told = told.lock().unwrap().clone();
    assert_eq!(
        told.len(),
        2,
        "the rig started a second worker after the first one's port was refused: {told:?}"
    );
    assert!(
        told.iter().all(|(_, listen)| listen == "127.0.0.1:0"),
        "each worker was given port 0, so that it takes its own port: {told:?}"
    );
    assert!(
        !runs(told[0].0),
        "the worker on the refused port was ended: {told:?}"
    );
    assert_eq!(
        asked.len(),
        2,
        "one connection tried for each worker: {asked:?}"
    );
    assert_eq!(
        base,
        format!("http://{}", asked[1]),
        "the start took the second worker's port"
    );
    assert_eq!(status, 200, "the second worker answers /ping at {base}");
}

#[test]
fn i1322_an_as_process_start_whose_every_port_is_refused_names_the_refused_ports() {
    let (asked, told): (Asked, Told) = Default::default();
    let words = match start_with(StartTest {
        connect: Some(refusing(usize::MAX, asked.clone())),
        started: Some(noting(told.clone())),
        port_tries: Some(3),
        ..StartTest::default()
    }) {
        Ok((base, _)) => {
            panic!("the start came up at {base}, and every port its workers named was refused")
        }
        Err(words) => words,
    };
    let asked = asked.lock().unwrap().clone();
    let told = told.lock().unwrap().clone();
    assert_eq!(
        told.len(),
        3,
        "three workers were started: {told:?}\n{words}"
    );
    assert_eq!(
        asked.len(),
        3,
        "one connection tried for each: {asked:?}\n{words}"
    );
    let ports: Vec<u16> = asked.iter().map(SocketAddr::port).collect();
    assert!(
        words.starts_with(&format!(
            "agentd serve did not come up: 3 workers named a port this process may not connect to ({ports:?})"
        )),
        "the sentence names every refused port:\n{words}"
    );
    for (pid, _) in &told {
        assert!(!runs(*pid), "worker {pid} was ended: {words}");
    }
}

/// The listening line with which a worker names the address `at` in its error output.
fn listens_at(at: SocketAddr) -> String {
    format!("agentd: listening on {at}")
}

/// Starts the rig's real `agentd serve` with `start` like [`start_with`] and returns the addresses the seam was asked for and the text
/// of each `agentd*.log` file in the rig's folder, by file name, read before the rig ends.
fn start_and_read_logs(start: StartTest, asked: Asked) -> Result<AskedAndLogs, String> {
    std::thread::spawn(move || {
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        runtime.block_on(async move {
            let d = Direct::start_process(Opts {
                start_test: start,
                ..Opts::default()
            })
            .await;
            let mut logs: Vec<(String, String)> = std::fs::read_dir(&d.dir)
                .unwrap()
                .map(|e| e.unwrap().path())
                .filter_map(|p| {
                    let name = p.file_name()?.to_str()?.to_string();
                    (name.starts_with("agentd") && name.ends_with(".log"))
                        .then(|| (name, std::fs::read_to_string(&p).unwrap()))
                })
                .collect();
            logs.sort();
            (asked.lock().unwrap().clone(), logs)
        })
    })
    .join()
    .map_err(|payload| {
        payload
            .downcast_ref::<String>()
            .cloned()
            .or_else(|| payload.downcast_ref::<&str>().map(|s| (*s).to_string()))
            .unwrap_or_default()
    })
}

/// Review of issue 1322: a refused worker's error output is kept in a file of its own (`agentd.refused-<n>.log`, n the try), so the
/// next worker's `agentd.log` does not overwrite it.
#[test]
fn d1322fix_a_worker_on_a_refused_port_keeps_its_error_output_beside_the_next_workers() {
    let asked: Asked = Default::default();
    let (asked, logs) = start_and_read_logs(
        StartTest {
            connect: Some(refusing(1, asked.clone())),
            ..StartTest::default()
        },
        asked,
    )
    .unwrap_or_else(|words| panic!("the start did not come up after one refused port:\n{words}"));
    assert_eq!(
        asked.len(),
        2,
        "one connection tried for each worker: {asked:?}"
    );
    let names: Vec<&str> = logs.iter().map(|(name, _)| name.as_str()).collect();
    assert_eq!(
        names,
        ["agentd.log", "agentd.refused-1.log"],
        "the refused worker's error output is kept beside the running worker's"
    );
    assert!(
        logs[1].1.contains(&listens_at(asked[0])),
        "the kept file is the refused worker's, which named {}:\n{}",
        asked[0],
        logs[1].1
    );
    assert!(
        logs[0].1.contains(&listens_at(asked[1])) && !logs[0].1.contains(&listens_at(asked[0])),
        "agentd.log is the running worker's, which named {}:\n{}",
        asked[1],
        logs[0].1
    );
}

/// Review of issue 1322: a start whose every port was refused names the kept error output of each refused worker and shows the last
/// lines of the last one, in its panic after the refused ports.
#[test]
fn d1322fix_a_start_whose_every_port_is_refused_names_each_refused_workers_error_output() {
    let asked: Asked = Default::default();
    let words = match start_and_read_logs(
        StartTest {
            connect: Some(refusing(usize::MAX, asked.clone())),
            port_tries: Some(2),
            ..StartTest::default()
        },
        asked.clone(),
    ) {
        Ok(_) => panic!("the start came up, and every port its workers named was refused"),
        Err(words) => words,
    };
    let asked = asked.lock().unwrap().clone();
    assert_eq!(
        asked.len(),
        2,
        "one connection tried for each: {asked:?}\n{words}"
    );
    for (n, at) in asked.iter().enumerate() {
        let name = format!("/agentd.refused-{}.log", n + 1);
        let path = words
            .split_whitespace()
            .map(|w| w.trim_matches(|c: char| matches!(c, ',' | ';' | ':' | '(' | ')')))
            .find(|w| w.ends_with(&name))
            .unwrap_or_else(|| panic!("the sentence names the kept file {name}:\n{words}"));
        let kept = std::fs::read_to_string(path).unwrap_or_else(|e| panic!("{path}: {e}"));
        assert!(
            kept.contains(&listens_at(*at)),
            "{path} is the error output of the worker that named {at}:\n{kept}"
        );
    }
    assert!(
        words.contains(&listens_at(asked[1])),
        "the sentence shows the last lines of the last refused worker:\n{words}"
    );
}
