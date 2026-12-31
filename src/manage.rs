use super::*;

pub(super) fn mode(
    route: Option<ModeArg>,
    harness: Option<String>,
    session: Option<String>,
    clear: bool,
) -> Result<ExitCode, String> {
    use mmate::mode::{self, Mode};
    let (harness, session) = (harness.as_deref(), session.as_deref());
    // What the choice applies to, in words.
    let scope = match (session, harness) {
        (Some(s), _) => format!("session {s}"),
        (None, Some(h)) => format!("every {h} session"),
        (None, None) => "every session".to_string(),
    };
    if clear {
        mode::set(None, harness, session)?;
        let now = mode::effective(harness.unwrap_or("claude"), None).name();
        println!("cleared the choice for {scope}; it follows the default ({now})");
        return Ok(ExitCode::SUCCESS);
    }
    let Some(route) = route else {
        println!(
            "{}",
            mode::effective(harness.unwrap_or("claude"), session).name()
        );
        return Ok(ExitCode::SUCCESS);
    };
    let m = match route {
        ModeArg::On => Mode::On,
        ModeArg::Native => Mode::Native,
        ModeArg::Off => Mode::Off,
    };
    mode::set(Some(m), harness, session)?;
    println!(
        "{} for {scope}{}",
        m.name(),
        if session.is_none() {
            " (a session or harness with its own choice keeps it)"
        } else {
            ""
        }
    );
    Ok(ExitCode::SUCCESS)
}

