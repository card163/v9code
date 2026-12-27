//! One thread's task: it opens the session, then serves it until the connection goes or the
//! thread is closed, passing what the agent sends to the window and what the user asks to the agent.

use super::*;

/// What a thread's task works with once its session is open.
struct ThreadTask {
    thread: String,
    cwd: String,
    session: String,
    /// The project folder on this computer, when the thread has one.
    root: Option<std::path::PathBuf>,
    client: AcpClient,
    emit: Emit,
    /// A turn's result goes through here, not straight to the window, so that every update the
    /// agent sent before it is delivered first.
    done_tx: tmpsc::UnboundedSender<(Result<String, String>, Option<String>)>,
    /// The side session for titles and suggestions: its id once made, and the text it streamed.
    side: Arc<tokio::sync::Mutex<Option<String>>>,
    side_text: Arc<std::sync::Mutex<HashMap<String, String>>>,
    comp: Arc<CompSide>,
    /// The thread's own shells: they outlive this session, so a switch of agent keeps the user's terminals.
    shells: Arc<Shells>,
    agent_http: Arc<crate::agenthttp::AgentHttp>,
    agent_terms: Arc<AgentTerms>,
    agent_term: Arc<crate::agentterm::AgentTerm>,
    /// Permission requests waiting for the user: the request's id as the window knows it, and as the agent sent it.
    asking: HashMap<String, Value>,
    /// The agent this thread talks to, as its connection names it: which skills it may be given.
    agent: Option<String>,
    /// The usage extension the proxy answers for this agent: how a free reset is redeemed.
    usage_method: Option<&'static str>,
}

pub(super) async fn run_thread(thread: String, link: ProxyLink, cwd: String, first: Option<(String, Vec<acp::Image>)>, resume: Option<String>, mut cmds: tmpsc::UnboundedReceiver<ThreadCmd>, emit: Emit) {
    let root = local::workspace(&cwd);
    let agent = link.agent.clone();
    // an open that hangs (a dead route, a proxy that never answers) must fail, or reconnecting stalls on it
    let (status, mut recovery) = tmpsc::unbounded_channel();
    let opened = tokio::time::timeout(Duration::from_secs(60), open_session(&link, &cwd, resume.as_deref(), root.is_some(), status))
        .await
        .unwrap_or_else(|_| Err("timed out connecting to the agent".to_string()));
    let (client, mut incoming, session, restored, choices, images, plugins, usage_caps) = match opened {
        Ok(v) => v,
        Err(error) => return emit.event(Event::OpenFailed { thread, error }),
    };
    emit.event(Event::Opened { thread: thread.clone(), session: session.clone(), restored });
    let heal = restored != Some(false);
    emit.event(Event::TakesImages { thread: thread.clone(), yes: images });
    emit.event(Event::Plugins { thread: thread.clone(), list: plugins });
    // An empty list also completes initialization and clears stale choices after reconnect.
    emit.event(Event::Choices { thread: thread.clone(), choices });
    let (done_tx, mut done_rx) = tmpsc::unbounded_channel::<(Result<String, String>, Option<String>)>();
    let side: Arc<tokio::sync::Mutex<Option<String>>> = Arc::new(tokio::sync::Mutex::new(None));
    let side_text: Arc<std::sync::Mutex<HashMap<String, String>>> = Arc::default();
    let comp = Arc::new(CompSide::default());
    let shells = local::shells_for(&thread);
    shells.close_hidden();
    let agent_http = Arc::new(crate::agenthttp::AgentHttp::new(thread.clone(), emit.clone()));
    let agent_terms = Arc::new(AgentTerms::default());
    let agent_term = Arc::new(crate::agentterm::AgentTerm::new(shells.clone(), thread.clone(), root.clone(), emit.clone()));
    let mut task = ThreadTask { thread, cwd, session, root, client, emit, done_tx, side, side_text, comp, shells, agent_http, agent_terms, agent_term, asking: HashMap::new(), agent, usage_method: usage_caps.method };
    if let Some((text, images)) = first {
        task.prompt(text, images, None);
    }

    let polling = usage::poll(task.thread.clone(), link, task.client.clone(), task.emit.clone(), usage_caps);
    tokio::pin!(polling);
    loop {
        tokio::select! {
            _ = &mut polling => break,
            Some(active) = recovery.recv() => task.emit.out(Out::Recovering { thread: task.thread.clone(), active }),
            cmd = cmds.recv() => match cmd {
                None => break,
                Some(ThreadCmd::Forget) => {
                    let ask = task.client.request("v9/forget_session", json!({"sessionId": task.session}));
                    let _ = tokio::time::timeout(Duration::from_secs(5), ask).await;
                    break;
                }
                Some(cmd) => task.on_command(cmd),
            },
            ev = incoming.recv() => {
                if !task.on_incoming(ev) {
                    break;
                }
            }
            Some((result, before)) = done_rx.recv() => {
                while let Ok(ev) = incoming.try_recv() {
                    if !task.on_incoming(Some(ev)) {
                        return;
                    }
                }
                // the agent does not know this session any more (it was restarted, or its record is gone): a thread
                // that opened a new session just now would only loop, so only an older one is opened again, which
                // takes the session up again or, failing that, starts a new one and runs the turn there
                if heal && matches!(&result, Err(e) if session_lost(e)) {
                    task.emit.event(Event::Closed { thread: task.thread.clone() });
                    return;
                }
                task.finish_turn(result, before).await;
            }
        }
    }
}

