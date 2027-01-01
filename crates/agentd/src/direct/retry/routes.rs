//! The walk over the routes: carries out the ladder's decisions after a failure, and moves the engine to another route or level.

use super::disk_stop::engine_fault_stop;
use super::*;

/// Carries out the ladder's decisions after one failure until a prompt can go out or the user's cancel comes; `false` when
/// the call ends with the failure.
#[allow(clippy::too_many_arguments)]
pub(super) async fn walk_ladder<R, W>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    activity: &Activity,
    session_id: &str,
    plan: &PromptPlan,
    attempts: &mut [DirectAttempt],
    record: &mut FailoverRecord,
    chain: &mut HandedOver,
    failure: &Failure,
    mut decision: Next,
) -> bool
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    let detail = &failure.detail;
    // What the walk over the routes meets after this failure: a pass in which every route answers its small test request and then
    // refuses the switch with the engine's bare error is the machine failing, not a provider.
    let mut tally = Tally::default();
    // Issue 1512: with the user's cancel up no route is asked or switched; a stop of the ladder keeps its own end.
    while !cancel_up(plan) || matches!(decision, Next::Stop(_)) {
        let ladder = &mut chain.ladder;
        let next = match decision {
            Next::Stop(why) => {
                ladder_stopped(
                    collector,
                    plan,
                    attempts,
                    record,
                    ladder,
                    failure.class,
                    why,
                );
                return false;
            }
            Next::Retry { wait } => {
                wait_to_retry(collector, activity, plan, attempts, ladder, failure, wait).await;
                None
            }
            Next::Effort { level } => {
                lower_effort(
                    client, collector, session_id, plan, record, ladder, failure, level,
                )
                .await
            }
            _ if failover_of(plan).is_none() => return false,
            Next::Switch { to, kind } => {
                try_switch(
                    client, collector, session_id, plan, record, ladder, to, kind, detail, None,
                    &mut tally,
                )
                .await
            }
            // Every usable route was walked once and each answered its small test request and then refused the switch with the
            // bare error that began the walk: the engine is failing on the machine. More passes and waits cannot help.
            Next::AllDown { .. }
                if tally.is_local_fault() && local_fault::bare_internal_error(detail) =>
            {
                engine_fault_stop(collector, plan, attempts, record, detail, &tally).await;
                return false;
            }
            Next::AllDown { wait, pass } => {
                let route_left = wait_for_a_route(
                    client, collector, activity, session_id, plan, attempts, record, chain, detail,
                    wait, pass,
                )
                .await;
                if !route_left {
                    return false;
                }
                None
            }
        };
        let Some(next) = next else { break };
        decision = next;
    }
    true
}

/// The ladder has nothing left to try: what the end of the stage says about it.
fn ladder_stopped(
    collector: &DirectCollector,
    plan: &PromptPlan,
    attempts: &mut [DirectAttempt],
    record: &mut FailoverRecord,
    ladder: &mut Ladder,
    class: RetryClass,
    why: StopWhy,
) {
    // Only a stop with no route left is the Region rule's to explain; another stop (the work's own limit, the resumes of one route) keeps its
    // own words.
    if why == StopWhy::NoRouteRemains {
        region_stop(ladder, collector, attempts, &plan.retry);
    }
    // Issue 1397: a content filter with no model left to move to; the run's detail names `ham continue` with a model.
    record.stage.content_filter_stop = class == RetryClass::ContentFilter;
    if let Some(note) = ladder.take_off_list_note() {
        plan.retry
            .log_line(&format!("direct turn ladder stop: {note}"));
        record.stage.off_list = Some(note);
    }
}

/// Says that a resume on the same route follows and waits for it.
async fn wait_to_retry(
    collector: &DirectCollector,
    activity: &Activity,
    plan: &PromptPlan,
    attempts: &mut [DirectAttempt],
    ladder: &Ladder,
    failure: &Failure,
    wait: Duration,
) {
    let (class, detail) = (failure.class, &failure.detail);
    // Issue 295: the spread never shortens the wait the provider asked for.
    let wait = plan.retry.jittered_after(wait, &failure.err);
    note_backoff(attempts, wait);
    // "Try 2 of 4" counts the tries on this route: the resumes sent here so far, and the most it gets.
    let (used, allowed) = ladder.retry_progress();
    let (n, of) = (used + 1, allowed + 1);
    collector.record_provider_retry(n, of, class.as_str(), wait.as_secs(), detail);
    let note = retry_note(n, of, class, wait, detail);
    plan.retry.log_line(&format!("direct turn {note}"));
    wait_marking(wait, plan, activity).await;
}

