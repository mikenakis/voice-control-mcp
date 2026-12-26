//! [Claude] The Durable Object Relay: it holds one hibernatable WebSocket per machine and forwards each tool call to
//! [Claude] the machine it is for.
//! [Claude] The Worker reaches it through `fetch` on its stub, at three internal paths:
//! [Claude]   /status   what /health tells about the machines
//! [Claude]   /call     runs an action, POST {"name", "args"}, answers a ToolResult
//! [Claude]   anything else: the WebSocket of a daemon, which /agent has already checked, headers included

use crate::interop::{self, to_js};
use crate::relay::{
    CALL_TIMEOUT_MS, KEPT_OUTCOME_PREFIX, KeptOutcome, MACHINES_KEY, Machines, RESTART_POLL_MS, SeenMachine,
    kept_outcome_key, last_machine_key, machine_late, machines_from, name_of, offline, questions_first, settle_wait,
    status, untold, wait_timeout_ms, with_progress_updates,
};
use crate::routing::{WaitingReply, agent_of, join_waiting, route_of};
use crate::worker::configure;
use futures_channel::oneshot;
use futures_util::future::{Either, join_all, select};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;
use voice_control_shared::protocol::{
    AgentToServer, CONTINUES_PARAMETER, MAX_WAIT_SECONDS, OF_CHAT_PARAMETER, OPEN_QUESTION_ACTION, Outcome,
    RESTART_CLOSE_CODE, RESTART_HOLD_SECONDS, ServerToAgent, TAKE_OUTCOME_ACTION, ToolResult, WAIT_ACTION,
    WAIT_SECONDS_PARAMETER,
};
use voice_control_shared::{Config, capital, js};
use worker::{
    Delay, DurableObject, Env, ListOptions, Request, Response, Result, State, WebSocket, WebSocketIncomingMessage,
    WebSocketPair, durable_object,
};

/// [Claude] Represents a call of /call: the action and its parameters, already checked by the Worker.
#[derive(Deserialize)]
struct Call {
    name: String,
    #[serde(default)]
    args: Map<String, Value>,
}

/// [Claude] Represents the chat for which the outcome that a wait tells is kept when nobody takes the answer of the
/// [Claude] wait any more: the id of the chat, and the name of the machine.
#[derive(Clone)]
struct KeepFor {
    chat_id: String,
    machine_name: String,
}

/// [Claude] Represents a call sent to a machine and not answered yet: where its answer goes, and, for a wait, the chat
/// [Claude] for which the outcome is kept if nobody takes that answer any more.
struct Pending {
    sender: oneshot::Sender<ToolResult>,
    keep_for: Option<KeepFor>,
}

#[durable_object(websocket)]
pub struct Relay {
    state: State,
    env: Env,
    /// [Claude] The calls sent to a machine and not answered yet, by call id.
    pending: RefCell<HashMap<String, Pending>>,
}

impl DurableObject for Relay {
    fn new(state: State, env: Env) -> Self {
        // Answers the daemon's keep-alive without waking the object.
        match worker::worker_sys::WebSocketRequestResponsePair::new("ping", "pong") {
            Ok(pair) => state.set_websocket_auto_response(&pair),
            Err(error) => interop::log(&format!("The ping auto-response could not be set: {error:?}")),
        }
        Relay {
            state,
            env,
            pending: RefCell::new(HashMap::new()),
        }
    }

    async fn fetch(&self, mut req: Request) -> Result<Response> {
        match req.path().as_str() {
            "/status" => {
                let machines = self.machines().await?;
                Response::from_json(&status(&machines, &self.online()))
            }
            "/call" => {
                let call: Call = req.json().await?;
                let result = self.call_tool(&call.name, call.args).await?;
                Response::from_json(&result)
            }
            _ => self.accept(&req).await,
        }
    }

