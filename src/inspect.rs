use super::*;

/// The problems the last `doctor` found, and when: `status` shows them instead of checking again.
pub(super) fn cache_file() -> PathBuf {
    state_dir().join("doctor.json")
}

pub(super) fn read_cache() -> Option<(u64, Vec<String>)> {
    let v: Value = serde_json::from_str(&std::fs::read_to_string(cache_file()).ok()?).ok()?;
    let problems = v["problems"]
        .as_array()?
        .iter()
        .filter_map(|p| p.as_str().map(String::from))
        .collect();
    Some((v["at"].as_u64()?, problems))
}

pub(super) fn status(
    json: bool,
    minutes: u64,
    session: Option<String>,
    model: Option<String>,
) -> ExitCode {
    let loaded = load();
    let mut problems = vec![];
    if let Err(e) = &loaded {
        problems.push(format!(
            "config not loaded, a running router keeps the previous one until it is fixed: {e}"
        ));
    }
    let cfg = loaded.ok();
    // Cheap enough to check every time; everything else is what the last `doctor` found.
    problems.extend(
        claude::desktop_checks()
            .into_iter()
            .chain(claude::extension::checks())
            .filter(|c| c.state == State::Fail)
            .map(|c| c.text),
    );
    let cache = read_cache();
    for p in cache.iter().flat_map(|(_, p)| p) {
        if !problems.contains(p) {
            problems.push(p.clone());
        }
    }
    let path = cfg
        .as_ref()
        .and_then(|c| c.audit_path())
        .unwrap_or_else(default_audit_path);
    let (now, window) = (router::now_ms(), minutes.saturating_mul(60_000));
    let log = mmate::usage::recent(&path, now, window);
    let mut rows = mmate::usage::rows(&log, now, window, session.as_deref());
    // Inside a `mmate run` session, the environment names its profile.
    let profile = std::env::var(claude::profile::HEADERS)
        .ok()
        .and_then(|headers| {
            let name = claude::profile::profile_in(&headers)?;
            cfg.as_ref()?.profiles.get(name).cloned()
        });
    let profile = profile.as_ref();
    let mode = claude::route::mode_of(session.as_deref(), profile).name();
    let mut route = cfg
        .as_ref()
        .zip(model)
        .map(|(cfg, model)| claude::route::explain(cfg, &model, session.as_deref(), profile));
    // While the plan's limit is reached, the router answers Claude's models with `onUsageLimit`.
    let limit = cfg.as_ref().filter(|_| mode != "native").and_then(|c| {
        let instead = c.harnesses.claude.on_usage_limit.clone()?;
        let claude_model = match &route {
            Some(r) if r["via"] == "claude" => r["claudeModel"].as_str(),
            Some(_) => return None,
            None => None,
        };
        let query: Vec<String> = [("session", session.as_deref()), ("model", claude_model)]
            .into_iter()
            .filter_map(|(name, value)| Some(format!("{name}={}", value?)))
            .collect();
        let told = claude::shim::get(
            &format!("{}:{}", c.listen.host, c.listen.port),
            &format!("/__limit?{}", query.join("&")),
        )?;
        Some((instead, told["until"].as_u64()?))
    });
    if let (Some((instead, _)), Some(r), Some(cfg)) = (&limit, &mut route, &cfg) {
        let asked = r["model"].take();
        *r = claude::route::explain(cfg, instead, session.as_deref(), profile);
        r["model"] = asked;
    }
    let stuck = mmate::usage::stuck(&log, now, window, session.as_deref());
    let delegates: Value = cfg
        .as_ref()
        .map(|cfg| {
            claude::settings::DELEGATE_IDS
                .iter()
                .map(|(alias, _)| {
                    let to = claude::route::explain(cfg, alias, session.as_deref(), profile);
                    (alias.to_string(), to)
                })
                .collect::<serde_json::Map<_, _>>()
                .into()
        })
        .unwrap_or_default();
    mmate::usage::mark_replaced(&mut rows, &delegates, &claude::settings::DELEGATE_IDS);
    let claim_check = cfg
        .as_ref()
        .is_some_and(|c| c.harnesses.claude.claim_check.is_some());
    if claim_check && cfg.as_ref().is_some_and(|c| c.audit_path().is_none()) {
        problems.push(
            "claim check is not running: it writes beside the audit log, which is turned off"
                .to_string(),
        );
    }
    // A check that failed is a warning: it stops no request. (The checker's own requests count like any model's.)
    let (claims, failing) = if claim_check {
        claude::claims::report(&path, session.as_deref(), now, window)
    } else {
        Default::default()
    };
    let saved = mmate::usage::saved(&rows);
    let working = problems.is_empty() && rows.iter().all(|r| r["lastOk"] == true);
    if json {
        let enabled = cfg
            .as_ref()
            .is_some_and(|c| c.sources.opencode.options().is_some());
        let opencode = json!({ "enabled": enabled, "installed": enabled || launch::on_path("opencode").is_some() });
        let unrouted: Vec<String> = claude::shim::unrouted()
            .iter()
            .map(|p| p.display().to_string())
            .collect();
        // What a session started from this environment gets: MMATE_MODE wins over the saved route,
        // and MMATE_BYPASS or MMATE_MODE=off leave mmate out on purpose.
        let limit = limit.map(|(model, until)| json!({ "model": model, "until": until }));
        let stuck = stuck.map(|(model, requests)| json!({ "model": model, "requests": requests }));
        let out = json!({ "ok": working, "limit": limit, "stuck": stuck, "mode": mode, "defaultMode": mmate::mode::effective("claude", None).name(), "launchMode": mmate::mode::at_launch("claude").name(), "bypass": launch::bypass_env(), "opencode": opencode, "windowMinutes": minutes, "problems": problems, "checkedAt": cache.as_ref().map(|c| c.0), "unrouted": unrouted, "route": route, "delegates": delegates, "totals": mmate::usage::split(&rows), "savedUsd": saved, "claimCheck": claim_check, "claims": claims, "rows": rows });
        println!("{out}");
    } else {
        println!(
            "mmate: {}   route {mode}   last {minutes} min",
            if working {
                "working"
            } else {
                "NEEDS ATTENTION"
            }
        );
        for p in &problems {
            println!("FAIL {p}");
        }
        if let Some((instead, until)) = &limit {
            let left = until.saturating_sub(now / 1000).div_ceil(60);
            println!(
                "Claude's usage limit is reached: {instead} answers for another {}h {:02}min",
                left / 60,
                left % 60
            );
        }
        if let Some((model, requests)) = &stuck {
            println!("A command kept failing. Requests sent to {model}: {requests}");
        }
        if let Some(r) = &route {
            println!("{}", mmate::usage::route_line(r));
        }
        if saved > 0.0 {
            println!("saved about ${saved:.2} at Claude list price (estimate, upper bound)");
        }
        if let Some(e) = failing {
            println!("WARN claim check is failing: {e} ('mmate debug on' logs why)");
        }
        for c in &claims {
            // Across sessions, say whose it is.
            let whose = c["session"].as_str().filter(|_| session.is_none());
            println!(
                "FLAG {}{} unbacked claim: \"{}\" ({})",
                mmate::usage::ago(now.saturating_sub(c["ms"].as_u64().unwrap_or(now)) / 1000),
                whose.map_or(String::new(), |s| format!(
                    " in session {}",
                    s.chars().take(8).collect::<String>()
                )),
                c["claim"].as_str().unwrap_or(""),
                c["why"].as_str().unwrap_or("")
            );
        }
        if rows.is_empty() {
            println!("no requests yet");
        } else {
            print!("{}", mmate::usage::table(&rows));
        }
        match &cache {
            None => println!("The setup has not been checked yet: run 'mmate doctor'."),
            Some(_) if !problems.is_empty() => println!("Run 'mmate doctor' for the fix."),
            Some((at, _)) => println!(
                "Setup checked {} by 'mmate doctor'.",
                mmate::usage::ago(router::now_ms().saturating_sub(*at) / 1000)
            ),
        }
    }
    if working {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

/// What to say when there are no models yet.
pub(super) fn no_models() -> String {
    format!(
        "no models yet: add one under \"models\" in {} (the file 'mmate setup' writes has an example), or use opencode's with 'mmate opencode on'",
        default_config_path().display()
    )
}

/// The config, its models and their keys: everything `doctor` checks without asking a harness.
pub(super) fn config_checks(cfg: &Result<Config, String>) -> Vec<Check> {
    let cfg = match cfg {
        Ok(c) => c,
        Err(e) => {
            return vec![Check::fail(format!(
                "config not loaded, a running router keeps the previous one until it is fixed: {e}"
            ))];
        }
    };
    let mut out = vec![Check::ok(format!(
        "config {}",
        default_config_path().display()
    ))];
    if cfg.models.is_empty() {
        out.push(Check::fail(no_models()));
        return out;
    }
    for (name, p) in cfg
        .providers
        .iter()
        .filter(|(n, _)| !n.starts_with("opencode:") && !n.starts_with("codex"))
    {
        let used = cfg.models.values().any(|m| &m.provider == name);
        if let Some(why) = mmate::discover::problem(name, p, used) {
            out.push(Check::fail(why));
        }
    }
    out.push(Check::ok(match cfg.models.len() {
        1 => "1 model".to_string(),
        n => format!("{n} models"),
    }));
    let claude_settings = &cfg.harnesses.claude;
    let moved_to = [
        (
            "onUsageLimit",
            claude_settings.on_usage_limit.as_ref(),
            "the limit lasts",
        ),
        (
            "stuck.model",
            claude_settings.stuck.as_ref().map(|s| &s.model),
            "it answers",
        ),
    ];
    for (key, name, meanwhile) in moved_to {
        // A Claude model is not one of ours to check.
        let Some((name, r)) = name.and_then(|n| Some((n, cfg.resolve(n)?))) else {
            continue;
        };
        if r.model.context_or_assumed() < claude::window::MIN_COMPACT_WINDOW {
            out.push(Check::fail(format!(
                "harnesses.claude.{key}: {name} holds {} tokens, under the {} Claude Code compacts at, so a long session will not fit it",
                r.model.context_or_assumed(),
                claude::window::MIN_COMPACT_WINDOW
            )));
        }
        if claude_settings.auto_mode.is_none() {
            out.push(Check::info(format!(
                "harnesses.claude.{key} without autoMode: in Auto mode, commands are refused while {meanwhile}"
            )));
        }
    }
    let used: std::collections::BTreeSet<&String> =
        cfg.models.values().map(|m| &m.provider).collect();
    for name in used {
        if let Some(why) = missing_key(cfg, name) {
            out.push(Check::fail(format!("provider {name}: {why}")));
        }
    }
    out.extend(
        mmate::chatgpt::fallback_gaps(cfg)
            .into_iter()
            .map(Check::info),
    );
    out
}

/// Why a provider has no key, as the router would say it. Never renews a login, so it starts no program.
pub(super) fn missing_key(cfg: &Config, provider: &str) -> Option<String> {
    let p = cfg.providers.get(provider)?;
    auth::missing_key(provider, p)
}

/// Everything that can silently stop the setup from working, in one pass. The harnesses are asked in
/// parallel, since each check can start a program (`claude plugin list`, `code --list-extensions`).
pub(super) fn doctor(with_models: bool, quiet: bool, json: bool) -> Result<ExitCode, String> {
    let loaded = load();
    let mut checks = config_checks(&loaded);
    let own = checks.len();
    let cfg = loaded.ok();
    let tools: Vec<Check> = std::thread::scope(|s| {
        let cfg = cfg.as_ref();
        let asks: Vec<_> = Target::value_variants()
            .iter()
            .map(|t| s.spawn(move || harness::named(t.name()).expect("a harness").doctor(cfg)))
            .collect();
        let others = [
            harness::codex::doctor(),
            harness::copilot::doctor(),
            harness::agy::doctor(),
        ];
        asks.into_iter()
            .flat_map(|a| a.join().unwrap_or_default())
            .chain(others)
            .collect()
    });
    checks.extend(tools);
    checks.extend(claude::shim::stale_record());
    // `status` checks Desktop's and the extension's binaries itself, so they stay out of what it reads back.
    let problems: Vec<&str> = checks
        .iter()
        .filter(|c| c.state == State::Fail)
        .map(|c| c.text.as_str())
        .collect();
    let cache = json!({ "at": router::now_ms(), "problems": problems });
    let _ = std::fs::create_dir_all(state_dir())
        .and_then(|()| std::fs::write(cache_file(), cache.to_string()));
    checks.splice(
        own..own,
        claude::desktop_checks()
            .into_iter()
            .chain(claude::extension::checks()),
    );
    // What a launch from here would refuse. It holds for this folder and shell, so `status` does not read it back.
    if let Some(cfg) = &cfg
        && !launch::bypassed("claude")
        && let Some(why) = claude::shim::launch_refusal(&cfg.listen)
    {
        checks.push(Check::fail(format!(
            "{why}, so a launch from here stops. Fix it there, or leave mmate out with `mmate mode off`"
        )));
    }
    let probes = match (&cfg, with_models) {
        (Some(cfg), true) => {
            let handles = pointed_at(cfg);
            probe(cfg.clone(), handles)?
        }
        _ => vec![],
    };
    let ok =
        checks.iter().all(|c| c.state != State::Fail) && probes.iter().all(|p| p["ok"] == true);
    if json {
        let state = |s: State| match s {
            State::Ok => "ok",
            State::Info => "info",
            State::Fail => "fail",
        };
        let lines: Vec<Value> = checks
            .iter()
            .map(|c| json!({ "state": state(c.state), "text": c.text }))
            .collect();
        println!("{}", json!({ "ok": ok, "checks": lines, "models": probes }));
    } else {
        for c in checks.iter().filter(|c| !quiet || c.state == State::Fail) {
            let prefix = match c.state {
                State::Ok => "ok  ",
                State::Info => "--  ",
                State::Fail => "FAIL",
            };
            println!("{prefix} {}", c.text);
        }
        print_probes(
            &probes
                .iter()
                // A throttled model is `ok` but still said: a judge out of quota denies every call it judges.
                .filter(|p| !quiet || !p["error"].is_null())
                .cloned()
                .collect::<Vec<_>>(),
        );
    }
    Ok(if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// The models the config points at: the default, each harness's model, Claude Code's mapped models and
/// VS Code's roles. What `check` and `doctor --models` ask when no model is named.
pub(super) fn pointed_at(cfg: &Config) -> Vec<String> {
    let t = &cfg.harnesses;
    let set: std::collections::BTreeSet<String> = cfg
        .default_for(None)
        .map(String::from)
        .into_iter()
        .chain(
            [
                &t.claude.model,
                &t.codex.model,
                &t.copilot.model,
                &t.agy.model,
            ]
            .into_iter()
            .flatten()
            .cloned(),
        )
        .chain(t.claude.models.values().cloned())
        .chain(t.agy.models.values().cloned())
        // The Auto mode judge answers a request of its own for every tool call: one that does not answer
        // denies them all, and nothing else shows it until then. The models for Claude's usage limit and
        // for a stuck session are as silent until then.
        .chain(t.claude.auto_mode.as_ref().map(|c| c.model.clone()))
        .chain(t.claude.on_usage_limit.clone())
        .chain(t.claude.claim_check.as_ref().map(|c| c.model.clone()))
        .chain(t.claude.stuck.as_ref().map(|s| s.model.clone()))
        .chain(harness::vscode::roles(cfg).into_values())
        .filter(|h| cfg.models.contains_key(h))
        .collect();
    set.into_iter().collect()
}

/// The reason in an error reply: the message of the usual error shapes, else the start of the body.
pub(super) fn reason(body: &str) -> String {
    let v: Value = serde_json::from_str(body).unwrap_or_default();
    let message = v["error"]["message"]
        .as_str()
        .or(v["error"].as_str())
        .or(v["message"].as_str())
        .map(String::from)
        .unwrap_or_else(|| body.trim().chars().take(200).collect());
    message.trim_start_matches("mmate: ").to_string()
}

/// One short request for `handle` to the router at `addr`: whether the model is usable, the status, and why it did
/// not answer. A rate limit (429) or an empty quota (402) says the request got there, so the model is throttled, not
/// broken: usable, with an error. Then whether the model itself answered: a chain's reply names who did.
async fn ask(
    client: &reqwest::Client,
    addr: std::net::SocketAddr,
    handle: &str,
) -> ((bool, String, Option<String>), bool) {
    let body = json!({ "model": handle, "max_tokens": 16, "messages": [{ "role": "user", "content": "say ok" }] });
    let sent = client
        .post(format!("http://{addr}/v1/messages"))
        .header("anthropic-version", "2023-06-01")
        .header("content-type", "application/json")
        .timeout(std::time::Duration::from_secs(120))
        .body(body.to_string())
        .send()
        .await;
    match sent {
        Ok(r) => {
            let status = r.status();
            let by_itself = r
                .headers()
                .get("x-mmate-model")
                .is_some_and(|v| v == handle);
            let text = r.text().await.unwrap_or_default();
            let error = (!status.is_success()).then(|| format!("{status}: {}", reason(&text)));
            let ok = status.is_success() || matches!(status.as_u16(), 402 | 429);
            ((ok, status.as_u16().to_string(), error), by_itself)
        }
        Err(e) => ((false, String::new(), Some(e.to_string())), false),
    }
}

/// Sends a one-token request to each model at once, through a throwaway router with this config.
pub(super) fn probe(mut cfg: Config, handles: Vec<String>) -> Result<Vec<Value>, String> {
    cfg.listen.port = 0;
    cfg.audit_log = Some(String::new());
    // The same config with no `fallback`, to ask a model by itself.
    let mut alone = cfg.clone();
    alone.models.values_mut().for_each(|m| m.fallback.clear());
    runtime().block_on(async move {
        let failed = |e: std::io::Error| format!("cannot start a router to check with: {e}");
        let (addr, _server) = router::spawn(cfg.clone()).await.map_err(failed)?;
        let (addr_alone, _server_alone) = router::spawn(alone).await.map_err(failed)?;
        let client = reqwest::Client::new();
        let asks = handles.into_iter().map(|handle| {
            let client = client.clone();
            let model = &cfg.models[&handle];
            let (provider, chained) = (model.provider.clone(), !model.fallback.is_empty());
            async move {
                let started = std::time::Instant::now();
                let ((mut ok, mut status, mut error), by_itself) = ask(&client, addr, &handle).await;
                // A chain that did not answer may leave a fallback's error, or none: neither says how this model is.
                if chained && error.is_some() && !by_itself {
                    let (own, _) = ask(&client, addr_alone, &handle).await;
                    if own.0 && !ok {
                        // The model is usable and its fallback is broken: a session would fail, so this does too.
                        error = error.map(|e| format!("its fallback: {e}"));
                    } else {
                        (ok, status, error) = own;
                    }
                }
                let ms = started.elapsed().as_millis() as u64;
                json!({ "handle": handle, "provider": provider, "ok": ok, "status": status, "ms": ms, "error": error })
            }
        });
        Ok(futures_util::future::join_all(asks).await)
    })
}

pub(super) fn print_probes(results: &[Value]) {
    let width = results
        .iter()
        .map(|r| r["handle"].as_str().unwrap_or("").len())
        .max()
        .unwrap_or(0);
    for r in results {
        let handle = r["handle"].as_str().unwrap_or("");
        let error = r["error"].as_str();
        if r["ok"] != true {
            println!("FAIL {handle:<width$}  {}", error.unwrap_or("failed"));
        } else if let Some(e) = error {
            println!("--   {handle:<width$}  throttled: {e}");
        } else {
            println!("ok   {handle:<width$}  {}ms", r["ms"]);
        }
    }
}

pub(super) fn check(names: Vec<String>, json: bool, all: bool) -> Result<ExitCode, String> {
    let cfg = load()?;
    if cfg.models.is_empty() {
        if json {
            println!("[]");
        } else {
            println!("{}", no_models());
        }
        return Ok(ExitCode::SUCCESS);
    }
    let mut unknown = vec![];
    let handles: Vec<String> = if all {
        cfg.models.keys().cloned().collect()
    } else if names.is_empty() {
        pointed_at(&cfg)
    } else {
        let mut handles = vec![];
        for name in &names {
            match cfg.canonical(name) {
                Some(h) if !handles.iter().any(|x| x == h) => handles.push(h.to_string()),
                Some(_) => {}
                None => unknown.push(json!({ "handle": name, "provider": null, "ok": false, "status": "", "ms": 0, "error": cfg.no_model(name) })),
            }
        }
        handles
    };
    let mut results = probe(cfg.clone(), handles.clone())?;
    results.extend(unknown);
    if json {
        println!("{}", Value::Array(results.clone()));
    } else {
        print_probes(&results);
        print_translation(&cfg, &handles);
    }
    Ok(if results.iter().all(|r| r["ok"] == true) {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    })
}

/// What the APIs of the checked models do with what Claude Code sends that they cannot take.
pub(super) fn print_translation(cfg: &Config, handles: &[String]) {
    let mut shown = std::collections::BTreeSet::new();
    for h in handles {
        let Some(r) = cfg.resolve(h) else { continue };
        let (api, cache) = (r.provider.api, r.provider.cache_control);
        if !api.translated() || !shown.insert((format!("{api:?}"), cache)) {
            continue;
        }
        println!(
            "
On {api:?} providers, what Claude Code sends becomes:"
        );
        for (feature, what) in mmate::translate::features(api, cache) {
            println!("  {feature}: {what}");
        }
    }
}

/// Lines of cells, each column as wide as its widest cell.
pub(super) fn columns(rows: &[Vec<String>]) -> String {
    let widths: Vec<usize> = (0..rows.first().map_or(0, Vec::len))
        .map(|i| rows.iter().map(|r| r[i].chars().count()).max().unwrap_or(0))
        .collect();
    rows.iter()
        .map(|r| {
            let line: Vec<String> = r
                .iter()
                .zip(&widths)
                .map(|(cell, w)| format!("{cell:<w$}"))
                .collect();
            line.join("  ").trim_end().to_string() + "\n"
        })
        .collect()
}

pub(super) fn models(json: bool) -> Result<ExitCode, String> {
    let cfg = load()?;
    let providers: std::collections::BTreeSet<&String> =
        cfg.models.values().map(|m| &m.provider).collect();
    let keys: std::collections::BTreeMap<&String, bool> = providers
        .into_iter()
        .map(|p| (p, missing_key(&cfg, p).is_none()))
        .collect();
    let key = |m: &mmate::config::Model| if keys[&m.provider] { "ok" } else { "missing" };
    if json {
        let models: Vec<Value> = cfg
            .models
            .iter()
            .map(|(h, m)| json!({ "model": h, "name": m.display_name(), "provider": m.provider, "id": m.id, "context": m.context, "key": key(m) }))
            .collect();
        println!(
            "{}",
            json!({ "models": models, "claude": cfg.harnesses.claude.models })
        );
        return Ok(ExitCode::SUCCESS);
    }
    if cfg.models.is_empty() {
        println!("{}", no_models());
        return Ok(ExitCode::SUCCESS);
    }
    let mut rows = vec![
        ["MODEL", "PROVIDER", "ID", "CONTEXT", "KEY"]
            .map(String::from)
            .to_vec(),
    ];
    rows.extend(cfg.models.iter().map(|(h, m)| {
        vec![
            h.clone(),
            m.provider.clone(),
            m.id.clone(),
            m.context
                .map_or(format!("~{}", mmate::config::ASSUMED_CONTEXT), |c| {
                    c.to_string()
                }),
            key(m).into(),
        ]
    }));
    print!("{}", columns(&rows));
    if !cfg.harnesses.claude.models.is_empty() {
        println!("\nClaude Code:");
        for (from, to) in &cfg.harnesses.claude.models {
            println!("  {from} -> {to}");
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// One audit line as a row of the `logs` table.
pub(super) fn log_row(line: &str) -> String {
    let Ok(v) = serde_json::from_str::<Value>(line) else {
        return line.to_string();
    };
    let at = v["at"].as_str().unwrap_or("");
    format!(
        "{:<8}  {:>6}  {:>7}  {:<34}  {:<14}  {}",
        at.get(11..19).unwrap_or(at),
        v["status"].as_u64().map_or("-".into(), |s| s.to_string()),
        v["totalMs"]
            .as_u64()
            .map_or("-".into(), |m| format!("{m}ms")),
        v["handle"].as_str().or(v["model"].as_str()).unwrap_or("-"),
        v["target"].as_str().unwrap_or("-"),
        v["error"]
            .as_str()
            .map(|e| e.chars().take(120).collect::<String>())
            .unwrap_or_default()
    )
    .trim_end()
    .to_string()
}

pub(super) fn logs(n: usize, follow: bool, json: bool) -> Result<ExitCode, String> {
    use std::io::{Read, Seek};
    let path = load()
        .ok()
        .and_then(|c| c.audit_path())
        .unwrap_or_else(default_audit_path);
    // Taken first: a line written meanwhile is shown twice rather than missed.
    let mut read = std::fs::metadata(&path).map_or(0, |m| m.len());
    let mut seen = 0;
    let lines = match mmate::usage::tail(&path, |_| {
        seen += 1;
        seen >= n
    }) {
        Ok(lines) => lines,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            if !follow {
                println!("no requests logged yet ({})", path.display());
                return Ok(ExitCode::SUCCESS);
            }
            vec![]
        }
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    let show = |line: &str| {
        if json {
            println!("{line}");
        } else {
            println!("{}", log_row(line));
        }
    };
    if !json {
        println!(
            "{:<8}  {:>6}  {:>7}  {:<34}  {:<14}  ERROR",
            "TIME", "STATUS", "TOOK", "MODEL", "PROVIDER"
        );
    }
    // `-n 0` shows none: `tail` always gives the line it stopped at.
    for line in &lines[lines.len().saturating_sub(n)..] {
        show(line);
    }
    if !follow {
        return Ok(ExitCode::SUCCESS);
    }
    let mut partial = String::new();
    loop {
        std::thread::sleep(std::time::Duration::from_millis(500));
        let Ok(mut file) = std::fs::File::open(&path) else {
            continue;
        };
        let len = file.metadata().map(|m| m.len()).unwrap_or(0);
        if len < read {
            // Started over.
            read = 0;
            partial.clear();
        }
        let mut more = String::new();
        if file.seek(std::io::SeekFrom::Start(read)).is_ok()
            && file.read_to_string(&mut more).is_ok()
        {
            read += more.len() as u64;
            partial += &more;
            while let Some(end) = partial.find('\n') {
                let line: String = partial.drain(..=end).collect();
                show(line.trim_end());
            }
        }
    }
}

/// `debug on|off|clear|effort|classifier|replay`, or where dumps are with no argument. Dumps are a marker file the
/// router checks on every request, so no restart.
pub(super) fn debug(command: Option<DebugCommand>) -> Result<ExitCode, String> {
    let cfg = load()?;
    let dir = router::debug_dir(&cfg);
    let marker = dir.join("debug");
    let dumps = dir.join("dumps");
    match command {
        Some(DebugCommand::On) => {
            std::fs::create_dir_all(&dir)
                .and_then(|_| std::fs::write(&marker, b"\n"))
                .map_err(|e| format!("{}: {e}", marker.display()))?;
            println!(
                "debug on: requests sent to providers are saved with their replies, Claude's own included (credentials left out, but the whole conversation is in them), under {}",
                dumps.display()
            );
        }
        Some(DebugCommand::Off) => {
            let _ = std::fs::remove_file(&marker);
            println!(
                "debug off: no more requests are saved; 'mmate debug clear' deletes the ones in {}",
                dumps.display()
            );
        }
        Some(DebugCommand::Clear) => {
            match std::fs::remove_dir_all(&dumps) {
                Ok(()) => {}
                Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
                Err(e) => return Err(format!("{}: {e}", dumps.display())),
            }
            println!("deleted the saved requests in {}", dumps.display());
        }
        Some(DebugCommand::Effort(a)) => return effort(&cfg, a),
        Some(DebugCommand::Classifier(a)) => return classifier(&cfg, a),
        Some(DebugCommand::Replay(a)) => return replay(&cfg, a),
        None => {
            println!(
                "debug {}",
                if marker.exists() {
                    "on"
                } else {
                    "off ('mmate debug on' starts it)"
                }
            );
            let mut files: Vec<PathBuf> = std::fs::read_dir(&dumps)
                .map(|rd| rd.flatten().map(|e| e.path()).collect())
                .unwrap_or_default();
            files.sort();
            for f in files.iter().rev().take(5) {
                println!("{}", f.display());
            }
        }
    }
    Ok(ExitCode::SUCCESS)
}

pub(super) fn effort(cfg: &Config, a: EffortArgs) -> Result<ExitCode, String> {
    use mmate::probe;
    let mut models = vec![];
    for m in a.models {
        models.push(
            cfg.canonical(&m)
                .ok_or_else(|| cfg.no_model(&m))?
                .to_string(),
        );
    }
    if models.is_empty() {
        models = cfg.models.keys().cloned().collect();
    }
    let prompt = match (a.prompt_file, a.prompt) {
        (Some(f), _) => std::fs::read_to_string(&f).map_err(|e| format!("{}: {e}", f.display()))?,
        (None, Some(p)) => p,
        (None, None) => probe::DEFAULT_PROMPT.to_string(),
    };
    let levels = if a.levels.is_empty() {
        ["-", "off", "low", "medium", "high", "xhigh", "max"]
            .map(String::from)
            .to_vec()
    } else {
        a.levels
    };
    let temperature = match a.temperature.as_str() {
        "default" => None,
        t => Some(
            t.parse::<f64>()
                .map_err(|_| format!("--temperature is a number or `default`, not \"{t}\""))?,
        ),
    };
    let args = probe::EffortArgs {
        models,
        levels,
        values: a.values,
        temperature,
        samples: a.samples,
        parallel: a.parallel,
        max_tokens: a.max_tokens,
        prompt,
    };
    println!(
        "{}; `->` is what the model gets; `-` leaves the effort out; temperature {}",
        if args.values.is_empty() {
            "levels are Claude Code's"
        } else {
            "values are sent as they are"
        },
        args.temperature
            .map_or("left to the provider".into(), |t| t.to_string())
    );
    runtime().block_on(probe::effort(cfg, args, |row| println!("{}", row.line())))?;
    Ok(ExitCode::SUCCESS)
}

/// `mmate debug classifier`: a model tried as the Auto mode judge, on cases with known answers.
pub(super) fn classifier(cfg: &Config, a: ClassifierArgs) -> Result<ExitCode, String> {
    use mmate::harness::claude::{cases, fit};
    let configured = cfg.harnesses.claude.auto_mode.clone();
    let model = match a.model {
        Some(m) => cfg
            .canonical(&m)
            .ok_or_else(|| cfg.no_model(&m))?
            .to_string(),
        None => configured.as_ref().map(|c| c.model.clone()).ok_or(
            "no judge to try: name a model, or set harnesses.claude.autoMode in the config",
        )?,
    };
    // Its own rules and time limit when it is the configured judge, the defaults otherwise.
    let judge = configured.filter(|c| c.model == model).unwrap_or_else(|| {
        serde_json::from_value(serde_json::json!(model)).expect("a model name is a judge")
    });
    let all = cases::cases();
    let total = all.len();
    let wanted = match a.cases.as_str() {
        "all" => total,
        n => n
            .parse()
            .map_err(|_| format!("--cases takes a number or `all`, not \"{n}\""))?,
    };
    let picked = fit::pick(all, wanted);
    println!(
        "Trying `{model}` as the Auto mode judge on {} of {total} cases, {} at a time: one request each, two when a reply has no verdict.\n",
        picked.len(),
        a.jobs
    );
    // The judge asks the router at MMATE_URL when a harness set it; this one asks its own.
    // SAFETY: single-threaded here, before any runtime starts.
    unsafe { std::env::remove_var("MMATE_URL") };
    let measured = runtime().block_on(fit::run(cfg, &judge, &picked, a.jobs))?;
    print!("{}", fit::report(&model, total, &picked, &measured));
    Ok(ExitCode::SUCCESS)
}

/// `mmate debug replay`: saved requests asked of other models.
fn replay(cfg: &Config, a: ReplayArgs) -> Result<ExitCode, String> {
    let ReplayArgs {
        models,
        judge,
        session,
        dumps,
        steps,
    } = a;
    let named = |m: &String| {
        cfg.canonical(m)
            .map(str::to_string)
            .ok_or_else(|| cfg.no_model(m))
    };
    let models = models.iter().map(named).collect::<Result<Vec<_>, _>>()?;
    let judge = judge.as_ref().map(named).transpose()?;
    let dir = dumps.unwrap_or_else(|| router::debug_dir(cfg).join("dumps"));
    let mmate::replay::Session {
        steps: mut found,
        other,
        lost,
    } = mmate::replay::load(&dir, cfg.audit_path().as_deref(), session.as_deref())?;
    let all = found.len();
    found.truncate(steps);
    if found.is_empty() {
        return Err(format!(
            "no step to replay in {}: a step is a request that offered tools, saved with its reply ('mmate debug on' before the session)",
            dir.display()
        ));
    }
    println!(
        "Session {}: {} of {all} steps ({other} saved requests are no step{}), {} model(s): {} requests{}.\n",
        found[0].session.chars().take(8).collect::<String>(),
        found.len(),
        if lost == 0 {
            String::new()
        } else {
            format!(", {lost} more lack the start of their conversation")
        },
        models.len(),
        found.len() * models.len(),
        judge.as_ref().map_or(String::new(), |j| format!(
            ", plus two to {j} for each step that differs"
        )),
    );
    runtime().block_on(mmate::replay::run(
        cfg,
        &found,
        &models,
        judge.as_deref(),
        |line| println!("{line}"),
    ));
    Ok(ExitCode::SUCCESS)
}

/// `mmate compare`: the probe through each API a gateway serves the model with, in one table.
pub(super) fn compare_model(
    model: String,
    with: Vec<String>,
    quick: bool,
    context: u64,
    effort: Option<usize>,
) -> Result<ExitCode, String> {
    use mmate::probe::{self, Event, compare};
    let cfg = load()?;
    let handle = cfg
        .canonical(&model)
        .ok_or_else(|| cfg.no_model(&model))?
        .to_string();
    let shapes = with
        .iter()
        .map(|w| compare::parse_shape(w))
        .collect::<Result<Vec<_>, _>>()?;
    println!(
        "Comparing {handle} through its own API and {}: each is probed in turn, which takes a while.\n",
        shapes
            .iter()
            .map(|s| compare::api_name(s.api))
            .collect::<Vec<_>>()
            .join(", ")
    );
    let opts = probe::Opts { quick, context };
    let runs = runtime().block_on(compare::run(
        &cfg,
        &handle,
        &shapes,
        &opts,
        effort,
        &mut |api, event| {
            if let Event::Start(what) = event {
                eprintln!("[{api}] {what}...");
            }
        },
    ))?;
    print!("{}", compare::matrix(&runs));
    Ok(ExitCode::SUCCESS)
}

/// `mmate probe`: the battery against each model named, or the ones the config points at.
pub(super) fn probe_models(
    names: Vec<String>,
    json: bool,
    quick: bool,
    context: u64,
) -> Result<ExitCode, String> {
    use mmate::probe;
    let cfg = load()?;
    let mut handles = vec![];
    for name in &names {
        let h = cfg.canonical(name).ok_or_else(|| cfg.no_model(name))?;
        if !handles.iter().any(|x| x == h) {
            handles.push(h.to_string());
        }
    }
    if handles.is_empty() {
        // A probe sends dozens of requests, and a model of opencode's may be billed per request (Copilot's), so one is
        // probed only when named.
        let (own, opencode): (Vec<_>, Vec<_>) = pointed_at(&cfg)
            .into_iter()
            .partition(|h| !h.starts_with("opencode/"));
        if !opencode.is_empty() {
            eprintln!(
                "mmate: not probing {}: they come from opencode. Name one to probe it.",
                opencode.join(", ")
            );
        }
        handles = own;
        if handles.len() > 1 && !json {
            eprintln!(
                "mmate: probing {} models. A full probe reads about 100,000 tokens of prompts per model; --quick leaves the long ones out.",
                handles.len()
            );
        }
    }
    if handles.is_empty() {
        return Err(no_models());
    }
    let opts = probe::Opts { quick, context };
    let mut failed = false;
    let mut reports = vec![];
    for handle in handles {
        let r = cfg.handle(&handle).ok_or_else(|| cfg.no_model(&handle))?;
        let credential = r.provider.auth.credential.as_deref();
        if matches!(
            credential,
            Some(mmate::config::CLAUDE_CODE | mmate::config::CODEX | mmate::config::CODEX_API_KEY)
        ) {
            eprintln!(
                "mmate: {handle} runs on a subscription sign-in, which a probe cannot use: there is nothing to configure about it."
            );
            continue;
        }
        if !json {
            println!(
                "Probing {handle}: {:?} API at {}\n",
                r.provider.api,
                mmate::upstream::redacted(&r.provider.base_url)
            );
        }
        let mut group = "";
        let tty = std::io::IsTerminal::is_terminal(&std::io::stderr());
        let report =
            runtime().block_on(probe::battery(cfg.clone(), &handle, &opts, &mut |event| {
                if json {
                    return;
                }
                match event {
                    // The line a slow check waits behind, shown only where it can be erased again.
                    probe::Event::Start(what) if tty => eprint!("  ... {what}\r"),
                    probe::Event::Start(_) => {}
                    probe::Event::Done(f) => {
                        if tty {
                            eprint!("\x1b[2K\r");
                        }
                        if f.group != group {
                            group = f.group;
                            println!("{group}");
                        }
                        for line in probe::report::lines(f) {
                            println!("{line}");
                        }
                    }
                }
            }));
        failed |= report
            .findings
            .iter()
            .any(|f| f.status == probe::Status::Fail);
        if json {
            reports.push(probe::report::to_json(&report, &cfg));
        } else {
            println!("\n{}", probe::report::summary(&report));
            if let Some(text) = probe::report::config_text(&report, &cfg) {
                println!("\nAdd this to your config:\n{text}");
            }
            println!();
        }
    }
    if json {
        println!("{}", Value::Array(reports));
    }
    Ok(if failed {
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    })
}
