//! `harnesses.claude.stuck`: when the same shell command keeps failing, the next requests go to a
//! stronger model, then back ([ADR 0036](../../../docs/adr/0036-a-stronger-model-while-a-command-keeps-failing.md)).
//!
//! Claude Code keeps a conversation with Claude on Anthropic's side (a message thread): a request then
//! carries only the new tool results, so the router remembers each command from the reply that asked for
//! it. A thread is tied to one model, so a switch first answers `thread_not_found`, which makes Claude
//! Code send the whole conversation again as a new thread.
//!
//! The state is in memory only. A thread the router does not know (it restarted, or `stuck` was just
//! turned on) is asked for again too, since it may be on the other model, and the failures are counted
//! again from the conversation that comes back.

use super::claims;
use super::classifier::Scheduled;
use super::settings::Stuck;
use axum::http::HeaderMap;
use serde_json::Value;
use std::collections::{HashMap, HashSet};
use std::sync::atomic::AtomicBool;
use std::sync::{Arc, Mutex};

#[derive(Default)]
pub struct Tracker(Mutex<HashMap<String, Session>>);

#[derive(Default)]
struct Session {
    /// Tool call id -> the shell command it ran.
    commands: HashMap<String, String>,
    /// Tool results already counted: a full history repeats them on every request.
    counted: HashSet<String>,
    /// Command -> failures since it last succeeded.
    failures: HashMap<String, usize>,
    /// The command that tripped the rule, and the requests still owed to the stronger model.
    escalated: Option<(String, usize)>,
    /// Reply id -> the model that gave it, which is the model of the thread it continues.
    threads: HashMap<String, String>,
    /// Threads already answered `thread_not_found`, so one that is asked again is let through.
    resent: HashSet<String>,
}

/// Whose failures a request counts in: the session's, and each of its subagents' apart. `None` for a
/// request that is not a turn of the work ([`claims::classed_as_a_turn`]: `auxiliary` ones are titles, prompt
/// suggestions and the Auto mode check), and for a client that names no session.
pub fn key(headers: &HeaderMap) -> Option<String> {
    let text = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    if !claims::classed_as_a_turn(headers) {
        return None;
    }
    let session = text("x-claude-code-session-id")?;
    Some(match text("x-claude-code-agent-id") {
        Some(agent) => format!("{session}/{agent}"),
        None => session.to_string(),
    })
}

/// What was decided for a client's request, kept on it so the passes it makes through the router (a
/// move, a `fallback` list) do not decide it again. `true`: it goes to the stronger model, and the first
/// pass has yet to say so in the audit log.
#[derive(Clone)]
pub struct Decided(pub Arc<AtomicBool>);

#[derive(Debug, PartialEq)]
pub enum Turn {
    /// As the client asked.
    Own,
    /// Ask the stronger model.
    Stronger,
    /// The thread is on the other model: have the client send the conversation again.
    Resend,
}

impl Tracker {
    /// Whether no session was ever followed, so no thread can be on a model of this module's choosing.
    pub fn is_empty(&self) -> bool {
        self.0.lock().unwrap().is_empty()
    }

    /// Which model answers this request. With no `rule` (`stuck` is off, or must not move this request)
    /// nothing is counted or moved, but a thread another model wrote is still asked for again.
    pub fn turn(&self, rule: Option<&Stuck>, session: &str, request: &Value) -> Turn {
        let mut sessions = self.0.lock().unwrap();
        let s = match rule {
            Some(rule) => {
                // Forgetting is safe: the next request of a forgotten session is asked for again.
                if sessions.len() > 256 && !sessions.contains_key(session) {
                    sessions.clear();
                }
                let s = sessions.entry(session.to_string()).or_default();
                s.learn(rule, &request["messages"]);
                s
            }
            None => match sessions.get_mut(session) {
                Some(s) => s,
                None => return Turn::Own,
            },
        };

        let previous = request["thread"]["previous_message_id"].as_str();
        // A call with no tools that continues no thread is not a turn of the work (a title).
        let work = previous.is_some() || request["tools"].as_array().is_some_and(|t| !t.is_empty());
        let mut stronger = rule.is_some() && work && s.escalated.is_some();
        let own = request["model"].as_str().unwrap_or("");
        if let Some(previous) = previous {
            let on = s.threads.get(previous).map(String::as_str);
            let want = match rule {
                Some(rule) if stronger => rule.model.as_str(),
                _ => own,
            };
            // A thread the router knows nothing of may be on either model; with no rule it is left be.
            if on.map_or(rule.is_some(), |on| on != want) {
                if s.resent.insert(previous.to_string()) {
                    return Turn::Resend;
                }
                // Asked again with no resend: a thread can only go on with the model it has.
                stronger = on.map_or(stronger, |on| on != own);
            }
        }
        if !stronger || rule.is_none() {
            return Turn::Own;
        }
        if let Some((_, left)) = &mut s.escalated {
            *left -= 1;
            if *left == 0 {
                s.escalated = None;
            }
        }
        Turn::Stronger
    }

