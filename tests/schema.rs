use mmate::config::Config;

/// `schema/config.schema.json` is what editors use to check a config. Regenerate it with `UPDATE_SCHEMA=1 cargo test --test schema`.
#[test]
fn the_json_schema_matches_the_config_types() {
    let mut schema = serde_json::to_value(schemars::schema_for!(Config)).unwrap();
    schema["title"] = "mmate config".into();
    // The config is JSONC. These are VS Code's own keywords: without them it flags every comment and
    // trailing comma in the file as a problem.
    schema["allowComments"] = true.into();
    schema["allowTrailingCommas"] = true.into();
    let text = serde_json::to_string_pretty(&schema).unwrap() + "\n";
    let path = concat!(env!("CARGO_MANIFEST_DIR"), "/schema/config.schema.json");
    if std::env::var_os("UPDATE_SCHEMA").is_some() {
        std::fs::write(path, &text).unwrap();
    }
    assert_eq!(
        std::fs::read_to_string(path)
            .unwrap_or_default()
            .replace("\r\n", "\n"),
        text,
        "run with UPDATE_SCHEMA=1 to regenerate"
    );
}

#[test]
// TODO: remove the ignore once the README shows the v2 config (docs rewrite, wave 2 of the redesign).
#[ignore = "the README still shows the old config shape"]
fn the_readme_example_is_a_valid_config() {
    let readme = std::fs::read_to_string(concat!(env!("CARGO_MANIFEST_DIR"), "/README.md"))
        .unwrap()
        .replace("\r\n", "\n");
    let block = readme
        .split("```jsonc\n")
        .nth(1)
        .and_then(|r| r.split("```").next())
        .unwrap();
    Config::parse(block).unwrap();
}