pub(super) fn auth_command(command: AuthCommand) -> Result<ExitCode, String> {
    match command {
        AuthCommand::List => {
            let list = auth::load()?;
            if list.is_empty() {
                println!(
                    "no credentials stored; 'mmate auth add NAME' stores a key, 'mmate auth login console' signs in to Anthropic Console"
                );
                return Ok(ExitCode::SUCCESS);
            }
            let file = auth::path().display().to_string();
            let mut rows = vec![
                ["NAME", "ORGANIZATION", "KEY", "KEPT IN"]
                    .map(String::from)
                    .to_vec(),
            ];
            let mut unreadable = Vec::new();
            for (name, c) in list {
                let key = match auth::secret(&c) {
                    Ok(key) => masked(&key),
                    Err(e) => {
                        unreadable.push(format!("{name}: {e}"));
                        "unreadable".into()
                    }
                };
                let place = match c.keychain {
                    Some(_) => keychain::STORE.to_string(),
                    None => file.clone(),
                };
                rows.push(vec![name, c.organization.unwrap_or_default(), key, place]);
            }
            print!("{}", columns(&rows));
            for line in unreadable {
                println!("{line}");
            }
        }
        AuthCommand::Keychain { action: None } => {
            let (file, store) = (auth::path().display().to_string(), keychain::STORE);
            match auth::keychain_choice()? {
                Some(false) => println!(
                    "off: keys are kept in {file}; 'mmate auth keychain on' moves them to the {store}"
                ),
                Some(true) => match keychain::check() {
                    Ok(()) => println!("on: keys are kept in the {store}"),
                    Err(e) => return Err(format!("on, but the {store} cannot be used here: {e}")),
                },
                None => match keychain::usable() {
                    Ok(()) => println!(
                        "on by default: keys go to the {store}; 'mmate auth keychain off' keeps them in {file}"
                    ),
                    Err(e) => println!(
                        "on by default, but the {store} cannot be used here ({e}): new keys are kept in {file}"
                    ),
                },
            }
        }
        AuthCommand::Keychain {
            action: Some(action),
        } => {
            let on = matches!(action, OnOff::On);
            let moved = auth::set_keychain(on)?;
            let place = match on {
                true => format!("the {}", keychain::STORE),
                false => auth::path().display().to_string(),
            };
            println!(
                "{}: new keys are kept in {place}{}",
                if on { "on" } else { "off" },
                match moved.is_empty() {
                    true => String::new(),
                    false => format!("; moved there: {}", moved.join(", ")),
                }
            );
        }
        AuthCommand::Add { name, key } => {
            let key = match key {
                Some(key) => key,
                None => {
                    eprint!("paste the API key for \"{name}\": ");
                    let _ = std::io::Write::flush(&mut std::io::stderr());
                    let mut line = String::new();
                    match std::io::stdin().read_line(&mut line) {
                        Ok(0) => return Err("no key on stdin".into()),
                        Ok(_) => line,
                        Err(e) => return Err(e.to_string()),
                    }
                }
            };
            let key = auth::valid_key(&key)?;
            auth::save(&name, auth::from_key(key))?;
            // What the last `doctor` found about keys is out of date now.
            let _ = std::fs::remove_file(cache_file());
            println!(
                "stored credential \"{name}\" {} in {}",
                masked(key),
                auth::place(&name)
            );
            println!("point a provider at it with \"auth\": {{ \"credential\": \"{name}\" }}");
        }
        AuthCommand::Remove { name } => {
            if !auth::remove(&name)? {
                return Err(format!(
                    "no credential named \"{name}\"; 'mmate auth list' shows them"
                ));
            }
            println!("removed credential \"{name}\"");
        }
        AuthCommand::Login {
            service: Service::Console,
            name,
            manual,
            no_browser,
        } => {
            let done = runtime().block_on(auth::login(&name, manual, !no_browser))?;
            let _ = std::fs::remove_file(cache_file());
            println!(
                "signed in: credential \"{}\"{} stored in {}",
                done.name,
                done.organization
                    .map(|o| format!(" ({o})"))
                    .unwrap_or_default(),
                auth::place(&done.name)
            );
            println!(
                "point a provider at it with \"auth\": {{ \"credential\": \"{}\" }}",
                done.name
            );
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// The last four characters of a key, when it is long enough to keep the rest hidden.
pub(super) fn masked(key: &str) -> String {
    let n = key.chars().count();
    if n <= 8 {
        return "…".into();
    }
    format!("…{}", key.chars().skip(n - 4).collect::<String>())
}

/// `mmate vscode settings`: the settings the extension writes, for whoever keeps `settings.json` somewhere else.
pub(super) fn vscode_settings(
    json: bool,
    apply: bool,
    file: Option<PathBuf>,
) -> Result<ExitCode, String> {
    use harness::vscode::{apply_settings, settings, settings_files, settings_json};
    let cfg = load()?;
    let wanted = settings(&cfg);
    if wanted.is_empty() {
        return Err(format!("{}, so there is nothing to recommend", no_models()));
    }
    if apply {
        let files = file.map_or_else(settings_files, |f| vec![f]);
        if files.is_empty() {
            return Err("no VS Code settings.json found; name one with --file".into());
        }
        let mut code = ExitCode::SUCCESS;
        for file in files {
            match apply_settings(&file, &wanted) {
                Ok(n) => println!("{}: {n} settings changed", file.display()),
                Err(e) => code = fail(&e),
            }
        }
        return Ok(code);
    }
    if json {
        println!(
            "{}",
            serde_json::to_string_pretty(&settings_json(&wanted)).expect("json")
        );
    } else {
        for s in &wanted {
            println!("{} = {}", s.key, s.value);
        }
    }
    Ok(ExitCode::SUCCESS)
}

/// `install` and `uninstall`: each target named (all when none is), with the stand-in its path flag names.
pub(super) fn install(
    targets: &[Target],
    binary: Option<PathBuf>,
    from: Option<PathBuf>,
    vsix: Option<PathBuf>,
    extensions_dir: Option<PathBuf>,
    installing: bool,
) -> Result<ExitCode, String> {
    let verb = if installing { "install" } else { "uninstall" };
    for (flag, path, target) in [
        ("--binary", &binary, Target::Desktop),
        ("--from", &from, Target::Plugin),
        ("--vsix", &vsix, Target::Vscode),
        ("--extensions-dir", &extensions_dir, Target::ClaudeVscode),
    ] {
        if path.is_some() && !targets.contains(&target) {
            return Ok(usage(&format!(
                "{flag} is for 'mmate {verb} {}' only: name {} too",
                target.name(),
                target.name()
            )));
        }
    }
    let targets = if targets.is_empty() {
        Target::value_variants().to_vec()
    } else {
        targets.to_vec()
    };
    // The editor extension and the shims start this very file, not whatever name the PATH gives it.
    // A stand-in Desktop binary is a test of this file: what the real setup runs stays recorded.
    if installing && binary.is_none() {
        let _ = claude::shim::record_bin();
    }
    // What it found is out of date now.
    let _ = std::fs::remove_file(cache_file());
    let mut code = ExitCode::SUCCESS;
    for t in targets {
        let path = match t {
            Target::Desktop => binary.as_deref(),
            Target::Plugin => from.as_deref(),
            Target::Vscode => vsix.as_deref(),
            Target::ClaudeVscode => extensions_dir.as_deref(),
            Target::Shims | Target::Antigravity => None,
        };
        let h = harness::named(t.name()).expect("every target is a harness");
        let outcomes = if installing {
            h.install(path)
        } else {
            h.uninstall(path)
        };
        for o in outcomes {
            match o.result {
                Ok(done) => println!("{}: {}: {done}", t.name(), o.target),
                Err(e) => code = fail(&format!("{}: {}: {e}", t.name(), o.target)),
            }
        }
    }
    Ok(code)
}

/// The config `setup` writes: opencode's models when it is installed, and one example model to uncomment.
pub(super) fn starter_config(with_opencode: bool) -> String {
    format!(
        r#"{{
  "$schema": "https://raw.githubusercontent.com/felipecrs/mmate/master/schema/config.schema.json",
  // Models and credentials of your installed opencode. 'mmate opencode off' stops using them.
  "sources": {{ "opencode": {with_opencode} }},
  // Your own models. To use this example, store OpenRouter's key with 'mmate auth add openrouter',
  // uncomment the lines below, then run 'mmate check'.
  // "providers": {{
  //   "openrouter": {{ "api": "chat", "baseUrl": "https://openrouter.ai/api/v1", "auth": {{ "credential": "openrouter" }} }}
  // }},
  // "models": {{
  //   "big": {{ "provider": "openrouter", "id": "z-ai/glm-5", "name": "GLM-5", "context": 200000 }}
  // }},
  // "defaultModel": "big"
}}
"#
    )
}

/// The command for the shell this runs in that puts the shims first on the PATH, while none is.
pub(super) fn path_step() -> Option<String> {
    (launch::shim_dir().is_dir() && !launch::SHIM_TOOLS.into_iter().any(launch::shim_wins)).then(
        || {
            format!(
                "put the shims first on your PATH, so plain `claude` runs under mmate: {}",
                launch::path_command(&launch::shim_dir())
            )
        },
    )
}

/// `mmate setup`: what a new user would do by hand, shown first, then done once asked to. Safe to
/// run again: it only does what is missing.
pub(super) fn setup(yes: bool, dry_run: bool) -> Result<ExitCode, String> {
    use std::io::IsTerminal;
    let path = default_config_path();
    let with_opencode = mmate::opencode::version_of("opencode").is_some();
    let desktop: Vec<PathBuf> = claude::shim::find_binaries()
        .into_iter()
        .filter(|b| !claude::shim::routes(b))
        .collect();
    let extension = claude::extension::unrouted();
    let plugin = matches!(harness::plugin::installed(), Some(Ok(false)));
    let editors: Vec<&str> = harness::vscode::extension_in()
        .into_iter()
        .filter(|(_, has)| !has)
        .map(|(name, _)| name)
        .collect();
    let shims = launch::missing_shims();

    let mut plan = vec![];
    if !path.exists() {
        plan.push(format!(
            "write the config {} with an example model{}",
            path.display(),
            if with_opencode {
                ", using opencode's models"
            } else {
                ""
            }
        ));
    }
    for b in &desktop {
        plan.push(format!(
            "replace Claude Desktop's Claude Code with the shim: {}",
            b.display()
        ));
    }
    for b in &extension {
        plan.push(format!(
            "replace the Claude Code extension's binary with the shim: {}",
            b.display()
        ));
    }
    if plugin {
        plan.push("install the band (Claude Code plugin) with 'claude plugin install'".into());
    }
    if !editors.is_empty() {
        plan.push(format!(
            "install the VS Code extension into {}",
            editors.join(", ")
        ));
    }
    if !shims.is_empty() {
        plan.push(format!(
            "write shims for {} in {}",
            shims.join(", "),
            launch::shim_dir().display()
        ));
    }
    if plan.is_empty() {
        println!("Nothing to set up: everything is in place.");
    } else {
        println!("mmate setup will:");
        for step in &plan {
            println!("  - {step}");
        }
        if dry_run {
            return Ok(ExitCode::SUCCESS);
        }
        if !yes {
            if !std::io::stdin().is_terminal() {
                return Ok(usage(
                    "setup asks before it changes anything; run 'mmate setup --yes' to go ahead",
                ));
            }
            print!("Go ahead? [y/N] ");
            let _ = std::io::Write::flush(&mut std::io::stdout());
            let mut answer = String::new();
            let _ = std::io::stdin().read_line(&mut answer);
            if !matches!(answer.trim(), "y" | "Y" | "yes") {
                println!("Nothing changed.");
                return Ok(ExitCode::FAILURE);
            }
        }
    }

    let mut code = ExitCode::SUCCESS;
    if !path.exists() {
        path.parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .and_then(|()| std::fs::write(&path, starter_config(with_opencode)))
            .map_err(|e| format!("cannot write {}: {e}", path.display()))?;
        println!("config: {}: written", path.display());
    }
    let mut targets = vec![];
    if !desktop.is_empty() {
        targets.push(Target::Desktop);
    }
    if plugin {
        targets.push(Target::Plugin);
    }
    if !editors.is_empty() {
        targets.push(Target::Vscode);
    }
    if !extension.is_empty() {
        targets.push(Target::ClaudeVscode);
    }
    if !shims.is_empty() {
        targets.push(Target::Shims);
    }
    if !targets.is_empty() && install(&targets, None, None, None, None, true)? != ExitCode::SUCCESS
    {
        code = ExitCode::FAILURE;
    }
    if with_opencode && refresh(false).is_err() {
        code = ExitCode::FAILURE;
    }

    let cfg = load().ok();
    let mut next = vec![];
    if cfg.as_ref().is_none_or(|c| c.models.is_empty()) {
        next.push("store your provider's key: mmate auth add openrouter".to_string());
        next.push(format!(
            "add a model: uncomment the example in {}",
            path.display()
        ));
    }
    next.push("check your models: mmate check".into());
    next.push(
        "start a harness on them: mmate claude, mmate codex, mmate copilot or mmate agy".into(),
    );
    next.extend(path_step());
    println!("\nNext:");
    for (i, step) in next.iter().enumerate() {
        println!("  {}. {step}", i + 1);
    }
    Ok(code)
}

/// `mmate opencode on|off|status|refresh`.
pub(super) fn opencode(action: OpencodeAction, json: bool) -> Result<ExitCode, String> {
    let path = default_config_path();
    let on = match action {
        OpencodeAction::On => true,
        OpencodeAction::Off => false,
        OpencodeAction::Status => {
            let cfg = Config::load(&path).ok();
            let command = cfg.as_ref().and_then(mmate::opencode::command);
            let enabled = command.is_some();
            let version =
                mmate::opencode::version_of(&command.unwrap_or_else(|| "opencode".into()));
            if json {
                println!(
                    "{}",
                    json!({ "enabled": enabled, "installed": version.is_some(), "version": version })
                );
            } else {
                println!(
                    "{}",
                    match (enabled, version) {
                        (true, Some(v)) => format!(
                            "on: the models of opencode {v} are under opencode/ ('mmate opencode off' stops using them)"
                        ),
                        (true, None) =>
                            "on, but opencode is not on the PATH, so it adds no models".to_string(),
                        (false, Some(v)) => format!(
                            "off: opencode {v} is installed; 'mmate opencode on' uses its models"
                        ),
                        (false, None) => "off: opencode is not installed".to_string(),
                    }
                );
            }
            return Ok(ExitCode::SUCCESS);
        }
    };
    // Only a missing file starts empty: one that cannot be read must not be written over.
    let text = match std::fs::read_to_string(&path) {
        Ok(t) => t,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => "{}".into(),
        Err(e) => return Err(format!("cannot read {}: {e}", path.display())),
    };
    let new = mmate::opencode::set_enabled(&text, on)?;
    let _ = std::fs::remove_file(cache_file());
    if new != text {
        std::fs::write(&path, new).map_err(|e| format!("cannot write {}: {e}", path.display()))?;
    }
    println!("opencode's models are {}", if on { "on" } else { "off" });
    if on {
        refresh(false)
    } else {
        Ok(ExitCode::SUCCESS)
    }
}

/// Reads opencode's models and each provider's model list now: through the running router when there
/// is one, so it reloads its config, else into the files the next start uses.
pub(super) fn refresh(json: bool) -> Result<ExitCode, String> {
    let cfg = load()?;
    let url = format!("http://{}:{}/__refresh", cfg.listen.host, cfg.listen.port);
    let report = |answer: Value, through_router: bool| {
        if json {
            println!("{answer}");
        } else {
            if answer["opencode"] == true {
                println!("opencode's models reloaded");
            }
            for p in answer["providers"].as_array().into_iter().flatten() {
                match p["error"].as_str() {
                    Some(e) => println!(
                        "provider {}: {e} ({} models from the last list)",
                        p["provider"].as_str().unwrap_or("?"),
                        p["models"]
                    ),
                    None => println!(
                        "provider {}: {} models",
                        p["provider"].as_str().unwrap_or("?"),
                        p["models"]
                    ),
                }
            }
            if !through_router {
                println!("(no router is running: it reads these files at its next start)");
            }
        }
        if answer["providers"]
            .as_array()
            .into_iter()
            .flatten()
            .any(|p| !p["error"].is_null())
        {
            ExitCode::FAILURE
        } else {
            ExitCode::SUCCESS
        }
    };
    runtime().block_on(async {
        let sent = reqwest::Client::new()
            .post(&url)
            .timeout(std::time::Duration::from_secs(180))
            .send()
            .await;
        let direct = || async {
            let opencode = match mmate::opencode::command(&cfg) {
                Some(command) => {
                    mmate::opencode::refresh(&command).await?;
                    true
                }
                None => false,
            };
            // Reloaded from the files, so a provider added since the router started is included.
            let cfg = load()?;
            let providers: Vec<Value> = mmate::discover::refresh(&cfg, true)
                .await
                .iter()
                .map(|o| o.to_json())
                .collect();
            Ok::<_, String>(report(
                json!({ "ok": true, "opencode": opencode, "providers": providers }),
                false,
            ))
        };
        match sent {
            Ok(r) if r.status().is_success() => {
                let answer: Value =
                    serde_json::from_slice(&r.bytes().await.map_err(|e| e.to_string())?)
                        .map_err(|e| e.to_string())?;
                Ok(report(answer, true))
            }
            // Nothing is listening, or an older router without the route: update the files directly.
            Ok(r) if r.status().as_u16() != 404 => {
                Err(format!("the router answered {}", r.status()))
            }
            Ok(_) => direct().await,
            Err(e) if e.is_connect() => direct().await,
            Err(e) => Err(e.to_string()),
        }
    })
}