    async fn websocket_message(&self, ws: WebSocket, message: WebSocketIncomingMessage) -> Result<()> {
        let text = match message {
            WebSocketIncomingMessage::String(text) => text,
            WebSocketIncomingMessage::Binary(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
        };
        let Ok(message) = serde_json::from_str::<AgentToServer>(&text) else {
            return Ok(());
        };
        match message {
            AgentToServer::Result {
                id,
                text,
                is_error,
                heard,
                follows,
            } => {
                let pending = self.pending.borrow_mut().remove(&id);
                if let Some(pending) = pending {
                    let result = ToolResult {
                        text,
                        is_error,
                        heard,
                        follows,
                    };
                    // [Claude] Keep for its chat an outcome that a wait told after nobody took its answer any more
                    // [Claude] (it timed out, or its caller went away), because the daemon counts it as told, and
                    // [Claude] it would be lost otherwise; drop the result of any other call that nobody waits for
                    // [Claude] any more.
                    if let (Err(result), Some(keep_for)) = (pending.sender.send(result), pending.keep_for) {
                        self.keep_untaken(&keep_for, result).await?;
                    }
                }
            }
            AgentToServer::Hello { .. } => {
                if let Some(machine) = self.machine_of(&ws) {
                    self.seen(&machine, false).await?;
                }
            }
        }
        Ok(())
    }

    async fn websocket_close(&self, ws: WebSocket, code: usize, _reason: String, _was_clean: bool) -> Result<()> {
        if let Some(machine) = self.machine_of(&ws) {
            self.seen(&machine, code == usize::from(RESTART_CLOSE_CODE)).await?;
        }
        // [Claude] Ignore the error of a socket that is already closed, or of a code that may not be sent.
        let _ = ws.close(u16::try_from(code).ok(), Some("closed"));
        Ok(())
    }
}

impl Relay {
    fn config(&self) -> Result<Rc<Config>> {
        configure(self.env.as_ref()).map_err(worker::Error::from)
    }

    async fn machines(&self) -> Result<Machines> {
        let stored: Option<Value> = self.state.storage().get(MACHINES_KEY).await?;
        Ok(stored.map(machines_from).unwrap_or_default())
    }

    async fn save_machines(&self, machines: &Machines) -> Result<()> {
        self.state.storage().put_raw(MACHINES_KEY, to_js(machines)).await
    }

    /// [Claude] Records that `machine` was seen connected just now, and whether its daemon is exiting for a restart.
    async fn seen(&self, machine: &str, restarting: bool) -> Result<()> {
        let mut machines = self.machines().await?;
        let Some(seen) = machines.get_mut(machine) else {
            return Ok(());
        };
        seen.last_seen = interop::now();
        if restarting {
            seen.restarting_at = Some(interop::now());
        }
        self.save_machines(&machines).await
    }

    /// [Claude] Returns the newest open socket of `machine`.
    fn agent(&self, machine: &str) -> Option<WebSocket> {
        self.state.get_websockets_with_tag(machine).into_iter().rfind(is_open)
    }

    /// [Claude] Returns the machine of a socket, from the tag it was accepted with.
    fn machine_of(&self, ws: &WebSocket) -> Option<String> {
        self.state.get_tags(ws).into_iter().next()
    }

    /// [Claude] Returns the machines that have an open socket.
    fn online(&self) -> Vec<String> {
        let mut online: Vec<String> = Vec::new();
        for machine in self
            .state
            .get_websockets()
            .iter()
            .filter(|ws| is_open(ws))
            .filter_map(|ws| self.machine_of(ws))
        {
            if !online.contains(&machine) {
                online.push(machine);
            }
        }
        online
    }

    /// [Claude] Accepts the connection of a daemon, which /agent has already checked, headers included.
    async fn accept(&self, req: &Request) -> Result<Response> {
        let agent = match agent_of(|name| req.headers().get(name).ok().flatten()) {
            Ok(agent) => agent,
            Err(error) => return Response::error(error, 400),
        };
        let mut machines = self.machines().await?;
        // [Claude] Replace the old connection of the same machine with the new one, so that a restarted daemon is never
        // [Claude] locked out by its own stale connection; the other machines keep their own.
        for old in self.state.get_websockets_with_tag(&agent.machine) {
            let _ = old.close(Some(1012), Some("replaced"));
        }
        let pair = WebSocketPair::new()?;
        self.state.accept_websocket_with_tags(&pair.server, &[&agent.machine]);
        let machine = agent.machine.clone();
        machines.insert(
            machine,
            SeenMachine {
                known: agent,
                last_seen: interop::now(),
                restarting_at: None,
            },
        );
        self.save_machines(&machines).await?;
        Response::from_websocket(pair.client)
    }