/// Issue 1198: the one more try on the same model at a lower reasoning level: the next decision of the ladder when the engine refused it, as
/// [`try_switch`] gives it for a route.
#[allow(clippy::too_many_arguments)]
async fn lower_effort<R, W>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    session_id: &str,
    plan: &PromptPlan,
    record: &mut FailoverRecord,
    ladder: &mut Ladder,
    failure: &Failure,
    level: &'static str,
) -> Option<Next>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    let now = tokio::time::Instant::now().into_std();
    let Some(effort) = record.effort.as_mut() else {
        return Some(ladder.effort_refused(now));
    };
    let (id, timeout) = (&effort.config_id, switch_timeout(plan));
    if let Err(why) = set_effort(client, collector, session_id, id, level, timeout).await {
        plan.retry.log_line(&format!(
            "direct turn reasoning effort {level} refused: {why}"
        ));
        record.effort = None;
        return (!cancel_up(plan)).then(|| ladder.effort_refused(now));
    }
    effort.level = level.to_string();
    ladder.effort_lowered(level);
    let (from, to) = (failure.model.clone(), failure.model.clone());
    let detail = Some(failure.detail.clone()).filter(|d| !d.is_empty());
    let (kind, class) = (DirectSwitchKind::Effort, ladder.last_class());
    let switch = keep_switch(collector, record, from, to, kind, class, detail);
    plan.retry.log_line(&format!(
        "direct turn provider switch {}: {} at reasoning effort {level} (Effort, {}); the content filter blocked a response at a higher level",
        switch.n, switch.to, switch.class
    ));
    None
}

/// Every route is down: waits, asks the routes and begins a new pass where one answers, as often as it takes. The next pass begins on the first
/// route whose small test request is answered, or on the preferred route when there is no probe. `false` when no usable route is left; a cancel of
/// the user ends it at once.
#[allow(clippy::too_many_arguments)]
async fn wait_for_a_route<R, W>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    activity: &Activity,
    session_id: &str,
    plan: &PromptPlan,
    attempts: &mut [DirectAttempt],
    record: &mut FailoverRecord,
    chain: &mut HandedOver,
    detail: &str,
    mut wait: Duration,
    pass: u32,
) -> bool
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    record.passes = pass;
    record
        .outage_since
        .get_or_insert_with(tokio::time::Instant::now);
    note_backoff(attempts, wait);
    let probe = failover_of(plan).and_then(|f| f.probe.as_ref());
    loop {
        if wait_out(collector, activity, plan, record, chain, detail, wait, pass).await {
            return true;
        }
        let ladder = &mut chain.ladder;
        let mut start = None;
        for i in ladder.probe_targets() {
            if let Some(probe) = probe {
                record.probes += 1;
                let Some(answer) = probed(probe.as_ref(), ladder.route(i), plan).await else {
                    return true;
                };
                plan.retry.log_line(&format!(
                    "direct turn probe of {}: {answer:?}",
                    ladder.route(i).id
                ));
                match answer {
                    ProbeAnswer::Healthy => {}
                    ProbeAnswer::Refused(_) => {
                        ladder.exclude(i);
                        continue;
                    }
                    ProbeAnswer::Down(_) => continue,
                }
            }
            start = Some(i);
            break;
        }
        if let Some(start) = start {
            // The engine moves when the pass begins elsewhere than where it is.
            let now = tokio::time::Instant::now().into_std();
            let Some((to, kind)) = ladder.begin_pass(start, now) else {
                break;
            };
            let from = ladder.route(ladder.current()).id.clone();
            let (class, why) = ("unavailable", "every route had failed; this one answered");
            let taken = take_route(
                client, collector, session_id, plan, record, ladder, from, to, kind, class, why,
            )
            .await;
            if taken.is_ok() {
                break;
            }
            ladder.exclude(to);
        } else if ladder.usable().is_empty() {
            region_stop(ladder, collector, attempts, &plan.retry);
            return false;
        }
        wait = ladder.next_wait();
    }
    record.outage_since = None;
    true
}