    fn replied(&self, session: &str, reply: &str, model: &str) {
        let mut sessions = self.0.lock().unwrap();
        if let Some(s) = sessions.get_mut(session) {
            s.threads.insert(reply.to_string(), model.to_string());
        }
    }

    fn called(&self, session: &str, id: &str, command: &str) {
        let mut sessions = self.0.lock().unwrap();
        if let Some(s) = sessions.get_mut(session) {
            s.commands
                .insert(id.to_string(), command.trim().to_string());
        }
    }
}

impl Session {
    /// Takes in the tool calls and results a request carries: the new ones of a thread, or all of them.
    fn learn(&mut self, rule: &Stuck, messages: &Value) {
        let messages = messages.as_array().map(Vec::as_slice).unwrap_or_default();
        // Only what follows the last reply is new, and only that sets off a switch: a whole history sent
        // again (a restart, a compaction) does not act on failures the session has left behind.
        let new = messages.iter().rposition(|m| m["role"] == "assistant");
        for (i, message) in messages.iter().enumerate() {
            for block in message["content"].as_array().into_iter().flatten() {
                match block["type"].as_str() {
                    Some("tool_use") => {
                        if let (Some(id), Some(command)) =
                            (block["id"].as_str(), block["input"]["command"].as_str())
                        {
                            self.commands.insert(id.into(), command.trim().into());
                        }
                    }
                    Some("tool_result") => {
                        let Some(id) = block["tool_use_id"].as_str() else {
                            continue;
                        };
                        let Some(command) = self.commands.get(id) else {
                            continue;
                        };
                        if !self.counted.insert(id.into()) {
                            continue;
                        }
                        if block["is_error"] != true {
                            self.failures.remove(command);
                            self.escalated = self.escalated.take().filter(|(c, _)| c != command);
                        } else if exited_with_an_error(&block["content"]) {
                            let n = self.failures.entry(command.clone()).or_default();
                            *n += 1;
                            if *n >= rule.after.get() {
                                *n = 0;
                                if new.is_none_or(|new| i > new) {
                                    self.escalated = Some((command.clone(), rule.turns.get()));
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
        }
    }
}

/// A shell tool's result for a command that ran and failed starts with `Exit code N`; a refused or
/// interrupted call is an error too, and says nothing about the command.
fn exited_with_an_error(content: &Value) -> bool {
    let text = content
        .as_str()
        .or_else(|| content[0]["text"].as_str())
        .unwrap_or_default();
    text.starts_with("Exit code ")
}

/// Reads a streamed reply of Claude's for what a later request only refers to.
pub struct Watch {
    /// For `stuck`, its tracker, the session key and the model: the reply's id and the shell commands it asks for.
    stuck: Option<(Arc<Tracker>, String, String)>,
    /// For the Auto mode judge, its store and the session: the prompts the reply's calls leave for later.
    judged: Option<(Arc<Scheduled>, String)>,
    pending: Vec<u8>,
    /// Content block index -> a tool call's id, name and input so far.
    calls: HashMap<u64, (String, String, String)>,
}

impl Watch {
    /// `None` when neither reads the reply.
    pub fn new(
        stuck: Option<(Arc<Tracker>, String, String)>,
        judged: Option<(Arc<Scheduled>, String)>,
    ) -> Option<Watch> {
        (stuck.is_some() || judged.is_some()).then(|| Watch {
            stuck,
            judged,
            pending: vec![],
            calls: HashMap::new(),
        })
    }

    pub fn feed(&mut self, chunk: &[u8]) {
        self.pending.extend_from_slice(chunk);
        while let Some(end) = self.pending.iter().position(|b| *b == b'\n') {
            let line: Vec<u8> = self.pending.drain(..=end).collect();
            if let Some(data) = line.strip_prefix(b"data:")
                && let Ok(event) = serde_json::from_slice::<Value>(data)
            {
                self.event(&event);
            }
        }
    }

    fn event(&mut self, event: &Value) {
        let index = event["index"].as_u64().unwrap_or(0);
        match event["type"].as_str() {
            Some("message_start") => {
                if let Some((tracker, session, model)) = &self.stuck
                    && let Some(id) = event["message"]["id"].as_str()
                {
                    tracker.replied(session, id, model);
                }
            }
            Some("content_block_start") if event["content_block"]["type"] == "tool_use" => {
                let block = &event["content_block"];
                if let Some(id) = block["id"].as_str() {
                    let name = block["name"].as_str().unwrap_or("?");
                    self.calls
                        .insert(index, (id.into(), name.into(), String::new()));
                }
            }
            Some("content_block_delta") => {
                if let Some((_, _, input)) = self.calls.get_mut(&index) {
                    input.push_str(event["delta"]["partial_json"].as_str().unwrap_or(""));
                }
            }
            Some("content_block_stop") => {
                let Some((id, name, input)) = self.calls.remove(&index) else {
                    return;
                };
                let Ok(input) = serde_json::from_str::<Value>(&input) else {
                    return;
                };
                if let Some((tracker, session, _)) = &self.stuck
                    && let Some(command) = input["command"].as_str()
                {
                    tracker.called(session, &id, command);
                }
                if let Some((scheduled, session)) = &self.judged {
                    scheduled.called(session, &id, &name, &input);
                }
            }
            _ => {}
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn reply(tracker: &Arc<Tracker>, model: &str, n: usize, command: &str) {
        let events = [
            json!({ "type": "message_start", "message": { "id": format!("msg_{n}") } }),
            json!({ "type": "content_block_start", "index": 0, "content_block": { "type": "tool_use", "id": format!("t{n}") } }),
            json!({ "type": "content_block_delta", "index": 0, "delta": { "partial_json": json!({ "command": command }).to_string() } }),
            json!({ "type": "content_block_stop", "index": 0 }),
        ];
        let text: String = events.iter().map(|e| format!("data: {e}\n\n")).collect();
        let stuck = (tracker.clone(), "s".to_string(), model.to_string());
        let mut watch = Watch::new(Some(stuck), None).expect("a watch");
        // Split anywhere, as a network does.
        let (a, b) = text.as_bytes().split_at(17);
        watch.feed(a);
        watch.feed(b);
    }

    fn rule(after: usize, turns: usize) -> Stuck {
        Stuck {
            model: "strong".into(),
            after: after.try_into().unwrap(),
            turns: turns.try_into().unwrap(),
        }
    }

    fn result(n: usize, ok: bool) -> Value {
        json!({ "model": "cheap", "thread": { "type": "continue", "previous_message_id": format!("msg_{n}") },
            "messages": [{ "role": "user", "content": [{ "type": "tool_result", "tool_use_id": format!("t{n}"), "is_error": !ok,
                "content": if ok { "done" } else { "Exit code 1\nboom" } }] }] })
    }

    #[test]
    fn three_failures_move_a_thread_to_the_stronger_model_and_back() {
        let rule = rule(3, 2);
        let t = Arc::new(Tracker::default());
        let first = json!({ "model": "cheap", "tools": [{}], "messages": [] });
        assert_eq!(t.turn(Some(&rule), "s", &first), Turn::Own);
        for n in 1..3 {
            reply(&t, "cheap", n, "cargo test");
            assert_eq!(t.turn(Some(&rule), "s", &result(n, false)), Turn::Own);
        }
        reply(&t, "cheap", 3, "cargo test");
        // The third failure: the thread is the cheap model's, so the conversation is asked for again.
        assert_eq!(t.turn(Some(&rule), "s", &result(3, false)), Turn::Resend);
        let mut again = result(3, false);
        again["thread"] = json!({ "type": "create" });
        again["tools"] = json!([{}]);
        assert_eq!(t.turn(Some(&rule), "s", &again), Turn::Stronger);
        // Its thread goes on with the stronger model for the second turn, then moves back.
        reply(&t, "strong", 4, "ls");
        assert_eq!(t.turn(Some(&rule), "s", &result(4, true)), Turn::Stronger);
        reply(&t, "strong", 5, "ls");
        assert_eq!(t.turn(Some(&rule), "s", &result(5, true)), Turn::Resend);
        // A client that asks again instead of sending everything stays on the thread's model, not looped.
        assert_eq!(t.turn(Some(&rule), "s", &result(5, true)), Turn::Stronger);
    }

    #[test]
    fn a_restarted_router_asks_for_the_conversation_it_does_not_know() {
        let rule = rule(3, 2);
        let t = Arc::new(Tracker::default());
        assert_eq!(t.turn(Some(&rule), "s", &result(7, false)), Turn::Resend);
        // A client that asks again goes through as it is rather than being refused for ever.
        assert_eq!(t.turn(Some(&rule), "s", &result(7, false)), Turn::Own);
    }

    #[test]
    fn a_thread_of_the_stronger_model_is_asked_for_again_when_the_session_may_no_longer_move() {
        let rule = rule(3, 2);
        let t = Arc::new(Tracker::default());
        // A session that was never followed is none of its business.
        assert_eq!(t.turn(None, "s", &result(1, true)), Turn::Own);
        t.turn(
            Some(&rule),
            "s",
            &json!({ "model": "cheap", "messages": [] }),
        );
        reply(&t, "strong", 2, "ls");
        // `native`, a usage limit or `stuck` removed from the config.
        assert_eq!(t.turn(None, "s", &result(2, true)), Turn::Resend);
    }

    #[test]
    fn old_failures_in_a_history_sent_again_move_nothing() {
        let call = |id: &str, command: &str, ok: bool| {
            [
                json!({ "role": "assistant", "content": [{ "type": "tool_use", "id": id, "input": { "command": command } }] }),
                json!({ "role": "user", "content": [{ "type": "tool_result", "tool_use_id": id, "is_error": !ok, "content": "Exit code 1" }] }),
            ]
        };
        // A restarted router gets the whole conversation: the failures are long behind the session.
        let messages = [
            call("a", "make", false),
            call("b", "make", false),
            call("c", "ls", true),
        ];
        let history = json!({ "model": "cheap", "tools": [{}], "messages": messages.concat() });
        let t = Arc::new(Tracker::default());
        assert_eq!(t.turn(Some(&rule(2, 2)), "s", &history), Turn::Own);
    }

    #[test]
    fn subagents_count_apart_and_side_requests_do_not_count() {
        let headers = |pairs: &[(&'static str, &'static str)]| {
            let mut h = HeaderMap::new();
            for (name, value) in pairs {
                h.insert(*name, value.parse().unwrap());
            }
            h
        };
        let session = ("x-claude-code-session-id", "s");
        assert_eq!(key(&headers(&[])), None);
        assert_eq!(key(&headers(&[session])), Some("s".into()));
        let subagent = [session, ("x-claude-code-agent-id", "a")];
        assert_eq!(key(&headers(&subagent)), Some("s/a".into()));
        for class in ["auxiliary", "compaction"] {
            let side = [session, ("x-claude-code-request-class", class)];
            assert_eq!(key(&headers(&side)), None, "{class}");
        }
    }

    #[test]
    fn a_success_or_a_refused_call_is_not_stuck() {
        let rule = rule(2, 2);
        let t = Arc::new(Tracker::default());
        let history = |results: &[(&str, bool)]| {
            let messages: Vec<Value> = results
                .iter()
                .enumerate()
                .flat_map(|(i, (content, error))| {
                    [
                        json!({ "role": "assistant", "content": [{ "type": "tool_use", "id": format!("h{i}"), "input": { "command": "make" } }] }),
                        json!({ "role": "user", "content": [{ "type": "tool_result", "tool_use_id": format!("h{i}"), "is_error": error, "content": content }] }),
                    ]
                })
                .collect();
            json!({ "model": "cheap", "tools": [{}], "messages": messages })
        };
        let fail = ("Exit code 2", true);
        let refused = ("The user doesn't want to proceed", true);
        assert_eq!(
            t.turn(Some(&rule), "a", &history(&[fail, ("ok", false), fail])),
            Turn::Own
        );
        assert_eq!(
            t.turn(Some(&rule), "b", &history(&[refused, refused])),
            Turn::Own
        );
        assert_eq!(
            t.turn(Some(&rule), "c", &history(&[fail, fail])),
            Turn::Stronger
        );
        // The same history again counts nothing twice; the second of the two turns, then back.
        assert_eq!(
            t.turn(Some(&rule), "c", &history(&[fail, fail])),
            Turn::Stronger
        );
        assert_eq!(t.turn(Some(&rule), "c", &history(&[fail, fail])), Turn::Own);
    }
}
