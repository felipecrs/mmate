//! One model asked through each API shape of its gateway, side by side: the probe battery runs once per shape and
//! the findings go into one table, so "does this gateway do better on messages or on chat?" has an answer.

use super::{Event, Opts, Report, battery};
use crate::config::{Api, Config};

/// An API and where it lives: a gateway serves each under its own base URL.
#[derive(Debug, Clone, PartialEq)]
pub struct Shape {
    pub api: Api,
    pub base_url: String,
}

pub fn api_name(api: Api) -> &'static str {
    match api {
        Api::Chat => "chat",
        Api::Messages => "messages",
        Api::Responses => "responses",
    }
}

/// `messages=https://openrouter.ai/api`: the API, then the base URL it is served at.
pub fn parse_shape(text: &str) -> Result<Shape, String> {
    let (api, url) = text.split_once('=').ok_or_else(|| {
        format!("\"{text}\" is not API=BASEURL, for example messages=https://host/api")
    })?;
    let api = match api {
        "chat" => Api::Chat,
        "messages" => Api::Messages,
        "responses" => Api::Responses,
        other => {
            return Err(format!(
                "\"{other}\" is not an API: chat, messages or responses"
            ));
        }
    };
    Ok(Shape {
        api,
        base_url: url.trim_end_matches('/').to_string(),
    })
}

/// The config with `handle` served through `shape` as a model of its own: the same provider settings (key, headers,
/// `body`, `drop`) over another `api` and `baseUrl`. Its name says which.
fn through(cfg: &Config, handle: &str, shape: &Shape) -> Option<(Config, String)> {
    let model = cfg.models.get(handle)?;
    let mut provider = cfg.providers.get(&model.provider)?.clone();
    provider.api = shape.api;
    provider.base_url = shape.base_url.clone();
    let name = format!("{handle}@{}", api_name(shape.api));
    let mut own = model.clone();
    own.provider = name.clone();
    let mut cfg = cfg.clone();
    cfg.providers.insert(name.clone(), provider);
    cfg.models.insert(name.clone(), own);
    Some((cfg, name))
}

/// The battery for the model as configured, then for each of `others`. A column is named by its API.
pub async fn run(
    cfg: &Config,
    handle: &str,
    others: &[Shape],
    opts: &Opts,
    emit: &mut dyn FnMut(&str, Event<'_>),
) -> Result<Vec<(String, Report)>, String> {
    let own = cfg.handle(handle).ok_or_else(|| cfg.no_model(handle))?;
    let mut columns = vec![(
        api_name(own.provider.api).to_string(),
        cfg.clone(),
        handle.to_string(),
    )];
    for shape in others {
        let (c, h) = through(cfg, handle, shape).ok_or_else(|| cfg.no_model(handle))?;
        let name = api_name(shape.api).to_string();
        if columns.iter().any(|(n, _, _)| *n == name) {
            return Err(format!(
                "{handle} already speaks {name}: give each API once, and not the one the config names"
            ));
        }
        columns.push((name, c, h));
    }
    let mut out = vec![];
    for (name, c, h) in columns {
        let report = battery(c, &h, opts, &mut |e| emit(&name, e)).await;
        out.push((name, report));
    }
    Ok(out)
}

/// The findings of every run in one table: a row per check, a column per API. A check that did not run is `-`.
pub fn matrix(runs: &[(String, Report)]) -> String {
    let mut ids: Vec<(&str, &str)> = vec![];
    for (_, r) in runs {
        for f in &r.findings {
            if !ids.iter().any(|(id, _)| *id == f.id) {
                ids.push((f.id, f.group));
            }
        }
    }
    let cell = |r: &Report, id: &str| {
        r.findings
            .iter()
            .find(|f| f.id == id)
            .map_or("-".to_string(), |f| f.status.word().to_string())
    };
    let names: Vec<&str> = runs.iter().map(|(n, _)| n.as_str()).collect();
    let mut out = format!(
        "| check | {} |\n|---|{}\n",
        names.join(" | "),
        "---|".repeat(names.len())
    );
    for (id, _) in &ids {
        let cells: Vec<String> = runs.iter().map(|(_, r)| cell(r, id)).collect();
        out += &format!("| {id} | {} |\n", cells.join(" | "));
    }
    // What the stream check says is how fast it answered: the first token and the pace.
    let speed: Vec<String> = runs
        .iter()
        .map(|(_, r)| {
            r.findings
                .iter()
                .find(|f| f.id == "stream")
                .map_or("-".into(), |f| f.title.clone())
        })
        .collect();
    out += &format!("| speed | {} |\n", speed.join(" | "));
    out
}
