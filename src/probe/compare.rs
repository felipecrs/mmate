//! One model asked through each API shape of its gateway, side by side: the probe battery runs once per shape and
//! the findings go into one table, so "does this gateway do better on messages or on chat?" has an answer.

use super::{
    Ask, DEFAULT_PROMPT, EffortArgs, Event, Opts, Outcome, Report, Row, battery, call, client,
    effort,
};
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
        Api::Gemini => "gemini",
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
        "gemini" => Api::Gemini,
        other => {
            return Err(format!(
                "\"{other}\" is not an API: chat, messages, responses or gemini"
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

/// What was asked of the model through one API.
pub struct Column {
    /// The API, which names the column.
    pub name: String,
    pub report: Report,
    /// What each effort level did to the output, when it was measured.
    pub effort: Vec<Row>,
    /// One plain request, for what the reply looks like.
    pub reply: Outcome,
}

/// The battery for the model as configured, then for each of `others`. A column is named by its API. With `samples`,
/// each level of the model's `reasoning` (`low` and `high` when it declares none) is also asked that many times, as
/// `mmate debug effort` does: it costs a few thousand tokens a request.
pub async fn run(
    cfg: &Config,
    handle: &str,
    others: &[Shape],
    opts: &Opts,
    samples: Option<usize>,
    emit: &mut dyn FnMut(&str, Event<'_>),
) -> Result<Vec<Column>, String> {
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
    let levels: Vec<String> = Some(
        own.model
            .reasoning
            .as_ref()
            .map(|r| r.levels.clone())
            .unwrap_or_default(),
    )
    .filter(|l| !l.is_empty())
    .unwrap_or_else(|| vec!["low".into(), "high".into()]);
    let mut out = vec![];
    for (name, c, h) in columns {
        let report = battery(c.clone(), &h, opts, &mut |e| emit(&name, e)).await;
        emit(&name, Event::Start("the shape of its replies"));
        let ask = Ask {
            level: "-",
            value: None,
            temperature: Some(0.0),
            prompt: DEFAULT_PROMPT,
            max_tokens: 8000,
        };
        let r = c.handle(&h).ok_or_else(|| cfg.no_model(&h))?;
        let reply = call(&client(), &r, &ask).await;
        let mut rows = vec![];
        if let Some(samples) = samples {
            emit(&name, Event::Start("each effort level"));
            let args = EffortArgs {
                models: vec![h],
                levels: levels.clone(),
                values: vec![],
                temperature: Some(0.0),
                samples,
                parallel: 2,
                max_tokens: 8000,
                prompt: DEFAULT_PROMPT.to_string(),
            };
            rows = effort(&c, args, |_| {}).await?;
        }
        out.push(Column {
            name,
            report,
            effort: rows,
            reply,
        });
    }
    Ok(out)
}

/// The findings of every run in one table: a row per check, a column per API. A check that did not run is `-`.
pub fn matrix(runs: &[Column]) -> String {
    let mut ids: Vec<(&str, &str)> = vec![];
    for Column { report: r, .. } in runs {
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
    let names: Vec<&str> = runs.iter().map(|c| c.name.as_str()).collect();
    let mut out = format!(
        "| check | {} |\n|---|{}\n",
        names.join(" | "),
        "---|".repeat(names.len())
    );
    for (id, _) in &ids {
        let cells: Vec<String> = runs.iter().map(|c| cell(&c.report, id)).collect();
        out += &format!("| {id} | {} |\n", cells.join(" | "));
    }
    // What the stream check says is how fast it answered: the first token and the pace.
    let speed: Vec<String> = runs
        .iter()
        .map(|c| {
            c.report
                .findings
                .iter()
                .find(|f| f.id == "stream")
                .map_or("-".into(), |f| f.title.clone())
        })
        .collect();
    out += &format!("| speed | {} |\n", speed.join(" | "));
    // What differs between APIs is mostly where a reply says how much it thought, and whether it shows the thinking.
    let shape = |say: fn(&super::Sample) -> String| {
        runs.iter()
            .map(|c| c.reply.as_ref().map_or("-".into(), say))
            .collect::<Vec<_>>()
            .join(" | ")
    };
    out += &format!(
        "| thinking tokens in | {} |\n",
        shape(|s| s
            .reasoning_field
            .map_or("not reported".into(), |f| format!("`usage.{f}`")))
    );
    out += &format!(
        "| thinking text | {} |\n",
        shape(|s| if s.thinking_text {
            "shown".into()
        } else {
            "not shown".into()
        })
    );
    // What each effort level did, a row per level: the same levels in every column, since the model is the same.
    let levels: Vec<&str> = runs
        .iter()
        .flat_map(|c| c.effort.iter().map(|r| r.effort.as_str()))
        .fold(vec![], |mut seen, l| {
            if !seen.contains(&l) {
                seen.push(l);
            }
            seen
        });
    for level in levels {
        let cells: Vec<String> = runs
            .iter()
            .map(|c| {
                c.effort
                    .iter()
                    .find(|r| r.effort == level)
                    .map_or("-".into(), Row::cell)
            })
            .collect();
        out += &format!("| effort {level} | {} |\n", cells.join(" | "));
    }
    out
}
