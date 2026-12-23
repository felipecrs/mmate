//! A change to a model's config that a probe finding asks for, applied to a copy to see whether it works and
//! printed as the config the user pastes.

use crate::config::{Config, Reasoning};
use serde_json::{Map, Value, json};

/// What a fix sets. Every field is one setting of the config reference.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Patch {
    /// Request fields never sent: added to the model's `drop`.
    pub drop: Vec<String>,
    /// Merged over the request body.
    pub body: Map<String, Value>,
    pub max_tokens_param: Option<String>,
    pub max_output: Option<u64>,
    pub context: Option<u64>,
    pub vision: Option<bool>,
    /// The model's `reasoning.levels`, the whole list.
    pub reasoning_levels: Option<Vec<String>>,
    /// The model's whole `reasoning`, which wins over `reasoning_levels`.
    pub reasoning: Option<Reasoning>,
    /// The provider's.
    pub base_url: Option<String>,
}

impl Patch {
    pub fn drop(fields: &[&str]) -> Patch {
        Patch {
            drop: fields.iter().map(|f| f.to_string()).collect(),
            ..Patch::default()
        }
    }

    pub fn body(key: &str, value: Value) -> Patch {
        let mut body = Map::new();
        body.insert(key.into(), value);
        Patch {
            body,
            ..Patch::default()
        }
    }

    pub fn is_empty(&self) -> bool {
        *self == Patch::default()
    }

    /// What `other` sets is set on top of this.
    pub fn merge(&mut self, other: &Patch) {
        for f in &other.drop {
            if !self.drop.contains(f) {
                self.drop.push(f.clone());
            }
        }
        for (k, v) in &other.body {
            self.body.insert(k.clone(), v.clone());
        }
        self.max_tokens_param = other
            .max_tokens_param
            .clone()
            .or(self.max_tokens_param.take());
        self.max_output = other.max_output.or(self.max_output);
        self.context = other.context.or(self.context);
        self.vision = other.vision.or(self.vision);
        self.reasoning_levels = other
            .reasoning_levels
            .clone()
            .or(self.reasoning_levels.take());
        self.reasoning = other.reasoning.clone().or(self.reasoning.take());
        self.base_url = other.base_url.clone().or(self.base_url.take());
    }

    /// The model's `drop` with this fix's fields added: a model's own list replaces its provider's, so the result is the whole list.
    fn merged_drop(&self, cfg: &Config, handle: &str) -> Option<Vec<String>> {
        let model = cfg.models.get(handle).filter(|_| !self.drop.is_empty())?;
        let mut drop = model
            .drop
            .clone()
            .or_else(|| cfg.providers.get(&model.provider).map(|p| p.drop.clone()))
            .unwrap_or_default();
        for f in &self.drop {
            if !drop.contains(f) {
                drop.push(f.clone());
            }
        }
        Some(drop)
    }

    /// The model's `body` with this fix's keys over it: pasted as it is, it keeps what the user already set.
    fn merged_body(&self, cfg: &Config, handle: &str) -> Option<Value> {
        let model = cfg.models.get(handle).filter(|_| !self.body.is_empty())?;
        let mut body = model.body.clone().unwrap_or_else(|| json!({}));
        for (k, v) in &self.body {
            body[k] = v.clone();
        }
        Some(body)
    }

    /// The config with this fix, for the model `handle`.
    pub fn applied(&self, cfg: &Config, handle: &str) -> Config {
        let mut cfg = cfg.clone();
        let Some(model) = cfg.models.get_mut(handle) else {
            return cfg;
        };
        let provider = model.provider.clone();
        let (drop, body) = (
            self.merged_drop(&cfg, handle),
            self.merged_body(&cfg, handle),
        );
        let model = cfg.models.get_mut(handle).expect("model");
        if let Some(drop) = drop {
            model.drop = Some(drop);
        }
        if let Some(body) = body {
            model.body = Some(body);
        }
        if let Some(p) = &self.max_tokens_param {
            model.max_tokens_param = Some(p.clone());
        }
        if let Some(n) = self.max_output {
            model.max_output = Some(n);
        }
        if let Some(n) = self.context {
            model.context = Some(n);
        }
        if let Some(v) = self.vision {
            model.vision = v;
        }
        if let Some(levels) = &self.reasoning_levels {
            model.reasoning.get_or_insert_with(Default::default).levels = levels.clone();
        }
        if let Some(r) = &self.reasoning {
            model.reasoning = Some(r.clone());
        }
        if let Some(u) = &self.base_url
            && let Some(p) = cfg.providers.get_mut(&provider)
        {
            p.base_url = u.clone();
        }
        cfg
    }

