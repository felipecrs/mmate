//! The Providers tab and its popups. Nothing here changes the app, and nothing here is given a key to
//! draw: a secret field is drawn from `Input::parts`, which has only bullets for it.

use super::{Theme, centered, empty, key as key_hint, trunc};
use crate::tui::data::{KeyState, ProviderRow, RowKind};
use crate::tui::state::{App, Confirm, Field, Form, Id, Intent, PRESETS, Popup};
use mmate::usage::ago;
use ratatui::Frame;
use ratatui::layout::{Constraint, Layout, Rect};
use ratatui::style::{Modifier, Style};
use ratatui::text::{Line, Span};
use ratatui::widgets::{Block, BorderType, Cell, Clear, Padding, Paragraph, Row, Table, Wrap};

pub fn providers(f: &mut Frame, area: Rect, app: &App, t: &Theme) {
    let [left, right] =
        Layout::horizontal([Constraint::Percentage(62), Constraint::Percentage(38)]).areas(area);
    let rows = &app.snap.providers;
    let current = app.provider().map(|r| r.key.as_str());
    let header = Row::new(["PROVIDER", "API", "BASE URL", "KEY", "MODELS"]).style(t.faint());
    let body: Vec<Row> = rows
        .iter()
        .map(|r| {
            let (key, style) = key_cell(&r.state, t);
            let brought = matches!(r.kind, RowKind::Brought(_));
            Row::new([
                Cell::from(Span::styled(
                    trunc(&r.name, 24),
                    if brought { t.faint() } else { Style::new() },
                )),
                Cell::from(r.api),
                Cell::from(match r.kind {
                    RowKind::KeyOnly => Span::styled("a stored key no provider uses", t.faint()),
                    _ => Span::raw(trunc(&r.base_url, 48)),
                }),
                Cell::from(Span::styled(key, style)),
                Cell::from(if r.kind == RowKind::KeyOnly {
                    String::new()
                } else {
                    r.models.to_string()
                }),
            ])
        })
        .collect();
    let selected = rows.iter().position(|r| Some(r.key.as_str()) == current);
    let table = Table::new(
        body,
        [
            Constraint::Length(14),
            Constraint::Length(9),
            Constraint::Min(12),
            Constraint::Length(9),
            Constraint::Length(6),
        ],
    )
    .header(header)
    .column_spacing(1)
    .row_highlight_style(t.selected())
    .block(
        t.block(Line::from(vec![
            Span::raw(" Providers "),
            Span::styled(format!("({}) ", rows.len()), t.faint()),
        ]))
        .padding(Padding::horizontal(1)),
    );
    if rows.is_empty() {
        let text = match &app.snap.config {
            Err(_) => "No config yet. Press a to add a provider: it creates the file.",
            Ok(_) => "No providers yet. Press a to add one: OpenRouter, Ollama or any endpoint.",
        };
        empty(f, left, " Providers ", text, t);
    } else {
        let mut state = app.ts_providers.borrow_mut();
        state.select(selected);
        f.render_stateful_widget(table, left, &mut state);
    }
    match app.provider() {
        Some(r) => detail(f, right, r, app, t),
        None => empty(f, right, " Provider ", "", t),
    }
}

/// The word in the KEY column and its color. Only whether a key is there, never what it is.
fn key_cell(state: &KeyState, t: &Theme) -> (String, Style) {
    match state {
        KeyState::Stored => ("✔ stored".into(), t.ok()),
        KeyState::Env(_) => ("✔ env".into(), t.ok()),
        KeyState::Login => ("✔ login".into(), t.ok()),
        KeyState::NotNeeded => ("none".into(), t.faint()),
        KeyState::Missing(_) => ("✖ missing".into(), t.err()),
    }
}