/// An agent's answer to a request for a session it holds nothing of: "Resource not found" (-32002).
pub(super) fn session_lost(error: &str) -> bool {
    error.ends_with("(code -32002)")
}

async fn switch_model(client: &AcpClient, session: &str, via: &acp::Via, value: &str, emit: &Emit, thread: &str) -> Result<(), String> {
    let kind = acp::ChoiceKind::Model;
    let (method, params) = acp::set_choice_request(session, kind, via, value);
    let answer = client.request(method, params).await.map_err(|e| format!("Could not switch to {value}: {}", e.message))?;
    let choices = acp::parse_choices(&answer);
    if choices.is_empty() {
        emit.event(Event::ChoiceSet { thread: thread.into(), kind, value: value.into() });
    } else {
        let applied = choices.get(kind).is_some_and(|c| c.current == value);
        emit.event(Event::Choices { thread: thread.into(), choices });
        if !applied {
            return Err(format!("The agent did not select model {value}."));
        }
    }
    Ok(())
}

impl ThreadTask {
    /// Starts a turn: a checkpoint of the project first, so what the agent changes can be seen
    /// and undone; the turn's result goes to `done_tx`.
    fn prompt(&self, text: String, images: Vec<acp::Image>, model: Option<(acp::Via, String, String)>) {
        let (client, done_tx, session, root, emit, thread) = (self.client.clone(), self.done_tx.clone(), self.session.clone(), self.root.clone(), self.emit.clone(), self.thread.clone());
        tokio::spawn(async move {
            // a checkpoint of the project before every prompt, so what the agent changes can be seen and undone
            let mut before = None;
            if let Some(root) = &root {
                if let Ok(checkpoint) = git::create(root, &session, &format!("Before: {}", attachments::strip(&text))).await {
                    before = Some(checkpoint.id.clone());
                    emit.event(Event::CheckpointCreated { thread: thread.clone(), checkpoint: checkpoint_row(&checkpoint) });
                }
            }
            let text = match attachments::resolve(&client, text).await {
                Ok(text) => text,
                Err(e) => { let _ = done_tx.send((Err(e), before)); return; }
            };
            // A bot overrides the session model for this turn only.
            if let Some((via, value, _)) = &model {
                if let Err(error) = switch_model(&client, &session, via, value, &emit, &thread).await {
                    let _ = done_tx.send((Err(error), before));
                    return;
                }
            }
            let result = client
                .request("session/prompt", acp::prompt_params_with(&session, &text, &images))
                .await
                .map(|r| r["stopReason"].as_str().unwrap_or("end_turn").to_string())
                .map_err(|e| e.to_string());
            if let Some((via, _, previous)) = model {
                if let Err(error) = switch_model(&client, &session, &via, &previous, &emit, &thread).await {
                    emit.event(Event::ChoiceFailed { thread, error });
                }
            }
            let _ = done_tx.send((result, before));
        });
    }