    async fn call_tool(&self, name: &str, args: Map<String, Value>) -> Result<ToolResult> {
        if name == WAIT_ACTION {
            return self.wait(args).await;
        }
        let chat_id = js::text(args.get("chat_id"));
        // [Claude] Take the outcomes of the work of the chat before the call, so that the outcome of the work that a
        // [Claude] message replaces is told first.
        let outcomes = self.take_outcomes(&chat_id).await?;
        let result = if name == "anything_waiting" {
            self.anything_waiting(&args).await?
        } else {
            let config = self.config()?;
            let last_key = last_machine_key(&chat_id);
            let last_machine: Option<String> = self.state.storage().get(&last_key).await?;
            let machine = route_of(&config, name, &args, last_machine.as_deref());
            let questions = if name == "send_to_claude_code" {
                self.open_questions(&chat_id, &machine, &args).await?
            } else {
                Vec::new()
            };
            if questions.is_empty() {
                // [Claude] Leave out the machine, because the daemon has no use for it.
                let mut forwarded = args;
                forwarded.remove("machine");
                let result = self.call_on(&machine, name, forwarded).await?;
                if name == "send_to_claude_code" && !result.is_error {
                    self.state.storage().put(&last_key, &machine).await?;
                }
                result
            } else {
                questions_first(&questions)
            }
        };
        self.forget_heard(&chat_id, &result.heard).await?;
        Ok(with_progress_updates(&untold(&outcomes, &result.heard), result))
    }

    /// [Claude] Runs a call of the tool `wait`: the machine waits for the work of the chat and answers with its
    /// [Claude] outcome, or with "Nothing yet".
    /// [Claude] Only the outcomes of that machine are told with it, so that each machine has its own wait; the outcome
    /// [Claude] kept for the chat from another machine stays kept.
    /// [Claude] An outcome of that machine kept for the chat before the wait makes the machine answer at once, so that
    /// [Claude] it is not held back for the length of a wait.
    async fn wait(&self, args: Map<String, Value>) -> Result<ToolResult> {
        let chat_id = js::text(args.get("chat_id"));
        let config = self.config()?;
        let last_machine: Option<String> = self.state.storage().get(&last_machine_key(&chat_id)).await?;
        let machine = route_of(&config, WAIT_ACTION, &args, last_machine.as_deref());
        let t0 = interop::now();
        // [Claude] Hold the call while the daemon restarts before the wait starts, and shorten the wait by the hold, so
        // [Claude] that the whole call still answers before the Worker gives up on it (HARD_TIMEOUT_MS).
        if self.agent_after_restart(&machine).await?.is_none() {
            return self.offline(&machine).await;
        }
        let before = self.take_kept_from(&chat_id, &machine).await?;
        let held = ((interop::now() - t0) / 1000.0).ceil() as u64;
        let seconds = if before.is_some() {
            0
        } else {
            MAX_WAIT_SECONDS.saturating_sub(held)
        };
        let mut forwarded = args;
        forwarded.remove("machine");
        forwarded.insert(WAIT_SECONDS_PARAMETER.to_string(), json!(seconds));
        let keep_for = KeepFor {
            chat_id: chat_id.clone(),
            machine_name: name_of(&self.machines().await?, &machine),
        };
        let result = self
            .call_on_for(
                &machine,
                WAIT_ACTION,
                forwarded,
                wait_timeout_ms(seconds),
                Some(keep_for),
            )
            .await?;
        let after = self.take_kept_from(&chat_id, &machine).await?;
        let outcomes: Vec<KeptOutcome> = before.into_iter().chain(after).collect();
        let result = settle_wait(result, &outcomes);
        self.forget_heard(&chat_id, &result.heard).await?;
        Ok(with_progress_updates(&untold(&outcomes, &result.heard), result))
    }

    /// [Claude] Takes the outcome kept for the chat `chat_id` if it comes from `machine`, and returns it unless it has
    /// [Claude] expired.
    async fn take_kept_from(&self, chat_id: &str, machine: &str) -> Result<Option<KeptOutcome>> {
        let Some(kept) = self.kept_outcome(chat_id).await?.filter(|k| k.is_from(machine)) else {
            return Ok(None);
        };
        self.state.storage().delete(&kept_outcome_key(chat_id)).await?;
        Ok((!kept.expired(interop::now())).then_some(kept))
    }

    /// [Claude] Keeps for the chat of `keep_for` the outcome that the reply `result` of a wait told, when nobody took
    /// [Claude] that reply.
    async fn keep_untaken(&self, keep_for: &KeepFor, result: ToolResult) -> Result<()> {
        let Some(key) = result.heard.last() else {
            return Ok(());
        };
        let kept = KeptOutcome {
            key: key.clone(),
            machine_name: keep_for.machine_name.clone(),
            text: result.text,
            at: interop::now(),
        };
        self.state
            .storage()
            .put_raw(&kept_outcome_key(&keep_for.chat_id), to_js(&kept))
            .await
    }

    /// [Claude] Returns the outcome kept for the chat `chat_id`, if any, leaving out an entry that is not an outcome, so
    /// [Claude] that an entry written by another version never stops a call.
    async fn kept_outcome(&self, chat_id: &str) -> Result<Option<KeptOutcome>> {
        let stored: Option<Value> = self.state.storage().get(&kept_outcome_key(chat_id)).await?;
        Ok(stored.and_then(|v| serde_json::from_value(v).ok()))
    }

