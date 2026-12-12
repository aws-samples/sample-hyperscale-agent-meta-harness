//! Issue 1295: the fakes of the test rig listen only on a port that this process may connect to. A ham session runs its tests inside the worker's own Landlock domain
//! (`agentd::sandbox::Policy::for_config`), which closes agentd's listen port and the credential port to connect and bind, and port 80 to connect; the kernel's
//! ephemeral range still hands such a port to `bind(127.0.0.1:0)`, about once in 15,000 binds there (13 of 200,000 binds in a measured sample).
//!
//! These tests force that order: the test's own thread gets a Landlock domain that lets it connect to one port in sixteen only (`may_reach`),
//! so nearly every port `bind(0)` hands out is closed to it, and a rig that takes the first port it is given is not reached. The domain
//! handles connect and the right to move a file into another folder, which it grants on the whole tree (no other file right, no bind right),
//! and every thread and process the test starts inherits it. A kernel without Landlock's network rights prints `NOT RUN:` (`common::not_run`).
#![allow(clippy::unwrap_used)]

#[allow(unused_imports)]
use crate::common;
#[allow(unused_imports)]
use crate::direct_support;

use crate::b854_support::{new_machine, stopped_session};
use crate::i1188_toolchains::{
    Store, a_later_slice_reads_the_list_at_the_runs_original_base, detail_t2,
};
use crate::tools_support::Rig;
use direct_support::{Direct, FakeAws, Opts};
use std::future::Future;

/// The ports the confined thread may connect to: one in sixteen, so one in eight of the odd ports `bind(0)` hands out.
fn may_reach(port: u16) -> bool {
    port % 16 == 1
}

/// Puts the calling thread in a Landlock domain that refuses every TCP connect to a port outside [`may_reach`]; `Err` names what the
/// kernel lacks. Landlock counts the right to move a file into another folder (`Refer`) as handled by every domain, so a domain that
/// handles connect alone would refuse each such rename with `EXDEV`; the domain gives that right back on the whole tree.
fn confine_connects() -> Result<(), String> {
    use landlock::{
        AccessFs, AccessNet, CompatLevel, Compatible, NetPort, PathBeneath, PathFd, Ruleset,
        RulesetAttr, RulesetCreatedAttr, RulesetStatus,
    };
    let lacks = |e: &dyn std::fmt::Display| format!("Landlock's TCP connect right: {e}");
    let mut rs = Ruleset::default()
        .set_compatibility(CompatLevel::HardRequirement)
        .handle_access(AccessNet::ConnectTcp)
        .map_err(|e| lacks(&e))?
        .handle_access(AccessFs::Refer)
        .map_err(|e| lacks(&e))?
        .create()
        .map_err(|e| lacks(&e))?
        .add_rule(PathBeneath::new(
            PathFd::new("/").map_err(|e| lacks(&e))?,
            AccessFs::Refer,
        ))
        .map_err(|e| lacks(&e))?;
    for port in (1..=u16::MAX).filter(|p| may_reach(*p)) {
        rs = rs
            .add_rule(NetPort::new(port, AccessNet::ConnectTcp))
            .map_err(|e| lacks(&e))?;
    }
    let status = rs.restrict_self().map_err(|e| lacks(&e))?;
    if status.ruleset != RulesetStatus::FullyEnforced {
        return Err(lacks(&format!("{:?}", status.ruleset)));
    }
    Ok(())
}

/// Runs `body` on a runtime of a thread that [`confine_connects`] confined first, so every worker thread of the runtime and every process
/// it starts is confined too. A panic of `body` is the test's panic; a kernel that cannot confine prints the `NOT RUN:` line.
fn where_most_ports_are_closed<F, Fut>(body: F)
where
    F: FnOnce() -> Fut + Send + 'static,
    Fut: Future<Output = ()>,
{
    let name = std::thread::current()
        .name()
        .unwrap_or("this test")
        .to_string();
    let ran = std::thread::Builder::new()
        .name(name)
        .spawn(move || {
            confine_connects()?;
            refused_where_closed();
            tokio::runtime::Builder::new_multi_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(body());
            Ok::<(), String>(())
        })
        .unwrap()
        .join();
    match ran {
        Ok(Ok(())) => {}
        Ok(Err(missing)) => {
            common::not_run(Err(missing));
        }
        Err(panic) => std::panic::resume_unwind(panic),
    }
}

