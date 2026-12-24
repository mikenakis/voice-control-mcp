//! [Claude] The Durable Object Relay: it holds one hibernatable WebSocket per machine and forwards each tool call to
//! [Claude] the machine it is for.
//! [Claude] The Worker reaches it through `fetch` on its stub, at three internal paths:
//! [Claude]   /status   what /health tells about the machines
//! [Claude]   /call     runs an action, POST {"name", "args"}, answers a ToolResult
//! [Claude]   anything else: the WebSocket of a daemon, which /agent has already checked, headers included

use crate::interop::{self, to_js};
use crate::relay::{
    CALL_TIMEOUT_MS, MACHINES_KEY, Machines, RESTART_POLL_MS, SeenMachine, last_machine_key, machine_late,
    machines_from, name_of, offline, status, with_progress_updates,
};
use crate::routing::{WaitingReply, agent_of, join_waiting, route_of};
use crate::worker::configure;
use futures_channel::oneshot;
use futures_util::future::{Either, join_all, select};
use serde::Deserialize;
use serde_json::{Map, Value};
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::time::Duration;
use voice_control_shared::protocol::{
    AgentToServer, PROGRESS_UPDATES_ACTION, RESTART_CLOSE_CODE, RESTART_HOLD_SECONDS, ServerToAgent, ToolResult,
};
use voice_control_shared::{Config, capital, js};
use worker::{
    Delay, DurableObject, Env, Request, Response, Result, State, WebSocket, WebSocketIncomingMessage, WebSocketPair,
    durable_object,
};

/// [Claude] Represents a call of /call: the action and its parameters, already checked by the Worker.
#[derive(Deserialize)]
struct Call {
    name: String,
    #[serde(default)]
    args: Map<String, Value>,
}

#[durable_object(websocket)]
pub struct Relay {
    state: State,
    env: Env,
    /// [Claude] The calls sent to a machine and not answered yet, by call id.
    pending: RefCell<HashMap<String, oneshot::Sender<ToolResult>>>,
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
            AgentToServer::Result { id, text, is_error } => {
                let sender = self.pending.borrow_mut().remove(&id);
                if let Some(sender) = sender {
                    // [Claude] Ignore a call that timed out in the meantime: nobody waits for its result any more.
                    let _ = sender.send(ToolResult { text, is_error });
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
        // [Claude] Tell anything_waiting without progress updates, because it tells the outcomes of every machine
        // [Claude] itself.
        if name == "anything_waiting" {
            return self.anything_waiting(&args).await;
        }
        let config = self.config()?;
        let chat_id = js::text(args.get("chat_id"));
        let last_key = last_machine_key(&chat_id);
        let last_machine: Option<String> = self.state.storage().get(&last_key).await?;
        let machine = route_of(&config, name, &args, last_machine.as_deref());
        // [Claude] Take the progress update of the machine that the call is for, and of no other machine, because a chat
        // [Claude] must hear only of the machine that it asks about; the daemon gives it only to the chat that the work
        // [Claude] belongs to.
        // [Claude] Take it before the call, so that the outcome of the work that a message replaces is told first; but
        // [Claude] not for get_status, because get_status tells that outcome itself.
        let updates = if name == "get_status" {
            Vec::new()
        } else {
            self.take_progress_update(&machine, &args).await?
        };
        // [Claude] Leave out the machine, because the daemon has no use for it.
        let mut forwarded = args;
        forwarded.remove("machine");
        let result = self.call_on(&machine, name, forwarded).await?;
        if name == "send_to_claude_code" && !result.is_error {
            self.state.storage().put(&last_key, &machine).await?;
        }
        Ok(with_progress_updates(&updates, result))
    }

    /// [Claude] Returns the progress update of `machine`, if it is connected and has one, with the name of the machine,
    /// [Claude] and leaves it to the daemon to count its progress update as told.
    /// [Claude] An error is taken as no progress update, because a daemon of an earlier version knows no progress
    /// [Claude] updates, and a progress update must never stop the call that it comes with.
    async fn take_progress_update(&self, machine: &str, args: &Map<String, Value>) -> Result<Vec<(String, String)>> {
        if !self.online().iter().any(|m| m == machine) {
            return Ok(Vec::new());
        }
        let chat: Map<String, Value> = args
            .iter()
            .filter(|(k, _)| *k == "chat_id" || *k == "chat_name")
            .map(|(k, v)| (k.clone(), v.clone()))
            .collect();
        let reply = self.call_on(machine, PROGRESS_UPDATES_ACTION, chat).await;
        Ok(match reply {
            Ok(r) if !r.is_error && !r.text.is_empty() => vec![(name_of(&self.machines().await?, machine), r.text)],
            _ => Vec::new(),
        })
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
        let Some(ws) = self.agent_after_restart(machine).await? else {
            return self.offline(machine).await;
        };
        let spoken = capital(&name_of(&self.machines().await?, machine));
        let id = interop::random_uuid();
        let (sender, receiver) = oneshot::channel();
        self.pending.borrow_mut().insert(id.clone(), sender);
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
        let timeout = Delay::from(Duration::from_millis(CALL_TIMEOUT_MS));
        match select(receiver, timeout).await {
            Either::Left((Ok(result), _)) => Ok(result),
            _ => {
                self.pending.borrow_mut().remove(&id);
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