/// One wait with every route down, and what the run says about it; `true` when the user's cancel ended it.
#[allow(clippy::too_many_arguments)]
async fn wait_out(
    collector: &DirectCollector,
    activity: &Activity,
    plan: &PromptPlan,
    record: &mut FailoverRecord,
    chain: &mut HandedOver,
    detail: &str,
    wait: Duration,
    pass: u32,
) -> bool {
    let (policy, ladder, outage) = (&plan.retry, &chain.ladder, &mut chain.outage);
    // Issue 295: a policy with jitter spreads the wait (a real run); one without waits the scheduled wait.
    let wait = if policy.jitter {
        outage_wait_with(wait, random_u64())
    } else {
        wait.max(Duration::from_secs(5))
    };
    let mut why = detail.to_string();
    if ladder.holding() {
        let cause = if record.switches.len() >= MAX_DIRECT_SWITCHES {
            format!("because the run has made {MAX_DIRECT_SWITCHES} switches, the most it records")
        } else {
            format!(
                "after {} prompts and {} switches that achieved nothing",
                ladder.fruitless_prompts(),
                ladder.fruitless()
            )
        };
        why = format!(
            "switching is on hold {cause}, so only the route you chose is asked, once per answered test request; {detail}"
        );
    }
    // Issue 135: the routes the Region rule left out are named too, so the wait says why they are not asked.
    if let Some(note) = ladder.region_note() {
        why = detail_with_note(&why, note);
    }
    collector.record_provider_wait(pass, wait.as_secs(), &why);
    policy.log_line(&format!(
        "direct turn every route failed: waiting {} s before pass {}",
        wait.as_secs(),
        pass + 1
    ));
    if wait_marking(wait, plan, activity).await {
        return true;
    }
    outage.waited += wait;
    record.waited_s += wait.as_secs();
    let waited_s = outage.waited.as_secs();
    if !outage.alarmed && outage.waited >= OUTAGE_ALARM_AFTER {
        outage.alarmed = true;
        collector.record_provider_outage(waited_s);
    }
    // The hook of the recovery ladder's "needs your input": after this long with every route down the run says so once and goes
    // on waiting and probing until its deadline or the user's cancel.
    if !outage.noticed && failover_of(plan).is_some_and(|f| outage.waited >= f.notice_after) {
        outage.noticed = true;
        outage.notice_id = Some(collector.record_outage_notice(waited_s));
        policy.log_line(&format!(
            "direct turn outage notice: every route down for {} minutes",
            waited_s / 60
        ));
    }
    false
}

/// One step of a walk over the routes: asks route `to` and moves the engine there. The next decision of the ladder when that failed; `None`
/// when the engine is on the route, or when the user's cancel came first. `blocked` is the model a content filter blocked, when the walk
/// leaves it before a prompt.
///
/// The small test request comes first: the whole conversation is sent to a route only when the route answered a
/// question of 16 tokens. A route that does not answer is used up for the pass, one the provider refuses is out for the session; neither
/// costs a prompt.
#[allow(clippy::too_many_arguments)]
async fn try_switch<R, W>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    session_id: &str,
    plan: &PromptPlan,
    record: &mut FailoverRecord,
    ladder: &mut Ladder,
    to: usize,
    kind: DirectSwitchKind,
    detail: &str,
    blocked: Option<&str>,
    tally: &mut Tally,
) -> Option<Next>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    let now = || tokio::time::Instant::now().into_std();
    let (before, when, why) = match blocked {
        Some(_) => (
            "a prompt on a blocked model",
            " before the prompt",
            "; the engine was on a blocked model",
        ),
        None => ("a switch", "", ""),
    };
    let probe = failover_of(plan).and_then(|f| f.probe.as_ref());
    if let Some(probe) = probe {
        record.probes += 1;
        let answer = probed(probe.as_ref(), ladder.route(to), plan).await?;
        plan.retry.log_line(&format!(
            "direct turn probe of {} before {before}: {answer:?}",
            ladder.route(to).id
        ));
        if answer != ProbeAnswer::Healthy {
            tally.other();
        }
        match answer {
            ProbeAnswer::Healthy => {}
            ProbeAnswer::Down(_) => return Some(ladder.unanswered(to, now())),
            ProbeAnswer::Refused(_) => return Some(ladder.refused(to, now())),
        }
    }
    let from = blocked
        .unwrap_or(&ladder.route(ladder.current()).id)
        .to_string();
    let class = ladder.last_class();
    match take_route(
        client, collector, session_id, plan, record, ladder, from, to, kind, class, detail,
    )
    .await
    {
        Ok(switch) => {
            plan.retry.log_line(&format!(
                "direct turn provider switch {}{when}: {} -> {} ({kind:?}, {}){why}",
                switch.n, switch.from, switch.to, switch.class
            ));
            None
        }
        Err(why) => {
            if probe.is_some() && local_fault::bare_internal_error(&why) {
                tally.local_refusal();
            } else {
                tally.other();
            }
            (!cancel_up(plan)).then(|| ladder.refused(to, now()))
        }
    }
}

