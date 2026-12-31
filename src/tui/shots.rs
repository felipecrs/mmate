//! Screenshots of every tab, from the same drawing code the terminal gets, with demo data that never
//! changes. `MMATE_SCREENSHOTS=<dir> cargo test --bin mmate screenshots` writes one HTML page per
//! screen; `mise run screenshots` turns them into PNGs with a headless browser (for bug reports, for
//! the docs and for a pull request that changes how something looks).

use super::data::{Check, Files, Inputs, build};
use super::state::tests_support::sandbox;
use super::state::{App, Probe};
use super::view::{Theme, draw};
use mmate::auth::CredentialInfo;
use mmate::config::Config;
use mmate::harness::State;
use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::buffer::Buffer;
use ratatui::crossterm::event::{KeyCode, KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};
use ratatui::style::{Color, Modifier};
use std::fmt::Write;

const NOW: &str = "2026-12-10T12:00:00.000Z";
const COLUMNS: u16 = 132;
const ROWS: u16 = 36;

/// A request line of the demo: always the same for the same `i`.
fn line(i: u64, at: u64) -> String {
    let mut n = i
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    let mut pick = |m: u64| {
        n = n
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        (n >> 33) % m
    };
    const SESSIONS: [(&str, &str); 5] = [
        ("3f2b9c1e-8d4a-4b6f-9e2d-7a1c5b8e0f34", "claude"),
        ("a91c77d2-0b3e-47aa-8f10-5c2d6e9b1a02", "claude"),
        ("019b2c3d-aaaa-4bbb-8ccc-ddddeeeeffff", "codex"),
        ("", "copilot"),
        ("", "vscode"),
    ];
    let (session, harness) = SESSIONS[pick(5) as usize];
    let (handle, target, upstream) = match pick(10) {
        0..=4 => ("big", "openrouter", "z-ai/glm-5"),
        5..=7 => ("small", "openrouter", "vendor/mini-4"),
        _ => ("gw1", "gw", "LARGE-1"),
    };
    let asked = match (harness, handle) {
        ("codex", _) => "gpt-5.5",
        (_, "small") => "claude-haiku-5-5",
        (_, "big") => "claude-sonnet-5-5",
        _ => "claude-opus-5-5",
    };
    let path = if harness == "codex" {
        "/v1/responses"
    } else {
        "/v1/messages"
    };
    let failed = pick(14) == 0;
    let input = 800 + pick(60_000);
    let session = if session.is_empty() {
        "null".into()
    } else {
        format!("\"{session}\"")
    };
    format!(
        r#"{{"at":"{}","id":{i},"path":"{path}","model":"{asked}","handle":"{handle}","target":"{target}","upstreamModel":"{upstream}","session":{session},"harness":"{harness}","status":{},"ttfbMs":{},"totalMs":{},"tokensPerSec":{},"error":{},"effort":"high","inputTokens":{input},"outputTokens":{},"cacheReadTokens":{}}}"#,
        mmate::router::iso(at),
        if failed { 429 } else { 200 },
        200 + pick(1200),
        900 + pick(14_000),
        if failed {
            "null".into()
        } else {
            format!("{}.0", 25 + pick(60))
        },
        if failed {
            "\"HTTP 429: rate limited, try again in 20s\""
        } else {
            "null"
        },
        20 + pick(2500),
        input * pick(90) / 100,
    )
}