    /// [Claude] Returns the outcomes to tell the chat `chat_id` before the reply to its call, oldest first: the outcome
    /// [Claude] kept for it, then those that the connected machines hand over now for it.
    /// [Claude] Every machine hands over the outcome of its current work whichever chat that work belongs to, so that
    /// [Claude] the outcome stays with its chat even when another chat sends the machine new work; the outcome of the
    /// [Claude] work of another chat is kept for that chat, replacing what was kept for it before.
    /// [Claude] A machine that answers with an error, or not in time, hands over nothing, because an outcome must never
    /// [Claude] stop the call that it comes with; its daemon keeps the outcome for the next call.
    async fn take_outcomes(&self, chat_id: &str) -> Result<Vec<KeptOutcome>> {
        let now = interop::now();
        let storage = self.state.storage();
        let mut outcomes = Vec::new();
        if let Some(kept) = self.kept_outcome(chat_id).await? {
            storage.delete(&kept_outcome_key(chat_id)).await?;
            if !kept.expired(now) {
                outcomes.push(kept);
            }
        }
        let online = self.online();
        let taken = join_all(
            online
                .iter()
                .map(async |machine| (machine, self.call_on(machine, TAKE_OUTCOME_ACTION, Map::new()).await)),
        )
        .await;
        let machines = self.machines().await?;
        let mut kept_for_others = false;
        for (machine, reply) in taken {
            let Ok(reply) = reply else { continue };
            if reply.is_error {
                continue;
            }
            let Ok(outcome) = serde_json::from_str::<Outcome>(&reply.text) else {
                continue;
            };
            let kept = KeptOutcome {
                key: outcome.key,
                machine_name: name_of(&machines, machine),
                text: outcome.text,
                at: now,
            };
            if outcome.chat_id == chat_id {
                outcomes.push(kept);
            } else {
                storage
                    .put_raw(&kept_outcome_key(&outcome.chat_id), to_js(&kept))
                    .await?;
                kept_for_others = true;
            }
        }
        if kept_for_others {
            self.forget_expired_outcomes(now).await?;
        }
        Ok(outcomes)
    }

    /// [Claude] Deletes the outcome kept for the chat `chat_id` if a reply to that chat has told it (`heard`), because
    /// [Claude] another call may have kept it for the chat while the reply was on its way.
    async fn forget_heard(&self, chat_id: &str, heard: &[String]) -> Result<()> {
        if heard.is_empty() {
            return Ok(());
        }
        if self
            .kept_outcome(chat_id)
            .await?
            .is_some_and(|k| heard.contains(&k.key))
        {
            self.state.storage().delete(&kept_outcome_key(chat_id)).await?;
        }
        Ok(())
    }

    /// [Claude] Deletes every kept outcome that is too old to tell at the time `now`, so that the outcomes of chats that
    /// [Claude] never call again do not pile up.
    async fn forget_expired_outcomes(&self, now: f64) -> Result<()> {
        let storage = self.state.storage();
        let entries = storage
            .list_with_options(ListOptions::new().prefix(KEPT_OUTCOME_PREFIX))
            .await?;
        let mut expired: Vec<String> = Vec::new();
        entries.for_each(&mut |value, key| {
            let stale = interop::from_js::<KeptOutcome>(value).map_or(true, |k| k.expired(now));
            if let (true, Some(key)) = (stale, key.as_string()) {
                expired.push(key);
            }
        });
        if !expired.is_empty() {
            storage.delete_multiple(expired).await?;
        }
        Ok(())
    }

    /// [Claude] Returns the questions of the chat `chat_id` that the connected machines wait on, and that the chat has
    /// [Claude] neither answered, nor dropped, nor said that it asked the user about, each with the name of its machine.
    /// [Claude] A message for `machine` (`args`) that goes on with the work there answers the question of that machine
    /// [Claude] itself, so that question is left out.
    /// [Claude] A machine that answers with an error, or not in time, has no question here, because its daemon may not
    /// [Claude] know OPEN_QUESTION_ACTION yet, and a check must never stop work that it cannot judge.
    async fn open_questions(
        &self,
        chat_id: &str,
        machine: &str,
        args: &Map<String, Value>,
    ) -> Result<Vec<(String, Outcome)>> {
        let continues = args.get("new_work") != Some(&Value::Bool(true))
            && args.get("take_over") != Some(&Value::Bool(true))
            && js::text(args.get("folder")).trim().is_empty();
        let online = self.online();
        let replies = join_all(online.iter().map(async |m| {
            let mut asked = Map::new();
            asked.insert(OF_CHAT_PARAMETER.to_string(), json!(chat_id));
            asked.insert(CONTINUES_PARAMETER.to_string(), json!(continues && m == machine));
            (m, self.call_on(m, OPEN_QUESTION_ACTION, asked).await)
        }))
        .await;
        let machines = self.machines().await?;
        let mut questions = Vec::new();
        for (m, reply) in replies {
            let Ok(reply) = reply else { continue };
            if reply.is_error {
                continue;
            }
            if let Ok(question) = serde_json::from_str::<Outcome>(&reply.text) {
                questions.push((name_of(&machines, m), question));
            }
        }
        Ok(questions)
    }

