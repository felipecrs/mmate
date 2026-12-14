//! Who serves the model, from the server's own endpoints: what it knows about the model that a request cannot
//! show (its real context window, whether the model takes tools or images, whether it is loaded).

use super::wire::Target;
use serde_json::{Value, json};
use std::time::Duration;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    LlamaCpp,
    Ollama,
    Vllm,
    LmStudio,
}

impl Kind {
    pub fn name(self) -> &'static str {
        match self {
            Kind::LlamaCpp => "llama.cpp",
            Kind::Ollama => "Ollama",
            Kind::Vllm => "vLLM",
            Kind::LmStudio => "LM Studio",
        }
    }
}

#[derive(Debug, Clone)]
pub struct Server {
    pub kind: Kind,
    pub version: Option<String>,
    /// The context window it runs the model with, per request.
    pub context: Option<u64>,
    pub slots: Option<u64>,
    pub tools: Option<bool>,
    pub vision: Option<bool>,
    pub thinking: Option<bool>,
    /// Whether the model is in memory now.
    pub loaded: Option<bool>,
}

impl Server {
    fn new(kind: Kind) -> Server {
        Server {
            kind,
            version: None,
            context: None,
            slots: None,
            tools: None,
            vision: None,
            thinking: None,
            loaded: None,
        }
    }

    /// The line that says who it is and what it said about the model.
    pub fn summary(&self) -> String {
        let mut s = self.kind.name().to_string();
        if let Some(v) = &self.version {
            s += &format!(" {v}");
        }
        let mut facts = vec![];
        if let (Some(n), Some(slots)) = (self.context, self.slots) {
            facts.push(format!(
                "{slots} slot{} of {n} tokens",
                if slots == 1 { "" } else { "s" }
            ));
        } else if let Some(n) = self.context {
            facts.push(format!("runs the model with {n} tokens of context"));
        }
        for (name, v) in [
            ("tools", self.tools),
            ("images", self.vision),
            ("thinking", self.thinking),
        ] {
            match v {
                Some(true) => facts.push(format!("says the model takes {name}")),
                Some(false) => facts.push(format!("says the model has no {name}")),
                None => {}
            }
        }
        match self.loaded {
            Some(true) => facts.push("the model is loaded".into()),
            Some(false) => facts.push("the model is not loaded".into()),
            None => {}
        }
        if facts.is_empty() {
            s
        } else {
            format!("{s}: {}", facts.join(", "))
        }
    }
}

fn json_of(r: Result<(u16, String), String>) -> Option<Value> {
    let (status, body) = r.ok()?;
    (status == 200)
        .then(|| serde_json::from_str(&body).ok())
        .flatten()
}

/// Asks the endpoints of the servers this knows. `owned_by` is what the model list says.
pub async fn detect(t: &Target, model_id: &str, owned_by: Option<&str>) -> Option<Server> {
    let short = Duration::from_secs(5);
    let (props, ollama, lmstudio) = futures_util::join!(
        t.root("/props", None, short),
        t.root("/api/version", None, short),
        t.root("/api/v0/models", None, short)
    );
    if let Some(v) = json_of(props)
        && (v["default_generation_settings"].is_object() || v["total_slots"].is_number())
    {
        let mut s = Server::new(Kind::LlamaCpp);
        s.version = v["build_info"].as_str().map(str::to_string);
        s.context = v["default_generation_settings"]["n_ctx"].as_u64();
        s.slots = v["total_slots"].as_u64();
        s.vision = v["modalities"]["vision"].as_bool();
        return Some(s);
    }
    if let Some(v) = json_of(lmstudio)
        && let Some(list) = v["data"].as_array()
    {
        let mut s = Server::new(Kind::LmStudio);
        if let Some(m) = list.iter().find(|m| m["id"].as_str() == Some(model_id)) {
            s.loaded = m["state"].as_str().map(|st| st == "loaded");
            s.context = m["loaded_context_length"]
                .as_u64()
                .or(m["max_context_length"].as_u64());
            s.tools = m["capabilities"]
                .as_array()
                .map(|c| c.iter().any(|x| x == "tool_use"));
            s.vision = m["type"].as_str().map(|t| t == "vlm");
        }
        return Some(s);
    }
    if let Some(v) = json_of(ollama)
        && let Some(version) = v["version"].as_str()
    {
        let mut s = Server::new(Kind::Ollama);
        s.version = Some(version.to_string());
        let (show, ps) = futures_util::join!(
            t.root(
                "/api/show",
                Some(json!({ "model": model_id, "name": model_id })),
                short
            ),
            t.root("/api/ps", None, short)
        );
        if let Some(v) = json_of(show)
            && let Some(caps) = v["capabilities"].as_array()
        {
            let has = |c: &str| caps.iter().any(|x| x == c);
            s.tools = Some(has("tools"));
            s.vision = Some(has("vision"));
            s.thinking = Some(has("thinking"));
        }
        if let Some(v) = json_of(ps)
            && let Some(models) = v["models"].as_array()
        {
            // `qwen3` and `qwen3:latest` are the same model.
            let tagged = format!("{model_id}:latest");
            let named =
                |m: &Value, k: &str| m[k].as_str().is_some_and(|n| n == model_id || n == tagged);
            let mine = models
                .iter()
                .find(|m| named(m, "name") || named(m, "model"));
            s.loaded = Some(mine.is_some());
            s.context = mine.and_then(|m| m["context_length"].as_u64());
        }
        return Some(s);
    }
    if owned_by == Some("vllm") {
        let mut s = Server::new(Kind::Vllm);
        s.version = json_of(t.root("/version", None, short).await)
            .and_then(|v| v["version"].as_str().map(str::to_string));
        return Some(s);
    }
    None
}