/// Moves the engine from the model `from` to route `to` and keeps the switch; the words of a refusal go to the log too.
#[allow(clippy::too_many_arguments)]
async fn take_route<R, W>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    session_id: &str,
    plan: &PromptPlan,
    record: &mut FailoverRecord,
    ladder: &mut Ladder,
    from: String,
    to: usize,
    kind: DirectSwitchKind,
    class: &str,
    detail: &str,
) -> Result<DirectSwitch, String>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    let target = ladder.route(to).clone();
    let timeout = switch_timeout(plan);
    if let Err(why) = set_model(
        client,
        collector,
        session_id,
        &plan.engine,
        &target,
        timeout,
    )
    .await
    {
        plan.retry.log_line(&format!(
            "direct turn provider switch to {} refused: {why}",
            target.id
        ));
        return Err(why);
    }
    let detail = switch_detail(ladder, detail);
    ladder.switched(to);
    record.final_model = Some(target.id.clone());
    Ok(keep_switch(
        collector, record, from, target.id, kind, class, detail,
    ))
}

/// A change the engine confirmed: told as an event and kept in the run's record.
fn keep_switch(
    collector: &DirectCollector,
    record: &mut FailoverRecord,
    from: String,
    to: String,
    kind: DirectSwitchKind,
    class: &str,
    detail: Option<String>,
) -> DirectSwitch {
    let switch = DirectSwitch {
        n: u32::try_from(record.switches.len() + 1).unwrap_or(u32::MAX),
        at: format_rfc3339(now_unix()),
        from,
        to,
        kind,
        class: class.to_string(),
        detail,
    };
    collector.record_provider_switch(&switch);
    record.switches.push(switch.clone());
    switch
}

/// How long the engine may take to answer a change of its model or level.
fn switch_timeout(plan: &PromptPlan) -> Duration {
    failover_of(plan).map_or(Duration::from_secs(30), |f| f.switch_timeout)
}

/// Sets the option `config_id` of the session to `value` (`session/set_config_option`) and gives the value the engine reports back.
async fn set_option<R, W>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    session_id: &str,
    config_id: &str,
    value: &str,
    timeout: Duration,
) -> Result<Option<String>, String>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    let answer = tokio::time::timeout(
        timeout,
        client.request(
            "session/set_config_option",
            json!({ "sessionId": session_id, "configId": config_id, "value": value }),
            collector,
        ),
    )
    .await
    .map_err(|_| format!("no answer within {} s", timeout.as_secs()))?
    .map_err(|e| scrub_detail(&e.to_string()))?;
    Ok(answer
        .get("configOptions")
        .and_then(Value::as_array)
        .and_then(|opts| {
            opts.iter()
                .find(|o| o.get("id").and_then(Value::as_str) == Some(config_id))
        })
        .and_then(|o| o.get("currentValue"))
        .and_then(Value::as_str)
        .map(str::to_string))
}

/// Asks the engine to run the next prompt on `route` (the option `model`) and checks what it reports back. The engine applies the
/// model to the NEXT prompt (measured 2026-10-15), which is why a switch happens only between two prompts.
pub(crate) async fn set_model<R, W>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    session_id: &str,
    engine: &str,
    route: &Route,
    timeout: Duration,
) -> Result<(), String>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    // The engine takes the model in its own form (`acp_model_value`); the route keeps the catalog id.
    let value = acp_model_value(engine, &route.id);
    collector.note_switch_asked();
    let reported = set_option(client, collector, session_id, "model", &value, timeout).await?;
    if reported.as_ref() == Some(&value) {
        return Ok(());
    }
    Err(format!(
        "the engine reported {} instead of the model asked for",
        reported.as_deref().unwrap_or("none")
    ))
}

