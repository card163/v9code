//! Routing commands from the window to the thread tasks, and the asks that need no thread.

use super::*;

pub(super) async fn dispatch(mut rx: tmpsc::UnboundedReceiver<Cmd>, emit: Emit) {
    let mut threads: HashMap<String, tmpsc::UnboundedSender<ThreadCmd>> = HashMap::new();
    while let Some(cmd) = rx.recv().await {
        threads.retain(|_, t| !t.is_closed());
        match cmd {
            Cmd::Open { thread, link, cwd, prompt, images, resume } => {
                let (tx, trx) = tmpsc::unbounded_channel();
                threads.insert(thread.clone(), tx);
                tokio::spawn(run_thread(thread, link, cwd, prompt.map(|t| (t, images)), resume, trx, emit.clone()));
            }
            Cmd::Prompt { thread, text, images } => forward(&threads, &thread, ThreadCmd::Prompt(text, images, None), &emit),
            Cmd::BotPrompt { thread, text, images, via, model, previous } => {
                forward(&threads, &thread, ThreadCmd::Prompt(text, images, Some((via, model, previous))), &emit)
            }
            Cmd::Cancel { thread } => forward(&threads, &thread, ThreadCmd::Cancel, &emit),
            Cmd::Answer { thread, req, option } => forward(&threads, &thread, ThreadCmd::Answer(req, option), &emit),
            // a missing helper is no error worth showing: the title stays as it is
            Cmd::Assist { thread, user, agent, want_title, notice } => {
                if let Some(t) = threads.get(&thread) {
                    let _ = t.send(ThreadCmd::Assist { user, agent, want_title, notice });
                }
            }
            Cmd::Complete { thread, id, name, lang, prefix, suffix } => {
                if let Some(t) = threads.get(&thread) {
                    let _ = t.send(ThreadCmd::Complete { id, name, lang, prefix, suffix });
                }
            }
            Cmd::Checkpoints { ref thread }
            | Cmd::CreateCheckpoint { ref thread, .. }
            | Cmd::Diff { ref thread, .. }
            | Cmd::Restore { ref thread, .. }
            | Cmd::TermOpen { ref thread, .. }
            | Cmd::TermInput { ref thread, .. }
            | Cmd::TermResize { ref thread, .. }
            | Cmd::SetChoice { ref thread, .. }
            | Cmd::Fetch { ref thread, .. }
            | Cmd::TermClose { ref thread, .. } => {
                let thread = thread.clone();
                forward(&threads, &thread, ThreadCmd::Ext(cmd), &emit)
            }
            Cmd::Close { thread } => {
                threads.remove(&thread);
            }
            // the task asks the proxy to forget the session and ends; a thread that is not connected has nothing to ask
            Cmd::Forget { thread } => {
                if let Some(t) = threads.remove(&thread) {
                    let _ = t.send(ThreadCmd::Forget);
                }
            }
            Cmd::ListAgents { key, link } => {
                let emit = emit.clone();
                tokio::spawn(async move {
                    let result = list_agents(&link).await;
                    emit.out(Out::Agents { key, result });
                });
            }
            Cmd::Stats { host, link } => {
                let emit = emit.clone();
                tokio::spawn(async move {
                    let result = v9_core::transport::fetch_stats(&link).await.map(|v| {
                        v["samples"]
                            .as_array()
                            .map(|a| {
                                a.iter()
                                    .filter_map(|s| {
                                        let n = s.as_array()?;
                                        let at = |i: usize| n.get(i).and_then(Value::as_u64);
                                        Some([at(0)?, at(1)?, at(2)?, at(3)?, at(4)?])
                                    })
                                    .collect()
                            })
                            .unwrap_or_default()
                    });
                    emit.out(Out::Stats { host, result });
                });
            }
            Cmd::RedeemUsage { ref thread, ref claim } => {
                let key = claim.key.clone();
                if threads.get(thread).is_none_or(|tx| tx.send(ThreadCmd::Ext(cmd)).is_err()) {
                    emit.out(Out::UsageRedeemed { key, result: Err(v9_core::quota::UNCONFIRMED) });
                }
            }
            Cmd::Probe { connection, link } => {
                let emit = emit.clone();
                tokio::spawn(async move {
                    let result = probe(&link).await;
                    emit.out(Out::Probe { connection, result });
                });
            }
        }
    }
}

fn forward(threads: &HashMap<String, tmpsc::UnboundedSender<ThreadCmd>>, thread: &str, cmd: ThreadCmd, emit: &Emit) {
    if threads.get(thread).is_none_or(|t| t.send(cmd).is_err()) {
        emit.event(Event::Done { thread: thread.into(), result: Err("Not connected.".into()) });
    }
}