fn demo() -> App {
    let now = mmate::usage::parse_iso(NOW).unwrap();
    let log: Vec<String> = (0..150)
        .map(|i| line(i, now - 55 * 60_000 + i * 22_000))
        .collect();
    let config = Config::parse(
        r#"{ "defaultModel": "big", "sources": { "codex": false, "opencode": false },
            "providers": {
                "openrouter": { "api": "chat", "baseUrl": "https://openrouter.ai/api/v1", "auth": { "credential": "openrouter" } },
                "ollama": { "api": "chat", "baseUrl": "http://localhost:11434/v1", "discover": false },
                "gw": { "api": "messages", "baseUrl": "https://llm.example.com", "auth": { "credential": "gw" } } },
            "models": {
                "big": { "provider": "openrouter", "id": "z-ai/glm-5", "name": "GLM-5", "context": 200000 },
                "small": { "provider": "openrouter", "id": "vendor/mini-4", "context": 128000 },
                "gw1": { "provider": "gw", "id": "LARGE-1", "context": 1000000 } },
            "harnesses": { "claude": { "models": { "opus": "gw1", "sonnet": "big", "haiku": "small" } } } }"#,
    );
    let checks = vec![
        Check {
            state: State::Ok,
            text: "config ~/.config/mmate/config.jsonc".into(),
        },
        Check {
            state: State::Ok,
            text: "3 models".into(),
        },
        Check {
            state: State::Ok,
            text: "claude: the band is installed (mmate 0.7.0)".into(),
        },
        Check {
            state: State::Info,
            text: "Codex is not installed (no codex on the PATH)".into(),
        },
        Check {
            state: State::Fail,
            text:
                "provider gw: the model list could not be read (HTTP 401); run 'mmate auth add gw'"
                    .into(),
        },
    ];
    let snap = build(Inputs {
        config,
        log: &log.join("\n"),
        now,
        window_min: 60,
        router: Some(("127.0.0.1:18943".into(), 24188)),
        no_key: &|_, p| {
            (p == "gw").then(|| {
                "provider \"gw\" has no key: store the key with 'mmate auth add gw'".into()
            })
        },
        files: Files {
            own_providers: ["openrouter", "ollama", "gw"].map(String::from).into(),
            credentials: vec![
                CredentialInfo {
                    name: "openrouter".into(),
                    organization: None,
                    created_at: now - 3 * 3_600_000,
                    has_key: true,
                },
                CredentialInfo {
                    name: "claude-console".into(),
                    organization: Some("Acme".into()),
                    created_at: now - 26 * 3_600_000,
                    has_key: true,
                },
            ],
            credentials_error: None,
            list_errors: [("gw".to_string(), "HTTP 401 Unauthorized".to_string())].into(),
        },
        checks,
        checked_at: Some(now - 140_000),
    });
    let mut app = App::new(snap, std::sync::mpsc::channel().0).in_folder(&sandbox());
    for (handle, ms) in [("big", 640), ("small", 410)] {
        app.probes.insert(
            handle.into(),
            Probe {
                ok: true,
                ms,
                error: None,
            },
        );
    }
    app.probes.insert(
        "gw1".into(),
        Probe {
            ok: false,
            ms: 0,
            error: Some("401: GW_KEY is not set in the router's environment".into()),
        },
    );
    app
}

fn press(app: &mut App, code: KeyCode) {
    app.key(KeyEvent {
        code,
        modifiers: KeyModifiers::NONE,
        kind: KeyEventKind::Press,
        state: KeyEventState::NONE,
    });
}

/// The 256-color palette: the 16 of the terminal, the 6x6x6 cube, then the greys.
fn indexed(i: u8) -> (u8, u8, u8) {
    const BASE: [(u8, u8, u8); 16] = [
        (0, 0, 0),
        (205, 49, 49),
        (13, 188, 121),
        (229, 229, 16),
        (36, 114, 200),
        (188, 63, 188),
        (17, 168, 205),
        (229, 229, 229),
        (102, 102, 102),
        (241, 76, 76),
        (35, 209, 139),
        (245, 245, 67),
        (59, 142, 234),
        (214, 112, 214),
        (41, 184, 219),
        (255, 255, 255),
    ];
    match i {
        0..16 => BASE[i as usize],
        16..232 => {
            let level = |v: u8| if v == 0 { 0 } else { 55 + 40 * v };
            let c = i - 16;
            (level(c / 36), level(c / 6 % 6), level(c % 6))
        }
        _ => (8 + 10 * (i - 232), 8 + 10 * (i - 232), 8 + 10 * (i - 232)),
    }
}

fn css(c: Color) -> Option<String> {
    let (r, g, b) = match c {
        Color::Reset => return None,
        Color::Rgb(r, g, b) => (r, g, b),
        Color::Indexed(i) => indexed(i),
        Color::Black => indexed(0),
        Color::Red => indexed(1),
        Color::Green => indexed(2),
        Color::Yellow => indexed(3),
        Color::Blue => indexed(4),
        Color::Magenta => indexed(5),
        Color::Cyan => indexed(6),
        Color::Gray => indexed(7),
        Color::DarkGray => indexed(8),
        Color::LightRed => indexed(9),
        Color::LightGreen => indexed(10),
        Color::LightYellow => indexed(11),
        Color::LightBlue => indexed(12),
        Color::LightMagenta => indexed(13),
        Color::LightCyan => indexed(14),
        Color::White => indexed(15),
    };
    Some(format!("#{r:02x}{g:02x}{b:02x}"))
}

const BACKGROUND: &str = "#1a1b26";
const FOREGROUND: &str = "#c0caf5";

