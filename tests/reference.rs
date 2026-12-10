//! The key tables of the configuration reference are written from the config types, so a key's
//! description lives in one place: its doc comment. Regenerate them with
//! `UPDATE_SCHEMA=1 cargo test --test reference` (the same switch as the schema's).

use mmate::config::Config;
use serde_json::Value;

/// Properties of `$defs/<name>` as `key` / description rows. A property that is an object listed in
/// `flatten` becomes one row per field, named `property.field`.
fn rows(schema: &Value, name: &str, flatten: &[&str]) -> String {
    let mut out = String::from("| Key | Meaning |\n|-----|---------|\n");
    let def = &schema["$defs"][name];
    for (key, prop) in def["properties"].as_object().expect("properties") {
        let target = prop["$ref"].as_str().and_then(|r| r.rsplit('/').next());
        if flatten.contains(&key.as_str())
            && let Some(inner) = target.and_then(|t| schema["$defs"][t]["properties"].as_object())
        {
            for (field, p) in inner {
                out += &row(&format!("{key}.{field}"), p, schema);
            }
            continue;
        }
        out += &row(key, prop, schema);
    }
    out
}

fn row(key: &str, prop: &Value, schema: &Value) -> String {
    let own = prop["description"].as_str();
    let target = prop["$ref"]
        .as_str()
        .or_else(|| prop["anyOf"][0]["$ref"].as_str())
        .and_then(|r| r.rsplit('/').next());
    let text = own
        .or_else(|| target.and_then(|t| schema["$defs"][t]["description"].as_str()))
        .unwrap_or("")
        .replace('\n', " ")
        .replace('|', "\\|");
    format!("| `{key}` | {text} |\n")
}

#[test]
fn the_key_tables_of_the_reference_come_from_the_config_types() {
    let schema = serde_json::to_value(schemars::schema_for!(Config)).unwrap();
    let path = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/site/src/content/docs/reference/configuration.md"
    );
    let page = std::fs::read_to_string(path)
        .unwrap()
        .replace("\r\n", "\n");
    let mut out = String::new();
    let mut rest = page.as_str();
    while let Some(start) = rest.find("<!-- generated: ") {
        let (head, tail) = rest.split_at(start);
        let line_end = tail.find(" -->\n").expect("a marker ends with -->") + 5;
        let marker = &tail[..line_end];
        let args = marker
            .trim_start_matches("<!-- generated: ")
            .trim_end_matches(" -->\n");
        let (def, flatten) = args.split_once(' ').unwrap_or((args, ""));
        let flatten: Vec<&str> = flatten.split(',').filter(|f| !f.is_empty()).collect();
        let end = tail.find("<!-- /generated -->").expect("a closing marker");
        out += head;
        out += marker;
        out += &rows(&schema, def, &flatten);
        rest = &tail[end..];
    }
    out += rest;
    if std::env::var_os("UPDATE_SCHEMA").is_some() {
        std::fs::write(path, &out).unwrap();
    }
    assert_eq!(page, out, "run with UPDATE_SCHEMA=1 to regenerate");
}