/// The confinement is in force: a listener on a port outside [`may_reach`] is refused to this thread with the error the session gave.
fn refused_where_closed() {
    let mut held = Vec::new();
    let closed = loop {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        held.push(l);
        if !may_reach(port) {
            break port;
        }
    };
    let e = std::net::TcpStream::connect(("127.0.0.1", closed)).unwrap_err();
    assert_eq!(
        e.raw_os_error(),
        Some(libc::EACCES),
        "a connect to closed port {closed}: {e}"
    );
}

/// A connect from this thread to the `http://host:port` of a fake works.
fn reached(what: &str, base: &str) {
    let addr = base.trim_start_matches("http://");
    if let Err(e) = std::net::TcpStream::connect(addr) {
        panic!("{what} listens on {addr}, which this process may not connect to: {e}");
    }
}

#[test]
fn i1295_every_fake_of_the_rig_listens_on_a_port_this_process_reaches() {
    where_most_ports_are_closed(|| async {
        for _ in 0..16 {
            reached("the fake AWS", &FakeAws::start().await.base);
            reached(
                "the fake AWS that holds its acknowledgements",
                &FakeAws::start_holding_acks().await.base,
            );
            reached("the toolchain store", &Store::start().await.url);
            let rig = Rig::start().await;
            reached("the tool server of tools_support", &rig.addr.to_string());
            rig.stop().await;
        }
        let d = Direct::start(Opts::default()).await;
        reached("the in-process agentd", &d.base);
        reached("the fake AWS of the run", &d.aws.base);
    });
}

#[test]
fn i1295_a_machine_of_the_recovery_rig_listens_on_a_port_this_process_reaches() {
    where_most_ports_are_closed(|| async {
        let s = stopped_session().await;
        for n in 0..4 {
            let m = new_machine(&s, &format!("m{n}")).await;
            reached("a machine of b854_support", &m.url);
        }
    });
}

#[test]
fn i1295_a_later_slice_reads_the_list_at_the_runs_original_base_where_most_ports_are_closed() {
    where_most_ports_are_closed(a_later_slice_reads_the_list_at_the_runs_original_base);
}

/// Review of issue 1322: the wildcard listener of the helpers (`common::reachable_wildcard_tokio_listener`) is on the wildcard address
/// at a port this process reaches on the loopback address, where most ports are closed: a test that checks that the product closes such
/// a listener then reads a refusal by the address, never a port the session closes.
#[test]
fn d1322fix_a_wildcard_listener_of_the_helpers_is_reached_on_the_loopback_where_most_are_closed() {
    where_most_ports_are_closed(|| async {
        for _ in 0..16 {
            let listener = common::reachable_wildcard_tokio_listener();
            let addr = listener.local_addr().unwrap();
            assert!(
                addr.ip().is_unspecified(),
                "the listener is on the wildcard address: {addr}"
            );
            reached(
                "a wildcard listener of the helpers",
                &format!("127.0.0.1:{}", addr.port()),
            );
        }
    });
}

#[tokio::test(flavor = "multi_thread")]
async fn i1295_the_failure_message_of_a_later_slice_without_a_summary_names_the_missing_summary() {
    let d = Direct::start(Opts::default()).await;
    let said = std::panic::AssertUnwindSafe(|| detail_t2(&d));
    let said = std::panic::catch_unwind(said)
        .unwrap_or_else(|_| panic!("the message panicked where slice 2 stored no summary"));
    assert!(
        said.starts_with("no summary of slice 2 was stored; the log: "),
        "{said}"
    );
}
