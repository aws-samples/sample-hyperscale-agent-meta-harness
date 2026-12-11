//! Issue 933: a git that does not return, in the read of a stopped session's storage, held by order.
//!
//! `b854_a_git_that_does_not_return_ends_at_the_budget_and_no_git_is_left_behind` (`b854_recover.rs`) gave the read 1 s, 2 s or 4 s
//! (`budgetS`) and wanted the stand-in git to have held a call when the read ended. On a crowded machine the real git calls before the
//! held one used up those seconds, and the read ended at its limit, rightly, before the stand-in was called.
//!
//! These tests give the read no short limit. The request has the product's own limit, `RECOVERY_WORKER_BUDGET_S`, and the read goes
//! through `recover::handle`, which names the end of `budgetS` when it begins, on a runtime of one thread. Once the stand-in has written
//! that it holds its call, the test pauses that runtime's clock (`tokio::time::pause`): from then on the clock moves only to the next
//! timer, so the read's limit comes without the machine's time passing, and the read answers as it does at its limit. The order is what
//! is held: the stand-in held the call, the clock was then paused, and the read then answered `budget` at its limit on that clock, with
//! nothing in the bucket, no PUT and no git of the read left behind. No wall-clock bound is part of it.
//!
//! agentd starts `git` by name and a process cannot change its own search path here, so each test starts itself once more with the
//! stand-in first on the path ([`second_process`], as the kept-commits tests do in `b860_kept_support`).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::b854_support;
#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use agentd::direct::recover;
use b854_support::{ATTEMPT, LATE_FILE, LATE_TEXT, machine_app, stopped_session};
use harness_protocol::direct::RECOVERY_WORKER_BUDGET_S;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// The variable that names, in the second process, the folder of the stand-in and the word of the call it holds.
const HOLD_VAR: &str = "HAMH_I933_HOLD";

/// The git of this machine's search path, before the stand-in leads it.
fn real_git() -> PathBuf {
    std::env::var_os("PATH")
        .and_then(|path| {
            std::env::split_paths(&path)
                .map(|dir| dir.join("git"))
                .find(|git| git.is_file() && !git.starts_with(std::env::temp_dir()))
        })
        .expect("git on the search path")
}

/// A stand-in for a storage, or a disk, that stops answering while git works on it: a `git` that does not return from one call. It is
/// armed by the file `arm`, which holds the word of the call to hold (an empty line: the first call). The first call after arming that
/// names the word takes the file away (`mv`, so one call holds), writes its words to `held.txt`, writes its process id to `holding` (the
/// sign the test waits for) and becomes `sleep infinity`, which never ends by itself. Every other call is the real git.
fn stalling_git(dir: &Path) -> PathBuf {
    let bin = dir.join("bin");
    std::fs::create_dir_all(&bin).unwrap();
    let d = dir.display();
    let script = format!(
        "#!/bin/sh\n\
         if [ -f '{d}/arm' ] && read -r word < '{d}/arm'; then\n\
         hit=\n\
         if [ -z \"$word\" ]; then hit=1; fi\n\
         for a in \"$@\"; do if [ \"$a\" = \"$word\" ]; then hit=1; fi; done\n\
         if [ -n \"$hit\" ] && mv '{d}/arm' '{d}/taken' 2>/dev/null; then\n\
         echo \"$*\" >> '{d}/held.txt'\n\
         echo $$ > '{d}/holding.new' && mv '{d}/holding.new' '{d}/holding'\n\
         exec sleep infinity\n\
         fi\n\
         fi\n\
         exec '{}' \"$@\"\n",
        real_git().display()
    );
    let path = bin.join("git");
    std::fs::write(&path, script).unwrap();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
    bin
}

/// For a test whose git calls must go through the stand-in: in the first process the stand-in is
/// made and the test starts itself once more with it first on the search path, waits for that process and wants it to have passed;
/// the answer is then `None`. In the second process the answer is the stand-in's folder, and the test goes on.
fn second_process(test: &str) -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(HOLD_VAR) {
        return Some(PathBuf::from(dir));
    }
    let dir = common::scratch("i933-git");
    let bin = stalling_git(&dir);
    let search = format!(
        "{}:{}",
        bin.display(),
        std::env::var("PATH").unwrap_or_default()
    );
    let out = std::process::Command::new(std::env::current_exe().unwrap())
        .args(["--exact", test, "--nocapture", "--test-threads=1"])
        .env("PATH", search)
        .env(HOLD_VAR, &dir)
        .stdin(std::process::Stdio::null())
        .output()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        out.status.success() && text.contains("test result: ok. 1 passed"),
        "{test}, in the process whose search path leads with the stand-in git:\n{text}"
    );
    print!("{}", String::from_utf8_lossy(&out.stdout));
    None
}