/// Issue 1198: asks the engine to run the next prompt of the session at the reasoning level `level` (the session's own effort option
/// `config_id`, an option of the category `thought_level`) and checks what it reports back, as [`set_model`] does for a model.
async fn set_effort<R, W>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    session_id: &str,
    config_id: &str,
    level: &str,
    timeout: Duration,
) -> Result<(), String>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    let reported = set_option(client, collector, session_id, config_id, level, timeout).await?;
    if reported.as_deref() == Some(level) {
        return Ok(());
    }
    Err(format!(
        "the engine reported the level {} instead of the level asked for",
        reported.as_deref().unwrap_or("none")
    ))
}

/// The detail of a switch record: the failure as before (`None` when it is empty), with the ladder's note of the routes it left out for a
/// Region-bound vendor after it. Without a note the detail is the failure, byte for byte.
fn switch_detail(ladder: &mut Ladder, detail: &str) -> Option<String> {
    // Issue 277: the step to another vendor's model says so after the failure, and the Region note, if any, follows it.
    let detail = match ladder.take_chain_note() {
        Some(note) => detail_with_note(detail, &note),
        None => detail.to_string(),
    };
    match ladder.take_region_note() {
        Some(note) => Some(detail_with_note(&detail, &note)),
        None => Some(detail).filter(|d| !d.is_empty()),
    }
}

/// Issue 1151: no prompt goes to a model the provider's content filter blocked earlier in the engine session. The engine can still be
/// on such a model when the move after the block could not be made (every target was refused or did not answer its small test request,
/// or no model of the vendor was left). Before the first send of a call the session then moves first, by the ladder's own rule
/// ([`Ladder::leave_blocked`]), to the first usable route of another model of the same vendor; a target that does not answer or that
/// the engine refuses is replaced by the next. When no route takes the session, nothing is sent and the call ends as the block ended:
/// with the provider's answer that blocked the model ([`FailoverRecord::block_error`]).
///
/// Issue 1512: `Some` when the user's cancel came meanwhile: the words of the block, the failure the run was working on. Nothing is sent then.
pub(super) async fn leave_blocked_model<R, W>(
    client: &mut AcpClient<R, W>,
    collector: &mut DirectCollector,
    session_id: &str,
    plan: &PromptPlan,
    record: &mut FailoverRecord,
    ladder: &mut Ladder,
) -> Result<Option<String>, AcpError>
where
    R: AsyncRead + Unpin + Send,
    W: AsyncWrite + Unpin + Send,
{
    let on = record
        .final_model
        .clone()
        .unwrap_or_else(|| plan.model.clone());
    if !record.blocks(&on) {
        return Ok(None);
    }
    let blocked = record.block_error.clone().unwrap_or_else(|| AcpError::Rpc {
        code: -32603,
        message: format!(
            "Internal error: the response was blocked by a content filter on {on} earlier in this session"
        ),
        data: None,
    });
    let detail = scrub_detail(&blocked.to_string());
    let policy = &plan.retry;
    if record.switches.len() >= MAX_DIRECT_SWITCHES {
        ladder.force_hold();
    }
    let mut decision = ladder.leave_blocked(&on);
    loop {
        if cancel_up(plan) {
            return Ok(Some(detail));
        }
        let (Some(_), Next::Switch { to, kind }) = (failover_of(plan), decision) else {
            policy.log_line(&format!(
                "direct turn the engine is on {on}, which the content filter blocked in this session, and no other model of its vendor took the session: the prompt is not sent"
            ));
            // Issue 1397: the call ends as the block ended, with no model left to move to.
            record.stage.content_filter_stop = true;
            return Err(blocked);
        };
        match try_switch(
            client,
            collector,
            session_id,
            plan,
            record,
            ladder,
            to,
            kind,
            &detail,
            Some(&on),
            &mut Tally::default(),
        )
        .await
        {
            Some(next) => decision = next,
            None => return Ok(cancel_up(plan).then_some(detail)),
        }
    }
}