fn detail(f: &mut Frame, area: Rect, r: &ProviderRow, app: &App, t: &Theme) {
    let label = |s: &str| Span::styled(format!("{s:<10}"), t.faint());
    let now = app.snap.at;
    let mut lines = vec![Line::from(Span::styled(trunc(&r.name, 40), t.bold()))];
    lines.push(Line::from(Span::styled(
        match r.kind {
            RowKind::Yours => "defined in your config".to_string(),
            RowKind::Brought(from) => format!("comes from {from}: change it there"),
            RowKind::KeyOnly => "a key no provider names yet".to_string(),
        },
        t.faint(),
    )));
    lines.push(Line::from(""));
    if r.kind != RowKind::KeyOnly {
        lines.push(Line::from(vec![
            label("api"),
            Span::raw(format!("{} · {}", r.api, api_what(r.api))),
        ]));
        lines.push(Line::from(vec![
            label("base URL"),
            Span::raw(r.base_url.clone()),
        ]));
    }
    let (_, style) = key_cell(&r.state, t);
    let key_text = match &r.state {
        KeyState::Stored => {
            let name = r.credential.as_deref().unwrap_or_default();
            let when = r
                .stored
                .as_ref()
                .filter(|c| c.created_at > 0)
                .map(|c| format!(", added {}", ago(now.saturating_sub(c.created_at) / 1000)))
                .unwrap_or_default();
            let org = r
                .stored
                .as_ref()
                .and_then(|c| c.organization.as_deref())
                .map(|o| format!(" ({o})"))
                .unwrap_or_default();
            format!("stored as \"{name}\"{org}{when}")
        }
        KeyState::Env(var) => format!("{var}, read from the router's environment"),
        KeyState::Login => format!(
            "the login of {}",
            r.credential.as_deref().unwrap_or("another program")
        ),
        KeyState::NotNeeded => "this provider names no key".to_string(),
        // `s` does what the command line hint says, so the hint is left out.
        KeyState::Missing(why) => without_cli_hint(why),
    };
    let fix = matches!(r.state, KeyState::Missing(_))
        && matches!(r.kind, RowKind::Yours | RowKind::KeyOnly);
    lines.push(Line::from(vec![
        label("key"),
        Span::styled(key_text, style),
    ]));
    if let (Some(var), KeyState::Stored) = (&r.env, &r.state) {
        lines.push(Line::from(vec![
            label(""),
            Span::styled(
                format!("{var} wins while the router's environment sets it"),
                t.faint(),
            ),
        ]));
    }
    if fix {
        lines.push(Line::from(vec![
            label(""),
            Span::styled("press s to store one", t.faint()),
        ]));
    }
    if r.users.len() > 1 {
        lines.push(Line::from(vec![
            label("shared"),
            Span::raw(r.users.join(", ")),
        ]));
    }
    if r.kind != RowKind::KeyOnly {
        lines.push(Line::from(vec![
            label("models"),
            Span::raw(r.models.to_string()),
            Span::styled("  (r reloads its models)", t.faint()),
        ]));
        if let Some(e) = &r.list_error {
            lines.push(Line::from(vec![
                label(""),
                Span::styled(format!("its models could not be listed: {e}"), t.err()),
            ]));
        }
    }
    if let Some(e) = &app.snap.credentials_error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(e.clone(), t.err())));
    }
    lines.push(Line::from(""));
    let mut keys = vec![];
    keys.extend(key_hint(t, "a", "add"));
    if matches!(r.kind, RowKind::Yours | RowKind::KeyOnly) {
        if r.kind == RowKind::Yours {
            keys.extend(key_hint(t, "e", "edit"));
        }
        keys.extend(key_hint(t, "s", "set key"));
        if r.stored.is_some() {
            keys.extend(key_hint(t, "S", "forget key"));
        }
        keys.extend(key_hint(t, "x", "remove"));
    }
    lines.push(Line::from(keys));
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(t.block(" Provider ").padding(Padding::horizontal(1))),
        area,
    );
}

/// A missing key's reason without "store the key with 'mmate auth add ...'", which the dashboard does.
fn without_cli_hint(why: &str) -> String {
    match why.split_once("store the key with") {
        Some((reason, _)) => reason.trim_end_matches([' ', ';', ':']).to_string(),
        None => why.to_string(),
    }
}

fn api_what(api: &str) -> &'static str {
    match api {
        "chat" => "OpenAI chat completions",
        "messages" => "Anthropic Messages",
        "responses" => "OpenAI Responses",
        "gemini" => "Google Gemini",
        _ => "",
    }
}

pub fn popup(f: &mut Frame, area: Rect, popup: &Popup, t: &Theme) {
    match popup {
        Popup::Pick(at) => pick(f, area, *at, t),
        Popup::Form(form) => form_popup(f, area, form, t),
        Popup::Confirm(c) => confirm(f, area, c, t),
    }
}

fn frame<'a>(t: &Theme, title: &'a str, foot: &'a str) -> Block<'a> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(t.accent())
        .title(Span::styled(
            format!(" {title} "),
            t.accent().add_modifier(Modifier::BOLD),
        ))
        .title_bottom(Line::from(Span::styled(format!(" {foot} "), t.faint())))
        .padding(Padding::new(2, 2, 1, 1))
}

fn pick(f: &mut Frame, area: Rect, at: usize, t: &Theme) {
    let popup = centered(area, 92, PRESETS.len() as u16 + 6);
    f.render_widget(Clear, popup);
    let lines: Vec<Line> = PRESETS
        .iter()
        .enumerate()
        .map(|(i, p)| {
            let line = Line::from(vec![
                Span::styled(format!("{} ", i + 1), t.faint()),
                Span::styled(
                    format!("{:<30}", p.title),
                    Style::new().add_modifier(Modifier::BOLD),
                ),
                Span::styled(p.what, t.faint()),
            ]);
            if i == at {
                line.style(t.selected())
            } else {
                line
            }
        })
        .collect();
    f.render_widget(
        Paragraph::new(lines).block(frame(
            t,
            "Add a provider",
            "↑↓ choose · ⏎ select · Esc cancel",
        )),
        popup,
    );
}