/// One page that shows the buffer as a terminal would: a run of cells with the same look is one span.
fn html(buffer: &Buffer, title: &str) -> String {
    let mut body = String::new();
    for y in 0..buffer.area.height {
        let mut open: Option<String> = None;
        for x in 0..buffer.area.width {
            let cell = &buffer[(x, y)];
            let m = cell.modifier;
            let (mut fg, mut bg) = (css(cell.fg), css(cell.bg));
            if m.contains(Modifier::REVERSED) {
                let (f, b) = (fg.take(), bg.take());
                fg = Some(b.unwrap_or_else(|| BACKGROUND.into()));
                bg = Some(f.unwrap_or_else(|| FOREGROUND.into()));
            }
            let mut style = String::new();
            if let Some(c) = fg {
                write!(style, "color:{c};").unwrap()
            }
            if let Some(c) = bg {
                write!(style, "background:{c};").unwrap()
            }
            if m.contains(Modifier::BOLD) {
                style += "font-weight:700;"
            }
            if m.contains(Modifier::DIM) {
                style += "opacity:.6;"
            }
            if m.contains(Modifier::UNDERLINED) {
                style += "text-decoration:underline;"
            }
            if open.as_ref() != Some(&style) {
                if open.is_some() {
                    body += "</span>"
                }
                write!(body, "<span style=\"{style}\">").unwrap();
                open = Some(style);
            }
            match cell.symbol() {
                "<" => body += "&lt;",
                ">" => body += "&gt;",
                "&" => body += "&amp;",
                // A symbol the font draws wider or narrower than a cell would move what follows it.
                s if s
                    .chars()
                    .any(|c| c as u32 > 0x2000 && !(0x2500..0x25A0).contains(&(c as u32))) =>
                {
                    write!(body, "<s>{s}</s>").unwrap()
                }
                s => body += s,
            }
        }
        body += "</span>\n";
    }
    let (w, h) = (
        f64::from(buffer.area.width) * 8.4 + 40.0,
        f64::from(buffer.area.height) * 17.0 + 40.0,
    );
    format!(
        "<!doctype html><meta charset=\"utf-8\"><title>{title}</title><meta name=\"size\" content=\"{},{}\">\n<style>body{{margin:0;background:{BACKGROUND}}}s{{display:inline-block;width:1ch;overflow:visible;text-decoration:none}}pre{{margin:20px;font:14px/17px 'Cascadia Mono','Cascadia Code',Consolas,'DejaVu Sans Mono',monospace;color:{FOREGROUND};background:{BACKGROUND}}}</style>\n<pre>{body}</pre>",
        w.ceil(),
        h.ceil()
    )
}

fn render(app: &App) -> Buffer {
    let mut terminal = Terminal::new(TestBackend::new(COLUMNS, ROWS)).unwrap();
    // 24-bit color whatever the machine says, so every screenshot looks the same.
    terminal
        .draw(|f| draw(f, app, &Theme::new(false, true)))
        .unwrap();
    terminal.backend().buffer().clone()
}

#[test]
fn screenshots() {
    let Some(dir) = std::env::var_os("MMATE_SCREENSHOTS") else {
        return;
    };
    let dir = std::path::PathBuf::from(dir);
    std::fs::create_dir_all(&dir).unwrap();
    let mut app = demo();
    let save = |app: &App, name: &str| {
        std::fs::write(dir.join(format!("{name}.html")), html(&render(app), name)).unwrap();
    };
    save(&app, "1-live");
    press(&mut app, KeyCode::Char('2'));
    press(&mut app, KeyCode::Down);
    save(&app, "2-sessions");
    press(&mut app, KeyCode::Char('3'));
    app.say("big is the default model (written to the config)", false);
    save(&app, "3-models");
    // The Providers tab: the list, then the form that adds one and the one that takes a key. The key
    // typed here is made up, and the screen has only dots for it.
    press(&mut app, KeyCode::Char('4'));
    app.toast = None;
    save(&app, "4-providers");
    press(&mut app, KeyCode::Char('a'));
    press(&mut app, KeyCode::Enter);
    for c in "sk-or-v1-0123456789abcdef0123456789abcdef0123456789abcdef".chars() {
        press(&mut app, KeyCode::Char(c));
    }
    save(&app, "4-providers-add");
    press(&mut app, KeyCode::Esc);
    press(&mut app, KeyCode::Char('5'));
    press(&mut app, KeyCode::Char('e'));
    save(&app, "5-log-errors");
    press(&mut app, KeyCode::Enter);
    save(&app, "5-log-request");
    press(&mut app, KeyCode::Esc);
    // What the connections' own checks found, so no check of this machine runs.
    let ok = |text: &str| Check {
        state: State::Ok,
        text: text.into(),
    };
    app.setup.insert(
        "desktop",
        vec![ok("Desktop's Claude Code 2.1.341 runs through mmate")],
    );
    app.setup.insert(
        "plugin",
        vec![ok("the band (Claude Code plugin) is installed")],
    );
    app.setup.insert(
        "vscode",
        vec![
            ok("the mmate extension is installed in code"),
            Check { state: State::Fail, text: "argv.json does not list felipecrs.mmate in enable-proposed-api. Fix: run 'mmate install vscode', then restart VS Code".into() },
        ],
    );
    app.setup.insert(
        "shims",
        vec![
            ok("typing `claude` runs it under mmate"),
            ok("typing `codex` runs it under mmate"),
        ],
    );
    // Off, as it is until the config turns it on.
    app.setup.insert("antigravity", vec![]);
    press(&mut app, KeyCode::Char('6'));
    press(&mut app, KeyCode::Down);
    press(&mut app, KeyCode::Down);
    save(&app, "6-setup");
    press(&mut app, KeyCode::Char('7'));
    save(&app, "7-health");
    press(&mut app, KeyCode::Char('?'));
    save(&app, "help");
}