    /// A turn ended: its result, then what it changed, for the review card in the conversation.
    async fn finish_turn(&self, result: Result<String, String>, before: Option<String>) {
        self.emit.event(Event::Done { thread: self.thread.clone(), result });
        // what this turn changed, for the review card in the conversation
        if let (Some(root), Some(checkpoint)) = (&self.root, before) {
            if let Ok(d) = git::diff(root, &checkpoint, None).await {
                let files = d.files.iter().map(|f| FileRow { path: f.path.clone(), status: f.status.clone(), additions: f.additions, deletions: f.deletions }).collect();
                self.emit.event(Event::TurnChanges { thread: self.thread.clone(), checkpoint, files });
            }
        }
    }

    /// What the window asked of this thread.
    fn on_command(&mut self, cmd: ThreadCmd) {
        match cmd {
            ThreadCmd::Forget => {} // handled in the task loop, which ends after it
            ThreadCmd::Prompt(text, images, model) => self.prompt(text, images, model),
            ThreadCmd::Ext(Cmd::RedeemUsage { claim, .. }) => {
                let (client, emit, method) = (self.client.clone(), self.emit.clone(), self.usage_method);
                tokio::spawn(async move {
                    let key = claim.key.clone();
                    emit.out(Out::UsageRedeemed { key, result: usage::redeem(&client, method, &claim).await });
                });
            }
            ThreadCmd::Ext(cmd) => {
                let (client, emit, thread, session, root, shells) = (self.client.clone(), self.emit.clone(), self.thread.clone(), self.session.clone(), self.root.clone(), self.shells.clone());
                tokio::spawn(async move { run_ext(cmd, client, session, thread, root, shells, emit).await });
            }
            ThreadCmd::Assist { user, agent, want_title, notice } => {
                let (client, emit, thread, cwd, side, side_text) = (self.client.clone(), self.emit.clone(), self.thread.clone(), self.cwd.clone(), self.side.clone(), self.side_text.clone());
                tokio::spawn(async move {
                    let prompt = assist_prompt(&user, &agent, want_title);
                    let (title, next) = side_ask(&client, &cwd, &side, &side_text, &prompt).await
                        .map(|reply| parse_assist(&reply)).unwrap_or_default();
                    let title = if want_title { title } else { None };
                    if notice.is_some() || title.is_some() || next.is_some() {
                        emit.event(Event::Assist { thread, title, next, notice });
                    }
                });
            }
            ThreadCmd::Complete { id, name, lang, prefix, suffix } => {
                // the newest ask wins: stop the one still running for the side session
                self.comp.latest.store(id, std::sync::atomic::Ordering::SeqCst);
                if let Some(old) = self.comp.current.lock().unwrap().clone() {
                    self.client.notify("session/cancel", json!({"sessionId": old}));
                }
                let (client, emit, thread, cwd, comp, side_text) = (self.client.clone(), self.emit.clone(), self.thread.clone(), self.cwd.clone(), self.comp.clone(), self.side_text.clone());
                tokio::spawn(async move {
                    let prompt = completion_prompt(&name, &lang, &prefix, &suffix);
                    if let Some(reply) = comp_ask(&client, &cwd, &comp, &side_text, id, &prompt).await {
                        emit.event(Event::Completion { thread, id, text: clean_completion(&reply, &prefix) });
                    }
                });
            }
            ThreadCmd::Cancel => self.client.notify("session/cancel", json!({"sessionId": self.session})),
            ThreadCmd::Answer(req, option) => {
                if self.agent_term.answer(&req, option.clone()) || self.agent_http.answer(&req, option.clone()) {
                    return;
                }
                if let Some(id) = self.asking.remove(&req) {
                    let outcome = match option {
                        Some(o) => acp::permission_selected(&o),
                        None => acp::permission_cancelled(),
                    };
                    self.client.respond(id, Ok(outcome));
                }
            }
        }
    }