/// The process ids of the children of this process that are a held stand-in (`sleep`, which a held call becomes).
fn held_children() -> Vec<u32> {
    let out = std::process::Command::new("pgrep")
        .args(["-P", &std::process::id().to_string(), "sleep"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .split_whitespace()
        .filter_map(|p| p.parse().ok())
        .collect()
}

/// Whether the process `pid` was ended, at this instant: it is gone or a zombie, it is exiting, or a `SIGKILL` is pending for it. A
/// `SIGKILL` that was sent stays pending in the shared set (`ShdPnd`) until the process is gone, so the answer needs no wait.
fn killed(pid: u32) -> bool {
    let Ok(status) = std::fs::read_to_string(format!("/proc/{pid}/status")) else {
        return true;
    };
    let field = |name: &str| {
        status
            .lines()
            .find_map(|l| l.strip_prefix(name))
            .map(str::trim)
            .unwrap_or_default()
            .to_string()
    };
    let pending = |name: &str| u64::from_str_radix(&field(name), 16).unwrap_or(0);
    const SIGKILL_BIT: u64 = 1 << (9 - 1);
    const PF_EXITING: u64 = 0x4;
    let flags = std::fs::read_to_string(format!("/proc/{pid}/stat"))
        .ok()
        .and_then(|stat| {
            let (_, rest) = stat.rsplit_once(") ")?;
            rest.split_whitespace().nth(6)?.parse::<u64>().ok()
        })
        .unwrap_or(0);
    let state = field("State:");
    state.starts_with('Z')
        || state.starts_with('X')
        || (pending("ShdPnd:") | pending("SigPnd:")) & SIGKILL_BIT != 0
        || flags & PF_EXITING != 0
}

/// What one read came to.
struct Held {
    answer: harness_protocol::direct::RecoveryAnswer,
    /// The words of the call the stand-in held.
    call: String,
    /// The stand-in's process id while it held the call.
    pid: u32,
    /// The read's log.
    said: String,
}

/// One read of the stopped session's storage `s` through `recover::handle` with the product's own limit, on a machine `label` of its
/// own, the stand-in in `dir` armed to hold the call that names `word`. The read runs on a runtime of one thread. Once the stand-in holds
/// its call, the test stops that runtime's clock: from then on it moves only to the runtime's next timer, while nothing else can run.
/// The read must then end at its own limit on that clock, the end of `budgetS` that `handle` named when it began: not before, and not
/// later, and before the clock reaches twice the limit, which fails the test with what the read said. A read that answers before the
/// stand-in held its call fails the test with its answer. Each held stand-in must have been ended when the read answered.
fn read_held(s: &b854_support::Stopped, dir: &Path, label: &str, word: &str) -> Held {
    for left in ["holding", "held.txt", "taken"] {
        let _ = std::fs::remove_file(dir.join(left));
    }
    std::fs::write(dir.join("arm"), format!("{word}\n")).unwrap();
    let mut req = s.request(ATTEMPT);
    req.budget_s = RECOVERY_WORKER_BUDGET_S;
    let limit = Duration::from_secs(u64::from(req.budget_s));
    let (app, log) = machine_app(s, label);
    let reads = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (answer, pid, began, stopped, answered, left) = reads.block_on(async {
        let began = tokio::time::Instant::now();
        let read = recover::handle(&app, &req);
        tokio::pin!(read);
        let holding = dir.join("holding");
        let pid = loop {
            if let Ok(text) = std::fs::read_to_string(&holding)
                && let Ok(pid) = text.trim().parse::<u32>()
            {
                break pid;
            }
            tokio::select! {
                answer = &mut read => panic!(
                    "TRIGGER PRESENT: {label}: the stand-in held a `git` call naming {word:?} before the read answered: {answer:?}\n{}",
                    log.lines().join("\n")
                ),
                () = tokio::time::sleep(Duration::from_millis(5)) => {}
            }
        };
        // The call is held and the read has not answered. The clock of the read is the test's from here on.
        let stopped = tokio::time::Instant::now();
        tokio::time::pause();
        let answer = tokio::select! {
            biased;
            answer = &mut read => answer,
            () = tokio::time::sleep(limit * 2) => panic!(
                "{label}: the read did not end at its limit of {limit:?}: the clock is at twice the limit\n{}",
                log.lines().join("\n")
            ),
        };
        let answered = tokio::time::Instant::now();
        // Read before anything else runs: the held git and every held stand-in, at the instant of the answer.
        let left: Vec<u32> = held_children()
            .into_iter()
            .chain([pid])
            .filter(|p| !killed(*p))
            .collect();
        tokio::time::resume();
        (answer, pid, began, stopped, answered, left)
    });
    let _ = std::fs::remove_file(dir.join("arm"));
    let said = log.lines().join("\n");
    // `handle` named its end when it began: after `began` and no later than `stopped`. The clock moves only to timers, which it rounds
    // up to their next millisecond.
    assert!(
        answered - began >= limit && answered <= stopped + limit + Duration::from_millis(1),
        "{label}: the read answered at its limit of {limit:?} on the stopped clock: it answered {:?} after it began, and the clock was \
         stopped {:?} after it began\n{said}",
        answered - began,
        stopped - began
    );
    assert!(
        left.is_empty(),
        "{label}: a git of the read was not ended when the read answered: {left:?}\n{said}"
    );
    Held {
        answer,
        call: std::fs::read_to_string(dir.join("held.txt")).unwrap_or_default(),
        pid,
        said,
    }
}

/// The read has one limit, the request's `budgetS`, and every git the read started ends with it. Here the git itself does not return,
/// while the read's limit is the product's own (75 s) and its clock is stopped by the test once the call is held: at the first call of
/// the private repository (its setup), at the reading of the base into it (the seed) and at the bundle. Each time the read ends at its
/// limit on that clock and not before, the answer is `budget`, nothing is in the bucket, no PUT was sent, and every held git was ended
/// when the read answered: a held call never ends by itself (`sleep infinity`). When the call that does not return is the one that
/// fetches the saved copy for the comparison, the copy is stored already: it stays, and the comparison is unknown for the reason
/// `budget`.
#[test]
fn i933_a_held_git_ends_the_read_at_its_limit_with_budget_and_no_git_is_left() {
    let Some(dir) = second_process(
        "i933_git_held::i933_a_held_git_ends_the_read_at_its_limit_with_budget_and_no_git_is_left",
    ) else {
        return;
    };
    // The stopped session and its stand-ins run on a runtime of their own, with threads, as in the tests of `b854_recover.rs`.
    let sessions = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .unwrap();
    let _in_sessions = sessions.enter();
    let s = sessions.block_on(stopped_session());
    for (case, word) in [
        ("first-call", ""),
        ("seed", "read-tree"),
        ("bundle", "bundle"),
    ] {
        let held = read_held(&s, &dir, &format!("i933-{case}"), word);
        assert!(
            !held.call.is_empty() && held.call.contains(word),
            "{case}: the held call is the one named: {:?}",
            held.call
        );
        assert_eq!(
            (held.answer.recovered, held.answer.reason.as_deref()),
            (false, Some("budget")),
            "{case}: {:?}\n{}",
            held.answer,
            held.said
        );
        assert_eq!(held.answer.copy, None, "{case}");
        assert!(
            s.d.aws.get(&s.key()).is_none() && s.d.aws.put_attempts(&s.key()) == 0,
            "{case}: nothing is in the bucket, and nothing was sent"
        );
        assert!(held.pid > 0);
    }

    // After the copy is stored: the fetch of the saved copy does not return.
    let held = read_held(&s, &dir, "i933-fetch", "fetch");
    assert!(
        held.call.contains("fetch"),
        "the held call is the fetch of the saved copy: {:?}",
        held.call
    );
    assert!(
        held.answer.recovered,
        "a copy that is stored stays stored: {:?}\n{}",
        held.answer, held.said
    );
    let cmp = held
        .answer
        .comparison
        .clone()
        .expect("the comparison says why");
    assert!(!cmp.done(), "{cmp:?}");
    assert_eq!(cmp.reason.as_deref(), Some("budget"));
    assert_eq!(
        std::fs::read_to_string(s.stored_tree("kept-held-git").join(LATE_FILE)).unwrap(),
        LATE_TEXT
    );
}