    async fn anything_waiting(&self, args: &Map<String, Value>) -> Result<ToolResult> {
        let config = self.config()?;
        let online = self.online();
        let main = &config.default_machine;
        if online.is_empty() {
            return self.offline(main).await;
        }
        let replies = join_all(online.iter().map(async |machine| -> Result<WaitingReply> {
            let name = name_of(&self.machines().await?, machine);
            let result = self.call_on(machine, "anything_waiting", args.clone()).await?;
            Ok(WaitingReply {
                machine: machine.clone(),
                name,
                result,
            })
        }))
        .await
        .into_iter()
        .collect::<Result<Vec<_>>>()?;
        let default_offline = if online.contains(main) {
            None
        } else {
            Some(self.offline(main).await?)
        };
        Ok(join_waiting(&config, replies, default_offline))
    }

    /// [Claude] Returns the open socket of `machine`, waiting for its daemon to connect again while it restarts (up to
    /// [Claude] RESTART_HOLD_SECONDS after it exited), so that a call made during a restart is held instead of refused.
    async fn agent_after_restart(&self, machine: &str) -> Result<Option<WebSocket>> {
        let restarting_at = self
            .machines()
            .await?
            .get(machine)
            .and_then(|m| m.restarting_at)
            .unwrap_or(0.0);
        let until = restarting_at + (RESTART_HOLD_SECONDS * 1000) as f64;
        let mut ws = self.agent(machine);
        while ws.is_none() && interop::now() < until {
            Delay::from(Duration::from_millis(RESTART_POLL_MS)).await;
            ws = self.agent(machine);
        }
        Ok(ws)
    }

    async fn call_on(&self, machine: &str, name: &str, args: Map<String, Value>) -> Result<ToolResult> {
        self.call_on_for(machine, name, args, CALL_TIMEOUT_MS, None).await
    }

    /// [Claude] Runs the action `name` on `machine`, waiting up to `timeout_ms` for its answer.
    /// [Claude] With `keep_for`, a call that times out stays pending, so that the outcome in its late answer is kept
    /// [Claude] for that chat (see `keep_untaken`).
    async fn call_on_for(
        &self,
        machine: &str,
        name: &str,
        args: Map<String, Value>,
        timeout_ms: u64,
        keep_for: Option<KeepFor>,
    ) -> Result<ToolResult> {
        let Some(ws) = self.agent_after_restart(machine).await? else {
            return self.offline(machine).await;
        };
        let spoken = capital(&name_of(&self.machines().await?, machine));
        let id = interop::random_uuid();
        let (sender, receiver) = oneshot::channel();
        let keeps = keep_for.is_some();
        self.pending
            .borrow_mut()
            .insert(id.clone(), Pending { sender, keep_for });
        let call = ServerToAgent::Call {
            id: id.clone(),
            tool: name.to_string(),
            args,
        };
        let sent = serde_json::to_string(&call)
            .map_err(worker::Error::from)
            .and_then(|text| ws.send_with_str(text));
        if sent.is_err() {
            self.pending.borrow_mut().remove(&id);
            return self.offline(machine).await;
        }
        let timeout = Delay::from(Duration::from_millis(timeout_ms));
        match select(receiver, timeout).await {
            Either::Left((Ok(result), _)) => Ok(result),
            _ => {
                if !keeps {
                    self.pending.borrow_mut().remove(&id);
                }
                Ok(machine_late(&spoken))
            }
        }
    }

    async fn offline(&self, machine: &str) -> Result<ToolResult> {
        let config = self.config()?;
        Ok(offline(&config, &self.machines().await?, machine, interop::now()))
    }
}

fn is_open(ws: &WebSocket) -> bool {
    let socket: &web_sys::WebSocket = ws.as_ref();
    socket.ready_state() == web_sys::WebSocket::OPEN
}