    /// What the agent sent. Returns false when the connection is gone.
    fn on_incoming(&mut self, ev: Option<Incoming>) -> bool {
        match ev {
            None | Some(Incoming::Closed) => {
                self.emit.event(Event::Closed { thread: self.thread.clone() });
                false
            }
            Some(Incoming::Notification { method, params }) => {
                if method == "session/update" {
                    if let Some((from, update)) = acp::parse_update(&params) {
                        if from != self.session {
                            // the side session: only its words matter
                            if let Update::AgentText(t) = update {
                                self.side_text.lock().unwrap().entry(from).or_default().push_str(&t);
                            }
                        } else if !matches!(update, Update::Other(_)) {
                            self.emit.event(Event::Update { thread: self.thread.clone(), update });
                        }
                    }
                }
                true
            }
            Some(Incoming::Request { id, method, params }) => {
                self.on_request(id, method, params);
                true
            }
        }
    }

    /// A request of the agent: a permission to ask the user for, a question for the user, or work
    /// on this computer (the window, web requests, terminals, the browser, files).
    fn on_request(&mut self, id: Value, method: String, params: Value) {
        match (method.as_str(), acp::parse_permission(&params)) {
            // the side session must not use tools; refuse rather than ask the user
            ("session/request_permission", Some(p)) if p.session_id != self.session => self.client.respond(id, Ok(acp::permission_cancelled())),
            ("session/request_permission", Some(p)) => {
                let req = id.to_string();
                self.asking.insert(req.clone(), id);
                let options = p.options.into_iter().map(|o| OptionRow { id: o.id, name: o.name, kind: o.kind }).collect();
                self.emit.event(Event::Permission { thread: self.thread.clone(), req, title: p.tool.title, options });
            }
            _ if method == "v9/ask_user" && self.root.is_some() => {
                let question = params["question"].as_str().unwrap_or_default().trim();
                let options = serde_json::from_value::<Vec<String>>(params["options"].clone()).unwrap_or_default();
                if question.is_empty() || question.chars().count() > 500 || !(2..=10).contains(&options.len())
                    || options.iter().enumerate().any(|(i, s)| s.trim().is_empty() || s.chars().count() > 600
                        || options[..i].iter().any(|other| other.trim() == s.trim())) {
                    self.client.respond(id, Err(RpcError::new(-32602, "Expected a question and 2–10 distinct choices")));
                    return;
                }
                let (reply, answer) = tokio::sync::oneshot::channel();
                self.emit.out(Out::Question { thread: self.thread.clone(), question: question.to_owned(), options, reply });
                let client = self.client.clone();
                tokio::spawn(async move {
                    let result = answer.await.map(|text| json!({"text": text}))
                        .map_err(|_| RpcError::internal("Question dismissed. No option selected."));
                    client.respond(id, result);
                });
            }
            _ if method == "v9/app" => {
                // the window the agent operates
                let (client, emit, thread, id) = (self.client.clone(), self.emit.clone(), self.thread.clone(), id);
                tokio::spawn(async move {
                    let result = crate::appctl::call(&emit, &thread, &params).await;
                    client.respond(id, result);
                });
            }
            _ if method == "v9/cli" => {
                let (client, id) = (self.client.clone(), id);
                tokio::spawn(async move {
                    let result = tokio::task::spawn_blocking(move || {
                        let args: Vec<String> = serde_json::from_value(params["args"].clone()).map_err(|e| e.to_string())?;
                        if args.is_empty() { return Err("args must not be empty".to_string()); }
                        v9_core::cli::dispatch_agent(&args).map(|text| json!({"text":text})).map_err(|e| e.to_string())
                    }).await;
                    client.respond(id, match result { Ok(Ok(v)) => Ok(v), Ok(Err(e)) => Err(RpcError::internal(e)), Err(e) => Err(RpcError::internal(e.to_string())) });
                });
            }
            _ if method == "v9/skill" => {
                // a skill of this computer, asked for by name
                let (client, cwd, agent, id) = (self.client.clone(), self.cwd.clone(), self.agent.clone(), id);
                tokio::spawn(async move {
                    let result = tokio::task::spawn_blocking(move || crate::skills::tool_call(&cwd, agent.as_deref(), &params)).await;
                    client.respond(id, match result {
                        Ok(Ok(v)) => Ok(v),
                        Ok(Err(e)) => Err(RpcError::internal(e)),
                        Err(e) => Err(RpcError::internal(e.to_string())),
                    });
                });
            }
            _ if method == "v9/http" => {
                // web requests made from this computer
                let (client, agent_http, id) = (self.client.clone(), self.agent_http.clone(), id);
                tokio::spawn(async move {
                    let result = agent_http.handle(&params).await;
                    client.respond(id, result);
                });
            }
            _ if method == "v9/terminal" => {
                // the terminal panel the agent reads and types into
                let (client, agent_term, id) = (self.client.clone(), self.agent_term.clone(), id);
                tokio::spawn(async move {
                    let result = agent_term.handle(&params).await;
                    client.respond(id, result);
                });
            }
            _ if method == "v9/spreadsheets" && self.root.is_some() => {
                let (client, root) = (self.client.clone(), self.root.clone().unwrap());
                tokio::spawn(async move {
                    let result = super::spreadsheets::run(params, &root).await.map_err(RpcError::internal);
                    client.respond(id, result);
                });
            }
            #[cfg(windows)]
            _ if matches!(method.as_str(), "v9/documents" | "v9/pdf") && self.root.is_some() => {
                let (client, root) = (self.client.clone(), self.root.clone().unwrap());
                tokio::spawn(async move {
                    let result = super::windows_documents::run(&method[3..], params, &root).await.map_err(RpcError::internal);
                    client.respond(id, result);
                });
            }
            #[cfg(target_os = "macos")]
            _ if matches!(method.as_str(), "v9/documents" | "v9/pdf" | "v9/computer") && self.root.is_some() => {
                let (client, root) = (self.client.clone(), self.root.clone().unwrap());
                tokio::spawn(async move {
                    let result = plugins::run(&method[3..], params, &root).await.map_err(RpcError::internal);
                    client.respond(id, result);
                });
            }
            _ if method == "v9/browser" || method == "v9/simulator" => {
                // the browser and the iOS Simulator the agent drives
                let (client, id) = (self.client.clone(), id);
                tokio::spawn(async move {
                    let result = crate::devices::handle(&method, params).await;
                    client.respond(id, result);
                });
            }
            _ if method.starts_with("fs/") || method.starts_with("terminal/") => {
                // the agent works on the project through the client
                let (client, root, terms, id) = (self.client.clone(), self.root.clone(), self.agent_terms.clone(), id);
                tokio::spawn(async move {
                    let result = match method.as_str() {
                        "fs/read_text_file" => local::read_text(root, params).await,
                        "fs/write_text_file" => local::write_text(root, params).await,
                        _ => terms.handle(&method, &params, root.as_deref()).await,
                    };
                    client.respond(id, result);
                });
            }
            _ => self.client.respond(id, Err(RpcError::method_not_found(&method))),
        }
    }
}