    /// The config to paste, as JSON: only what this fix sets, under the keys of `handle` and its provider.
    pub fn fragment(&self, cfg: &Config, handle: &str) -> Value {
        let Some(model) = cfg.models.get(handle) else {
            return json!({});
        };
        let mut m = Map::new();
        if let Some(drop) = self.merged_drop(cfg, handle) {
            m.insert("drop".into(), json!(drop));
        }
        if let Some(body) = self.merged_body(cfg, handle) {
            m.insert("body".into(), body);
        }
        if let Some(p) = &self.max_tokens_param {
            m.insert("maxTokensParam".into(), json!(p));
        }
        if let Some(n) = self.max_output {
            m.insert("maxOutput".into(), json!(n));
        }
        if let Some(n) = self.context {
            m.insert("context".into(), json!(n));
        }
        if let Some(v) = self.vision {
            m.insert("vision".into(), json!(v));
        }
        if let Some(levels) = &self.reasoning_levels {
            // The whole `reasoning` object: an entry that sets one replaces the model's, so `off` and `map` come along.
            let mut r = model.reasoning.clone().unwrap_or_default();
            r.levels = levels.clone();
            m.insert("reasoning".into(), json!(r));
        }
        if let Some(r) = &self.reasoning {
            m.insert("reasoning".into(), json!(r));
        }
        let mut p = Map::new();
        if let Some(u) = &self.base_url {
            p.insert("baseUrl".into(), json!(u));
        }
        let mut out = Map::new();
        if !p.is_empty() {
            out.insert("providers".into(), json!({ model.provider.clone(): p }));
        }
        if !m.is_empty() {
            out.insert("models".into(), json!({ handle: m }));
        }
        Value::Object(out)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cfg() -> Config {
        Config::parse(
            r#"{ "sources": { "codex": false }, "providers": { "p": { "api": "chat", "baseUrl": "http://p/v1", "drop": ["top_k"] } },
                "models": { "m": { "provider": "p", "id": "x", "body": { "a": 1 } } } }"#,
        )
        .unwrap()
    }

    #[test]
    fn a_fix_keeps_what_the_config_already_sets_and_prints_only_what_it_adds() {
        let mut fix = Patch::drop(&["temperature"]);
        fix.merge(&Patch::body("stop", json!(["<|im_end|>"])));
        fix.max_output = Some(8192);
        fix.base_url = Some("http://p:8080/v1".into());
        let applied = fix.applied(&cfg(), "m");
        let model = &applied.models["m"];
        assert_eq!(
            model.drop.as_deref(),
            Some(&["top_k".to_string(), "temperature".into()][..])
        );
        assert_eq!(model.body, Some(json!({ "a": 1, "stop": ["<|im_end|>"] })));
        assert_eq!(
            (model.max_output, applied.providers["p"].base_url.as_str()),
            (Some(8192), "http://p:8080/v1")
        );
        assert_eq!(
            fix.fragment(&cfg(), "m"),
            json!({ "providers": { "p": { "baseUrl": "http://p:8080/v1" } },
                "models": { "m": { "drop": ["top_k", "temperature"], "body": { "a": 1, "stop": ["<|im_end|>"] }, "maxOutput": 8192 } } })
        );
        assert_eq!(Patch::default().fragment(&cfg(), "m"), json!({}));
    }
}
