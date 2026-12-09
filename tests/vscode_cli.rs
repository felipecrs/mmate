//! `mmate vscode settings`: the settings the extension writes, printed for a dotfiles repository or applied to a
//! `settings.json`, from the same computation the extension uses.

use serde_json::Value;
use std::process::Command;

const MMATE: &str = env!("CARGO_BIN_EXE_mmate");

fn setup() -> (std::path::PathBuf, std::path::PathBuf) {
    let dir = std::env::temp_dir().join(format!("mmate-vscli-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let config = dir.join("config.jsonc");
    std::fs::write(
        &config,
        r#"{ "harnesses": { "codex": { "login": false } },
             "custom": { "providers": { "gw": { "format": "anthropic", "baseUrl": "http://x" } },
               "models": { "big": { "provider": "gw", "id": "claude-opus-4-8", "name": "Big" },
                           "quick": { "provider": "gw", "id": "claude-haiku-4-5" } } } }"#,
    )
    .unwrap();
    (dir, config)
}

fn run(config: &std::path::Path, args: &[&str]) -> std::process::Output {
    Command::new(MMATE)
        .arg("vscode")
        .args(args)
        .env("MMATE_CONFIG", config)
        .env("MMATE_STATE", config.parent().unwrap())
        .output()
        .unwrap()
}

#[test]
fn the_settings_are_printed_as_json_and_applied_to_a_file_with_its_comments_kept() {
    let (dir, config) = setup();
    let out = run(&config, &["settings", "--json"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let printed: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(
        printed["github.copilot.chat.askAgent.model"],
        "Big (gw) (mmate)"
    );
    assert_eq!(printed["mmate.completions.model"], "custom/quick");
    assert_eq!(
        printed["github.copilot.chat.modelCapabilityOverrides"]["custom/big"]["family"],
        "claude-opus-4.8"
    );

    let file = dir.join("settings.json");
    std::fs::write(&file, "{\n  // mine\n  \"editor.fontSize\": 14\n}\n").unwrap();
    let applied = run(
        &config,
        &["settings", "--apply", "--file", file.to_str().unwrap()],
    );
    assert!(
        applied.status.success(),
        "{}",
        String::from_utf8_lossy(&applied.stderr)
    );
    let text = std::fs::read_to_string(&file).unwrap();
    assert!(text.contains("// mine"), "{text}");
    let v: Value = jsonc_parser::parse_to_serde_value(&text, &Default::default()).unwrap();
    assert_eq!(v["editor.fontSize"], 14);
    assert_eq!(v["github.copilot.chat.askAgent.model"], "Big (gw) (mmate)");
    // Applying again says nothing changed.
    let again = run(
        &config,
        &["settings", "--apply", "--file", file.to_str().unwrap()],
    );
    assert!(String::from_utf8_lossy(&again.stdout).contains("0 settings changed"));
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn without_models_there_is_nothing_to_recommend() {
    let dir = std::env::temp_dir().join(format!("mmate-vscli-empty-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let config = dir.join("config.jsonc");
    std::fs::write(
        &config,
        r#"{ "harnesses": { "codex": { "login": false } } }"#,
    )
    .unwrap();
    let out = run(&config, &["settings", "--json"]);
    assert!(!out.status.success());
    assert!(String::from_utf8_lossy(&out.stderr).contains("nothing to recommend"));
    let _ = std::fs::remove_dir_all(&dir);
}