fn confirm(f: &mut Frame, area: Rect, c: &Confirm, t: &Theme) {
    let popup = centered(area, 84, c.lines.len() as u16 * 2 + 9);
    f.render_widget(Clear, popup);
    let mut lines: Vec<Line> = c
        .lines
        .iter()
        .flat_map(|l| [Line::from(l.clone()), Line::from("")])
        .collect();
    if let Some(e) = &c.error {
        lines.push(Line::from(Span::styled(e.clone(), t.err())));
        lines.push(Line::from(""));
    }
    let mut keys = vec![];
    keys.extend(key_hint(t, "y", "yes"));
    if matches!(
        &c.intent,
        crate::tui::state::ConfirmIntent::Remove {
            forget: Some(_),
            ..
        }
    ) {
        keys.extend(key_hint(t, "k", "yes, and forget its key"));
    }
    keys.extend(key_hint(t, "n", "no"));
    lines.push(Line::from(keys));
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(frame(t, &c.title, "Esc cancels")),
        popup,
    );
}

fn form_popup(f: &mut Frame, area: Rect, form: &Form, t: &Theme) {
    let width = area.width.min(90);
    let height = form.fields.len() as u16 + 7 + u16::from(form.error.is_some()) * 4;
    let popup = centered(area, width, height);
    f.render_widget(Clear, popup);
    // The label, then the value in what is left of the line.
    let room = usize::from(width.saturating_sub(4 + 2 + 12));
    let mut lines: Vec<Line> = vec![];
    for (i, field) in form.fields.iter().enumerate() {
        lines.push(field_line(field, i == form.focus, room, t));
    }
    lines.push(Line::from(""));
    if let Some(field) = form.fields.get(form.focus) {
        lines.push(Line::from(Span::styled(field.hint.clone(), t.faint())));
    }
    if let Some(e) = &form.error {
        lines.push(Line::from(""));
        lines.push(Line::from(Span::styled(e.clone(), t.err())));
    }
    let foot = match form.intent {
        Intent::Key(_) => "⏎ store · Esc cancel",
        _ => "Tab next field · ⏎ next, then save · Esc cancel",
    };
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(frame(t, &form.title, foot)),
        popup,
    );
}

fn field_line<'a>(field: &Field, focused: bool, room: usize, t: &Theme) -> Line<'a> {
    let label = Span::styled(
        format!("{:<12}", field.label),
        if focused {
            t.accent().add_modifier(Modifier::BOLD)
        } else {
            t.faint()
        },
    );
    if field.id == Id::Api {
        let text = format!("‹ {} ›", field.input.text());
        return Line::from(vec![
            label,
            Span::styled(text, if focused { t.accent() } else { Style::new() }),
        ]);
    }
    if field.locked {
        return Line::from(vec![
            label,
            Span::styled(field.input.text().to_string(), t.faint()),
        ]);
    }
    let (before, after) = field.input.parts();
    // Room for "  N characters" after a key.
    let room = if field.input.is_secret() {
        room.saturating_sub(16)
    } else {
        room
    };
    let (before, after) = fit(&before, &after, room, focused);
    let mut spans = vec![label, Span::raw(before)];
    if focused {
        spans.push(Span::styled("▏", t.accent()));
    }
    spans.push(Span::raw(after));
    if field.input.is_secret() && !field.input.is_empty() {
        spans.push(Span::styled(
            format!("  {} characters", field.input.len()),
            t.faint(),
        ));
    }
    Line::from(spans)
}

/// What fits in `room` cells around the cursor: the start is cut first, so the end being typed shows.
fn fit(before: &str, after: &str, room: usize, cursor: bool) -> (String, String) {
    let room = room.saturating_sub(usize::from(cursor));
    let (b, a) = (before.chars().count(), after.chars().count());
    if b + a <= room {
        return (before.to_string(), after.to_string());
    }
    let after_kept = a.min(room / 3);
    let before_kept = room.saturating_sub(after_kept).saturating_sub(1);
    let skip = b.saturating_sub(before_kept);
    (
        format!("…{}", before.chars().skip(skip).collect::<String>()),
        after.chars().take(after_kept).collect(),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_command_line_hint_is_left_off_a_missing_key() {
        assert_eq!(
            without_cli_hint("provider \"gw\" has no key: store the key with 'mmate auth add gw'"),
            "provider \"gw\" has no key"
        );
        assert_eq!(
            without_cli_hint(
                "GW_KEY is not set in the router's environment; store the key with 'mmate auth add gw'"
            ),
            "GW_KEY is not set in the router's environment"
        );
        assert_eq!(
            without_cli_hint("sign in with 'codex login'"),
            "sign in with 'codex login'"
        );
    }
}
