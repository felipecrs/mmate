//! Drawing: the state of the app in, widgets out. Nothing here changes it.

mod providers;

use super::data::{self, Check, ModelRow, Req, Session, Snapshot};
use super::state::{App, CONNECTIONS, Tab, short};
use mmate::harness::State;
use mmate::mode::Mode;
use mmate::usage::ago;
use ratatui::Frame;
use ratatui::layout::{Alignment, Constraint, Layout, Margin, Rect};
use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span, Text};
use ratatui::widgets::{
    Block, BorderType, Cell, Clear, Padding, Paragraph, Row, Sparkline, Table, TableState, Tabs,
    Wrap,
};

/// The colors, which fall back to what the terminal can show: 24-bit, the 256-color cube, or none at
/// all with `NO_COLOR` (<https://no-color.org>), where weight and underline say what color would.
#[derive(Clone, Copy)]
pub struct Theme {
    mono: bool,
    accent: Color,
    ok: Color,
    warn: Color,
    err: Color,
    faint: Color,
    /// The background of the row under the cursor.
    cursor: Color,
    claude: Color,
    codex: Color,
    copilot: Color,
    agy: Color,
}

fn rgb(truecolor: bool, r: u8, g: u8, b: u8) -> Color {
    if truecolor {
        return Color::Rgb(r, g, b);
    }
    let level = |c: u8| (u16::from(c) * 5 + 127) / 255;
    Color::Indexed((16 + 36 * level(r) + 6 * level(g) + level(b)) as u8)
}

impl Theme {
    pub fn detect() -> Theme {
        let var = |k: &str| std::env::var(k).unwrap_or_default();
        let mono = std::env::var_os("NO_COLOR").is_some_and(|v| !v.is_empty());
        let truecolor = cfg!(windows)
            || ["truecolor", "24bit"].contains(&var("COLORTERM").as_str())
            || !var("WT_SESSION").is_empty();
        Theme::new(mono, truecolor)
    }

    pub fn new(mono: bool, truecolor: bool) -> Theme {
        let c = |r, g, b| {
            if mono {
                Color::Reset
            } else {
                rgb(truecolor, r, g, b)
            }
        };
        Theme {
            mono,
            accent: c(122, 162, 247),
            ok: c(158, 206, 106),
            warn: c(224, 175, 104),
            err: c(247, 118, 142),
            faint: c(115, 122, 162),
            cursor: c(41, 46, 66),
            claude: c(217, 119, 87),
            codex: c(86, 190, 160),
            copilot: c(187, 154, 247),
            agy: c(125, 207, 255),
        }
    }

    fn fg(&self, c: Color) -> Style {
        Style::new().fg(c)
    }
    fn accent(&self) -> Style {
        self.fg(self.accent)
    }
    fn ok(&self) -> Style {
        self.fg(self.ok)
    }
    fn warn(&self) -> Style {
        self.fg(self.warn)
    }
    fn err(&self) -> Style {
        let s = self.fg(self.err);
        if self.mono {
            s.add_modifier(Modifier::BOLD)
        } else {
            s
        }
    }
    fn faint(&self) -> Style {
        let s = self.fg(self.faint);
        if self.mono {
            s.add_modifier(Modifier::DIM)
        } else {
            s
        }
    }
    fn bold(&self) -> Style {
        Style::new().add_modifier(Modifier::BOLD)
    }
    /// The row under the cursor: a tint that keeps each cell's own color, or reverse video without color.
    fn selected(&self) -> Style {
        if self.mono {
            Style::new().add_modifier(Modifier::REVERSED | Modifier::BOLD)
        } else {
            Style::new().bg(self.cursor).add_modifier(Modifier::BOLD)
        }
    }
    fn harness(&self, name: &str) -> Style {
        self.fg(match name {
            "claude" => self.claude,
            "codex" => self.codex,
            "copilot" => self.copilot,
            "agy" => self.agy,
            _ => self.faint,
        })
    }
    fn mode(&self, m: Mode) -> Style {
        match m {
            Mode::On => self.ok(),
            Mode::Native => self.warn(),
            Mode::Off => self.faint(),
        }
    }
    fn block<'a>(&self, title: impl Into<Line<'a>>) -> Block<'a> {
        Block::bordered()
            .border_type(BorderType::Rounded)
            .border_style(self.faint())
            .title(title.into())
    }
}

/// `1.2k`, `3.4M`.
pub fn tokens(n: u64) -> String {
    match n {
        0..1_000 => n.to_string(),
        1_000..1_000_000 => format!("{:.1}k", n as f64 / 1e3),
        1_000_000..1_000_000_000 => format!("{:.1}M", n as f64 / 1e6),
        _ => format!("{:.1}G", n as f64 / 1e9),
    }
}

fn trunc(s: &str, n: usize) -> String {
    if s.chars().count() <= n {
        s.to_string()
    } else {
        s.chars().take(n.saturating_sub(1)).collect::<String>() + "…"
    }
}

fn seconds(ms: u64) -> String {
    format!("{:.1}s", ms as f64 / 1000.0)
}

/// `part` as a whole-number percent of `whole`; 0 when there is no whole.
fn pct(part: u64, whole: u64) -> u64 {
    (part.saturating_mul(100)).checked_div(whole).unwrap_or(0)
}

/// `████░░░░`: the share in the accent color, the rest faint.
fn bar<'a>(t: &Theme, share: f64, width: usize) -> [Span<'a>; 2] {
    let full = ((share.clamp(0.0, 1.0)) * width as f64).round() as usize;
    [
        Span::styled("█".repeat(full), t.accent()),
        Span::styled("░".repeat(width - full), t.faint()),
    ]
}

fn centered(area: Rect, width: u16, height: u16) -> Rect {
    let w = width.min(area.width);
    let h = height.min(area.height);
    Rect::new(
        area.x + (area.width - w) / 2,
        area.y + (area.height - h) / 2,
        w,
        h,
    )
}

fn key<'a>(t: &Theme, k: &'a str, what: &'a str) -> [Span<'a>; 2] {
    [
        Span::styled(format!(" {k} "), t.accent().add_modifier(Modifier::BOLD)),
        Span::styled(what, t.faint()),
    ]
}

pub fn draw(f: &mut Frame, app: &App, t: &Theme) {
    let area = f.area();
    if area.width < 64 || area.height < 16 {
        f.render_widget(
            Paragraph::new("mmate needs a window of at least 64x16.\nMake it larger, or press q.")
                .style(t.faint()),
            area,
        );
        return;
    }
    let [head, tabs, body, foot] = Layout::vertical([
        Constraint::Length(1),
        Constraint::Length(1),
        Constraint::Min(8),
        Constraint::Length(1),
    ])
    .areas(area);
    header(f, head, app, t);
    tab_bar(f, tabs, app, t);
    let body = match &app.snap.config {
        Err(e) => {
            let [banner, rest] =
                Layout::vertical([Constraint::Length(4), Constraint::Min(4)]).areas(body);
            f.render_widget(
                Paragraph::new(trunc(e, usize::from(banner.width) * 2))
                    .wrap(Wrap { trim: true })
                    .block(
                        t.block(Span::styled(" config not loaded ", t.err()))
                            .border_style(t.err()),
                    ),
                banner,
            );
            rest
        }
        Ok(_) => body,
    };
    match app.tab {
        Tab::Live => live(f, body, app, t),
        Tab::Sessions => sessions(f, body, app, t),
        Tab::Models => models(f, body, app, t),
        Tab::Providers => providers::providers(f, body, app, t),
        Tab::Log => log(f, body, app, t),
        Tab::Setup => setup(f, body, app, t),
        Tab::Health => health(f, body, app, t),
    }
    footer(f, foot, app, t);
    if app.log_detail
        && let Some(r) = app.logged()
    {
        detail_popup(f, area, r, t);
    }
    if let Some(p) = &app.popup {
        providers::popup(f, area, p, t);
    }
    if app.help {
        help(f, area, t);
    }
}

fn header(f: &mut Frame, area: Rect, app: &App, t: &Theme) {
    let s = &app.snap;
    let router = match (&s.router, &s.config) {
        (Some((addr, pid)), _) => Span::styled(format!("● router {addr} (pid {pid})"), t.ok()),
        (None, Ok(_)) => Span::styled("○ router idle: it starts with the next session", t.faint()),
        (None, Err(_)) => Span::styled("✖ no config", t.err()),
    };
    let left = Line::from(vec![
        Span::styled(" ◆ mmate ", t.accent().add_modifier(Modifier::BOLD)),
        router,
    ]);
    let mut right = vec![];
    for (name, mode) in &s.routes {
        right.push(Span::styled(format!(" {name} "), t.harness(name)));
        right.push(Span::styled(
            mode.name(),
            t.mode(*mode).add_modifier(Modifier::BOLD),
        ));
    }
    right.push(Span::styled(
        format!("  last {} ", data::window_name(s.window_min)),
        t.faint(),
    ));
    f.render_widget(Paragraph::new(left), area);
    f.render_widget(
        Paragraph::new(Line::from(right)).alignment(Alignment::Right),
        area,
    );
}

fn tab_bar(f: &mut Frame, area: Rect, app: &App, t: &Theme) {
    let problems = app.snap.problems();
    let titles: Vec<Line> = Tab::ALL
        .iter()
        .enumerate()
        .map(|(i, tab)| {
            let mut spans = vec![
                Span::styled(format!("{}", i + 1), t.faint()),
                Span::raw(format!(" {}", tab.title())),
            ];
            if *tab == Tab::Health && problems > 0 {
                spans.push(Span::styled(format!(" ⚠{problems}"), t.warn()));
            }
            Line::from(spans)
        })
        .collect();
    let at = Tab::ALL.iter().position(|x| *x == app.tab).unwrap_or(0);
    // Seven tabs and their dividers just fit 64 cells, the narrowest window the dashboard draws in:
    // with more room each title gets a space on both sides.
    let width: usize = titles.iter().map(Line::width).sum::<usize>() + titles.len() - 1;
    let pad = if usize::from(area.width) >= width + titles.len() * 2 {
        " "
    } else {
        ""
    };
    f.render_widget(
        Tabs::new(titles)
            .select(at)
            .highlight_style(
                t.accent()
                    .add_modifier(Modifier::BOLD | Modifier::UNDERLINED),
            )
            .divider(Span::styled("│", t.faint()))
            .padding(pad, pad),
        area,
    );
}

fn footer(f: &mut Frame, area: Rect, app: &App, t: &Theme) {
    let mut hints: Vec<Span> = vec![];
    let mut add = |k, what| hints.extend(key(t, k, what));
    match app.tab {
        Tab::Live => add("m", "route"),
        Tab::Sessions => {
            add("↑↓", "select");
            add("o", "on");
            add("n", "native");
            add("x", "off");
            add("c", "follow harness");
        }
        Tab::Models => {
            add("/", "filter");
            add("d", "default");
            add("H S O F", "Claude slot");
            add("c", "check");
            add("C", "check used");
            add("r", "reload models");
        }
        Tab::Providers => {
            add("a", "add");
            add("e", "edit");
            add("s", "set key");
            add("S", "forget key");
            add("x", "remove");
            add("r", "reload models");
        }
        Tab::Log => {
            add("↑↓", "select");
            add("⏎", "details");
            add("e", "errors only");
        }
        Tab::Setup => {
            add("↑↓", "select");
            add("i", "install");
            add("u", "uninstall");
            if app.sel_setup == 2 {
                add("a", "recommended settings");
            }
            add("r", "recheck");
        }
        Tab::Health => add("r", "run doctor"),
    }
    add("w", "window");
    add("?", "help");
    add("q", "quit");
    f.render_widget(Paragraph::new(Line::from(hints)), area);
    let spinner = ["⠋", "⠙", "⠹", "⠸", "⠼", "⠴", "⠦", "⠧", "⠇", "⠏"];
    let right = if !app.busy.is_empty() {
        let frame = spinner[(app.started.elapsed().as_millis() / 90) as usize % spinner.len()];
        let what: Vec<&str> = app.busy.iter().copied().collect();
        Some(Span::styled(
            format!("{frame} {} ", what.join(", ")),
            t.accent(),
        ))
    } else if let Some(warning) = &app.warning {
        // The whole width, over the key hints, and until a key is pressed: nothing else says it.
        Some(Span::styled(
            format!(
                " {} ",
                trunc(warning, usize::from(area.width).saturating_sub(2))
            ),
            t.err().add_modifier(Modifier::BOLD),
        ))
    } else {
        app.toast().map(|toast| {
            Span::styled(
                format!(" {} ", trunc(&toast.text, usize::from(area.width) / 2)),
                if toast.error { t.err() } else { t.ok() }.add_modifier(Modifier::BOLD),
            )
        })
    };
    if let Some(span) = right {
        f.render_widget(
            Clear,
            Rect {
                x: area.x + area.width.saturating_sub(span.width() as u16),
                width: (span.width() as u16).min(area.width),
                ..area
            },
        );
        f.render_widget(
            Paragraph::new(Line::from(span)).alignment(Alignment::Right),
            area,
        );
    }
}

fn card<'a>(t: &Theme, title: &'a str, big: Span<'a>, sub: Vec<Line<'a>>) -> Paragraph<'a> {
    Paragraph::new([vec![Line::from(big)], sub].concat()).block(
        t.block(Span::styled(format!(" {title} "), t.faint()))
            .padding(Padding::horizontal(1)),
    )
}

fn live(f: &mut Frame, area: Rect, app: &App, t: &Theme) {
    let s = &app.snap;
    let [stats, spark, lower] = Layout::vertical([
        Constraint::Length(5),
        Constraint::Length(6),
        Constraint::Min(6),
    ])
    .areas(area);
    let cols: [Rect; 4] = Layout::horizontal([Constraint::Ratio(1, 4); 4]).areas(stats);
    let big = |text: String| Span::styled(text, t.bold().add_modifier(Modifier::BOLD));
    let tot = &s.totals;
    let ok = tot.requests - tot.failed;
    let dim = |text: String| Line::from(Span::styled(text, t.faint()));
    f.render_widget(
        card(
            t,
            "Requests",
            big(tot.requests.to_string()),
            vec![
                Line::from(vec![
                    Span::styled(format!("{ok} ok · "), t.ok()),
                    Span::styled(
                        format!("{} failed", tot.failed),
                        if tot.failed > 0 { t.err() } else { t.faint() },
                    ),
                ]),
                dim(format!("median {}", seconds(tot.p50_ms))),
            ],
        ),
        cols[0],
    );
    f.render_widget(
        card(
            t,
            "On your models",
            big(format!("{}%", pct(tot.other, tot.requests))),
            vec![
                dim(format!("{} of {} requests", tot.other, tot.requests)),
                dim("the rest went to Claude".into()),
            ],
        ),
        cols[1],
    );
    f.render_widget(
        card(
            t,
            "Tokens",
            big(tokens(tot.input + tot.output)),
            vec![
                dim(format!(
                    "{} in · {} out",
                    tokens(tot.input),
                    tokens(tot.output)
                )),
                dim(format!("{}% cached", pct(tot.cache_read, tot.input))),
            ],
        ),
        cols[2],
    );
    f.render_widget(
        card(
            t,
            "Saved",
            big(if tot.saved_usd > 0.0 {
                format!("${:.2}", tot.saved_usd)
            } else {
                "–".into()
            }),
            vec![
                dim("vs Claude's list price".into()),
                dim("an upper bound".into()),
            ],
        ),
        cols[3],
    );

    let block = t
        .block(Span::styled(" Requests ", t.faint()))
        .title_bottom(Line::from(Span::styled(
            format!(" {} ago ← → now ", data::window_name(s.window_min)),
            t.faint(),
        )));
    let inner = block.inner(spark);
    f.render_widget(block, spark);
    let [reqs, failed] = Layout::vertical([Constraint::Min(2), Constraint::Length(1)]).areas(inner);
    let counts: Vec<u64> = s.buckets.iter().map(|b| b.0).collect();
    let fails: Vec<u64> = s.buckets.iter().map(|b| b.1).collect();
    f.render_widget(Sparkline::default().data(&counts).style(t.accent()), reqs);
    f.render_widget(
        Sparkline::default()
            .data(&fails)
            .max(counts.iter().copied().max().unwrap_or(1).max(1))
            .style(t.err()),
        failed,
    );

    if s.reqs.is_empty() {
        f.render_widget(
            Paragraph::new(vec![
                Line::from(""),
                Line::from(Span::styled(
                    format!("No requests in the last {}.", data::window_name(s.window_min)),
                    t.bold(),
                )),
                Line::from(Span::styled(
                    "Start a session with `mmate claude`, `mmate codex`, `mmate copilot` or `mmate agy`, or press w for a longer window.",
                    t.faint(),
                )),
            ])
            .alignment(Alignment::Center)
            .wrap(Wrap { trim: true })
            .block(t.block(" Models in use ")),
            lower,
        );
        return;
    }
    let [left, right] =
        Layout::horizontal([Constraint::Percentage(62), Constraint::Percentage(38)]).areas(lower);
    models_in_use(f, left, s, t);
    feed(f, right, s, t);
}

fn models_in_use(f: &mut Frame, area: Rect, s: &Snapshot, t: &Theme) {
    let header = Row::new([
        "MODEL", "PROVIDER", "REQ", "FAIL", "P50", "TOK/S", "CACHE", "LAST",
    ])
    .style(t.faint());
    let rows: Vec<Row> = s
        .stats
        .iter()
        .map(|m| {
            let style = if !m.last_ok {
                t.err()
            } else if m.target == "anthropic" {
                t.faint()
            } else {
                Style::new()
            };
            Row::new([
                Cell::from(trunc(&m.model, 30)),
                Cell::from(trunc(&m.target, 12)),
                Cell::from(m.requests.to_string()),
                Cell::from(Span::styled(
                    m.failed.to_string(),
                    if m.failed > 0 { t.err() } else { t.faint() },
                )),
                Cell::from(seconds(m.p50_ms)),
                Cell::from(m.tokens_per_sec.map_or("-".into(), |v| format!("{v:.0}"))),
                Cell::from(if m.input == 0 {
                    "-".into()
                } else {
                    format!("{}%", pct(m.cache_read, m.input))
                }),
                Cell::from(ago(s.at.saturating_sub(m.last) / 1000)),
            ])
            .style(style)
        })
        .collect();
    f.render_widget(
        Table::new(
            rows,
            [
                Constraint::Min(16),
                Constraint::Length(12),
                Constraint::Length(5),
                Constraint::Length(5),
                Constraint::Length(6),
                Constraint::Length(6),
                Constraint::Length(6),
                Constraint::Length(8),
            ],
        )
        .header(header)
        .column_spacing(1)
        .block(t.block(" Models in use ").padding(Padding::horizontal(1))),
        area,
    );
}

fn feed(f: &mut Frame, area: Rect, s: &Snapshot, t: &Theme) {
    let height = usize::from(area.height.saturating_sub(2));
    let lines: Vec<Line> = s
        .reqs
        .iter()
        .rev()
        .take(height)
        .map(|r| {
            let age = ago(s.at.saturating_sub(r.at) / 1000);
            Line::from(vec![
                Span::styled(format!("{age:>8} "), t.faint()),
                Span::styled(
                    format!("{:<8}", trunc(&r.harness, 8)),
                    t.harness(&r.harness),
                ),
                Span::raw(format!(" {} ", trunc(&r.model, 24))),
                Span::styled(r.status.to_string(), if r.ok { t.ok() } else { t.err() }),
            ])
        })
        .collect();
    f.render_widget(
        Paragraph::new(lines).block(t.block(" Just now ").padding(Padding::horizontal(1))),
        area,
    );
}

fn sessions(f: &mut Frame, area: Rect, app: &App, t: &Theme) {
    let s = &app.snap;
    let [left, right] =
        Layout::horizontal([Constraint::Percentage(64), Constraint::Percentage(36)]).areas(area);
    let current = app.session().map(|x| x.key.as_str());
    let header = Row::new([
        "", "SESSION", "HARNESS", "MODEL", "REQ", "TOKENS", "SEEN", "ROUTE",
    ])
    .style(t.faint());
    let rows: Vec<Row> = s
        .sessions
        .iter()
        .map(|x| {
            let dot = if x.live(s.at) {
                Span::styled("●", t.ok())
            } else {
                Span::styled("○", t.faint())
            };
            let route = format!("{}{}", x.mode.name(), if x.overridden { "*" } else { "" });
            Row::new([
                Cell::from(dot),
                Cell::from(if x.id.is_some() {
                    short(&x.key)
                } else {
                    x.key.clone()
                }),
                Cell::from(Span::styled(x.harness.clone(), t.harness(&x.harness))),
                Cell::from(trunc(&x.latest.model, 28)),
                Cell::from(x.requests.to_string()),
                Cell::from(tokens(x.input + x.output)),
                Cell::from(ago(s.at.saturating_sub(x.last) / 1000)),
                Cell::from(Span::styled(route, t.mode(x.mode))),
            ])
        })
        .collect();
    let selected = s
        .sessions
        .iter()
        .position(|x| Some(x.key.as_str()) == current);
    let table = Table::new(
        rows,
        [
            Constraint::Length(1),
            Constraint::Length(9),
            Constraint::Length(8),
            Constraint::Min(14),
            Constraint::Length(5),
            Constraint::Length(7),
            Constraint::Length(8),
            Constraint::Length(8),
        ],
    )
    .header(header)
    .column_spacing(1)
    .row_highlight_style(t.selected())
    .block(
        t.block(Line::from(vec![
            Span::raw(" Sessions "),
            Span::styled(format!("({}) ", s.sessions.len()), t.faint()),
        ]))
        .padding(Padding::horizontal(1)),
    );
    if s.sessions.is_empty() {
        empty(f, left, " Sessions ", "No session in this window.", t);
    } else {
        let mut state = app.ts_sessions.borrow_mut();
        state.select(selected);
        f.render_stateful_widget(table, left, &mut state);
    }
    match app.session() {
        Some(x) => session_detail(f, right, x, s.at, t),
        None => empty(f, right, " Session ", "", t),
    }
}

fn empty(f: &mut Frame, area: Rect, title: &str, text: &str, t: &Theme) {
    f.render_widget(
        Paragraph::new(text.to_string())
            .style(t.faint())
            .alignment(Alignment::Center)
            .block(t.block(title.to_string())),
        area,
    );
}

fn session_detail(f: &mut Frame, area: Rect, x: &Session, now: u64, t: &Theme) {
    let label = |s: &str| Span::styled(format!("{s:<9}"), t.faint());
    let latest = &x.latest;
    let mut lines = vec![
        Line::from(vec![
            label("session"),
            Span::raw(x.id.clone().unwrap_or_else(|| "(names none)".into())),
        ]),
        Line::from(vec![
            label("harness"),
            Span::styled(x.harness.clone(), t.harness(&x.harness)),
            Span::styled(
                if x.live(now) {
                    "  ● live"
                } else {
                    "  ○ ended"
                },
                if x.live(now) { t.ok() } else { t.faint() },
            ),
        ]),
        Line::from(vec![
            label("route"),
            Span::styled(x.mode.name(), t.mode(x.mode).add_modifier(Modifier::BOLD)),
            Span::styled(
                if x.overridden {
                    "  its own choice"
                } else {
                    "  follows its harness"
                },
                t.faint(),
            ),
        ]),
        Line::from(vec![
            label("time"),
            Span::raw(format!(
                "{} → {}",
                ago(now.saturating_sub(x.first) / 1000),
                ago(now.saturating_sub(x.last) / 1000)
            )),
        ]),
        Line::from(vec![
            label("requests"),
            Span::raw(x.requests.to_string()),
            Span::styled(
                if x.failed > 0 {
                    format!("  {} failed", x.failed)
                } else {
                    String::new()
                },
                t.err(),
            ),
        ]),
        Line::from(vec![
            label("tokens"),
            Span::raw(format!("{} in · {} out", tokens(x.input), tokens(x.output))),
        ]),
        Line::from(""),
        Line::from(Span::styled("Where it goes now", t.bold())),
        Line::from(vec![Span::raw(format!(
            "{} → {}",
            trunc(&latest.asked, 24),
            trunc(&latest.model, 30)
        ))]),
        Line::from(Span::styled(
            format!(
                "{}{}{}",
                if latest.target == "anthropic" {
                    "Claude (native)".to_string()
                } else {
                    format!("via {}", latest.target)
                },
                latest
                    .upstream
                    .as_deref()
                    .map(|u| format!(" · {}", trunc(u, 28)))
                    .unwrap_or_default(),
                latest
                    .effort
                    .as_deref()
                    .map(|e| format!(" · effort {e}"))
                    .unwrap_or_default(),
            ),
            t.faint(),
        )),
    ];
    if let Some(e) = &latest.error {
        lines.push(Line::from(Span::styled(trunc(e, 60), t.err())));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled("Models it used", t.bold())));
    let total: u64 = x.models.iter().map(|m| m.requests).sum();
    for m in x.models.iter().take(6) {
        let share = m.requests as f64 / total.max(1) as f64;
        let [full, rest] = bar(t, share, 8);
        lines.push(Line::from(vec![
            full,
            rest,
            Span::raw(format!(" {:>3} ", m.requests)),
            Span::raw(trunc(&m.model, 24)),
        ]));
    }
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(t.block(" Session ").padding(Padding::horizontal(1))),
        area,
    );
}

fn models(f: &mut Frame, area: Rect, app: &App, t: &Theme) {
    let [left, right] =
        Layout::horizontal([Constraint::Percentage(62), Constraint::Percentage(38)]).areas(area);
    let list = app.models();
    let current = app.model().map(|m| m.handle.as_str());
    let [filter, table_area] = if app.filtering || !app.filter.is_empty() {
        Layout::vertical([Constraint::Length(1), Constraint::Min(3)]).areas(left)
    } else {
        [Rect::default(), left]
    };
    if filter.height > 0 {
        f.render_widget(
            Paragraph::new(Line::from(vec![
                Span::styled(" / ", t.accent().add_modifier(Modifier::BOLD)),
                Span::raw(app.filter.clone()),
                Span::styled(if app.filtering { "▏" } else { "" }, t.accent()),
                Span::styled(
                    format!("   {} of {}", list.len(), app.snap.models.len()),
                    t.faint(),
                ),
            ])),
            filter,
        );
    }
    let header = Row::new([
        "", "MODEL", "FROM", "PROVIDER", "CONTEXT", "KEY", "REQ", "CHECK",
    ])
    .style(t.faint());
    let rows: Vec<Row> = list
        .iter()
        .map(|m| {
            let probe = app.probes.get(&m.handle);
            Row::new([
                Cell::from(Span::styled(if m.is_default { "★" } else { " " }, t.warn())),
                Cell::from(trunc(&m.handle, 34)),
                Cell::from(Span::styled(m.source, t.faint())),
                Cell::from(trunc(&m.provider, 12)),
                Cell::from(m.context.map_or("~128k".to_string(), tokens)),
                Cell::from(if m.no_key.is_some() {
                    Span::styled("missing", t.err())
                } else {
                    Span::styled("ok", t.ok())
                }),
                Cell::from(if m.requests > 0 {
                    m.requests.to_string()
                } else {
                    "·".into()
                }),
                Cell::from(match probe {
                    Some(p) if p.throttled() => Span::styled("throttled", t.warn()),
                    Some(p) if p.ok => Span::styled(format!("✔ {}ms", p.ms), t.ok()),
                    Some(_) => Span::styled("✖", t.err()),
                    None => Span::styled("", t.faint()),
                }),
            ])
        })
        .collect();
    let selected = list.iter().position(|m| Some(m.handle.as_str()) == current);
    let table = Table::new(
        rows,
        [
            Constraint::Length(1),
            Constraint::Min(16),
            Constraint::Length(8),
            Constraint::Length(12),
            Constraint::Length(7),
            Constraint::Length(7),
            Constraint::Length(4),
            Constraint::Length(9),
        ],
    )
    .header(header)
    .column_spacing(1)
    .row_highlight_style(t.selected())
    .block(
        t.block(Line::from(vec![
            Span::raw(" Models "),
            Span::styled(format!("({}) ", app.snap.models.len()), t.faint()),
        ]))
        .padding(Padding::horizontal(1)),
    );
    if app.snap.models.is_empty() {
        empty(
            f,
            table_area,
            " Models ",
            "No models yet. Add one under \"models\" in the config, or use opencode's with `mmate opencode on`.",
            t,
        );
    } else {
        let mut state = app.ts_models.borrow_mut();
        state.select(selected);
        f.render_stateful_widget(table, table_area, &mut state);
    }
    match app.model() {
        Some(m) => model_detail(f, right, m, app, t),
        None => empty(f, right, " Model ", "", t),
    }
}

fn model_detail(f: &mut Frame, area: Rect, m: &ModelRow, app: &App, t: &Theme) {
    let label = |s: &str| Span::styled(format!("{s:<10}"), t.faint());
    let mut lines = vec![
        Line::from(Span::styled(trunc(&m.name, 40), t.bold())),
        Line::from(vec![label("handle"), Span::raw(m.handle.clone())]),
        Line::from(vec![label("provider"), Span::raw(m.provider.clone())]),
        Line::from(vec![label("id"), Span::raw(m.id.clone())]),
        Line::from(vec![
            label("context"),
            Span::raw(m.context.map_or(
                format!("~{} (assumed)", tokens(mmate::config::ASSUMED_CONTEXT)),
                tokens,
            )),
        ]),
        Line::from(vec![
            label("key"),
            match &m.no_key {
                None => Span::styled("ok", t.ok()),
                Some(why) => Span::styled(trunc(why, 44), t.err()),
            },
        ]),
        Line::from(""),
    ];
    let mut roles = vec![];
    if m.is_default {
        roles.push("the default model".to_string());
    }
    roles.extend(m.slots.iter().map(|s| format!("Claude Code's {s}")));
    lines.push(Line::from(vec![
        label("used as"),
        if roles.is_empty() {
            Span::styled("nothing yet", t.faint())
        } else {
            Span::styled(roles.join(", "), t.warn())
        },
    ]));
    lines.push(Line::from(vec![
        label("window"),
        Span::raw(format!("{} req · {} tokens", m.requests, tokens(m.tokens))),
        Span::styled(
            if m.failed > 0 {
                format!(" · {} failed", m.failed)
            } else {
                String::new()
            },
            t.err(),
        ),
    ]));
    if let Some(p) = app.probes.get(&m.handle) {
        lines.push(Line::from(vec![
            label("checked"),
            if p.throttled() {
                let why = p.error.as_deref().unwrap_or_default();
                Span::styled(trunc(&format!("throttled: {why}"), 44), t.warn())
            } else if p.ok {
                Span::styled(format!("answered in {}ms", p.ms), t.ok())
            } else {
                Span::styled(trunc(p.error.as_deref().unwrap_or("failed"), 44), t.err())
            },
        ]));
    }
    lines.extend([
        Line::from(""),
        Line::from(Span::styled("d  make it the default model", t.faint())),
        Line::from(Span::styled("H S O F  Claude Code slot", t.faint())),
        Line::from(Span::styled(
            "c  check it with a one-token request",
            t.faint(),
        )),
    ]);
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(t.block(" Model ").padding(Padding::horizontal(1))),
        area,
    );
}

fn log(f: &mut Frame, area: Rect, app: &App, t: &Theme) {
    let list = app.log();
    let at = app.snap.at;
    let current = app.logged().map(|r| (r.at, r.id));
    let header = Row::new([
        "AGE", "HARNESS", "MODEL", "PROVIDER", "STATUS", "TOOK", "IN", "OUT", "EFFORT", "ERROR",
    ])
    .style(t.faint());
    let rows: Vec<Row> = list.iter().map(|r| log_row(r, at, t)).collect();
    let selected = list.iter().position(|r| Some((r.at, r.id)) == current);
    let title = Line::from(vec![
        Span::raw(" Log "),
        Span::styled(
            format!(
                "({}{}) ",
                list.len(),
                if app.log_errors { ", errors only" } else { "" }
            ),
            t.faint(),
        ),
    ]);
    if list.is_empty() {
        empty(
            f,
            area,
            " Log ",
            if app.log_errors {
                "No failures in this window."
            } else {
                "No requests in this window."
            },
            t,
        );
        return;
    }
    let table = Table::new(
        rows,
        [
            Constraint::Length(8),
            Constraint::Length(8),
            Constraint::Min(16),
            Constraint::Length(12),
            Constraint::Length(6),
            Constraint::Length(6),
            Constraint::Length(6),
            Constraint::Length(6),
            Constraint::Length(7),
            Constraint::Min(10),
        ],
    )
    .header(header)
    .column_spacing(1)
    .row_highlight_style(t.selected())
    .block(t.block(title).padding(Padding::horizontal(1)));
    let mut state = app.ts_log.borrow_mut();
    state.select(selected);
    f.render_stateful_widget(table, area, &mut state);
}

fn log_row<'a>(r: &'a Req, now: u64, t: &Theme) -> Row<'a> {
    Row::new([
        Cell::from(ago(now.saturating_sub(r.at) / 1000)),
        Cell::from(Span::styled(trunc(&r.harness, 8), t.harness(&r.harness))),
        Cell::from(trunc(&r.model, 30)),
        Cell::from(trunc(&r.target, 12)),
        Cell::from(Span::styled(
            r.status.to_string(),
            if r.ok { t.ok() } else { t.err() },
        )),
        Cell::from(seconds(r.total_ms)),
        Cell::from(tokens(r.input)),
        Cell::from(tokens(r.output)),
        Cell::from(r.effort.clone().unwrap_or_default()),
        Cell::from(Span::styled(r.error.clone().unwrap_or_default(), t.err())),
    ])
}

/// The connections: where mmate is wired into each harness, and what is wrong with it.
fn setup(f: &mut Frame, area: Rect, app: &App, t: &Theme) {
    let [left, right] =
        Layout::horizontal([Constraint::Percentage(40), Constraint::Percentage(60)]).areas(area);
    let worst = |checks: &[Check]| {
        checks
            .iter()
            .map(|c| c.state)
            .fold(None, |w: Option<State>, s| match (w, s) {
                (Some(State::Fail), _) | (_, State::Fail) => Some(State::Fail),
                (Some(State::Ok), _) | (_, State::Ok) => Some(State::Ok),
                _ => Some(State::Info),
            })
    };
    let mark = |state: Option<State>| match state {
        Some(State::Ok) => Span::styled("✔", t.ok()),
        Some(State::Fail) => Span::styled("✖", t.err()),
        Some(State::Info) => Span::styled("•", t.faint()),
        None => Span::styled("…", t.faint()),
    };
    let rows: Vec<Row> = CONNECTIONS
        .iter()
        .map(|(target, title, _)| {
            let checks = app.setup.get(target).map(Vec::as_slice);
            // A connection that is off has nothing to check: it is not still loading.
            let found = checks.map(|c| worst(c).unwrap_or(State::Info));
            Row::new([Cell::from(mark(found)), Cell::from(*title)])
        })
        .collect();
    let mut state = TableState::default();
    state.select(Some(app.sel_setup));
    f.render_stateful_widget(
        Table::new(rows, [Constraint::Length(1), Constraint::Min(10)])
            .column_spacing(1)
            .row_highlight_style(t.selected())
            .block(t.block(" Connections ").padding(Padding::horizontal(1))),
        left,
        &mut state,
    );
    let (target, title, what) = CONNECTIONS[app.sel_setup];
    let mut lines = vec![
        Line::from(Span::styled(
            title,
            Style::new().add_modifier(Modifier::BOLD),
        )),
        Line::from(Span::styled(what, t.faint())),
        Line::from(""),
    ];
    match app.setup.get(target) {
        None => lines.push(Line::from(Span::styled("Checking…", t.faint()))),
        Some(checks) => {
            for c in checks {
                let (m, style) = match c.state {
                    State::Ok => ("✔", t.ok()),
                    State::Info => ("•", t.faint()),
                    State::Fail => ("✖", t.err()),
                };
                lines.push(Line::from(vec![
                    Span::styled(format!("{m} "), style),
                    Span::raw(c.text.clone()),
                ]));
            }
        }
    }
    lines.push(Line::from(""));
    let mut keys = vec![];
    keys.extend(key(t, "i", "install"));
    keys.extend(key(t, "u", "uninstall"));
    if target == "vscode" {
        keys.extend(key(t, "a", "apply the recommended settings"));
    }
    lines.push(Line::from(keys));
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(t.block(" Connection ").padding(Padding::horizontal(1))),
        right,
    );
}

fn health(f: &mut Frame, area: Rect, app: &App, t: &Theme) {
    let s = &app.snap;
    let mut lines: Vec<Line> = vec![];
    for c in &s.checks {
        let (mark, style) = match c.state {
            State::Ok => ("✔", t.ok()),
            State::Info => ("•", t.faint()),
            State::Fail => ("✖", t.err()),
        };
        lines.push(Line::from(vec![
            Span::styled(format!("{mark} "), style),
            Span::raw(c.text.clone()),
        ]));
    }
    lines.push(Line::from(""));
    lines.push(Line::from(Span::styled(
        match s.checked_at {
            Some(at) => format!(
                "The last full check ran {}. Press r to run it again: it asks each harness, which takes a few seconds.",
                ago(s.at.saturating_sub(at) / 1000)
            ),
            None => "A full check has not run yet. Press r: it asks each harness, which takes a few seconds.".into(),
        },
        t.faint(),
    )));
    f.render_widget(
        Paragraph::new(lines)
            .wrap(Wrap { trim: false })
            .block(t.block(" Health ").padding(Padding::horizontal(1))),
        area,
    );
}

fn detail_popup(f: &mut Frame, area: Rect, r: &Req, t: &Theme) {
    let popup = centered(area, area.width * 4 / 5, area.height * 4 / 5);
    f.render_widget(Clear, popup);
    f.render_widget(
        Paragraph::new(data::pretty(r))
            .wrap(Wrap { trim: false })
            .block(
                t.block(Span::styled(" Request ", t.accent()))
                    .border_style(t.accent())
                    .title_bottom(Line::from(Span::styled(" Esc closes ", t.faint())))
                    .padding(Padding::horizontal(1)),
            ),
        popup,
    );
}

fn help(f: &mut Frame, area: Rect, t: &Theme) {
    let rows: [(&str, &str); 17] = [
        ("1-7, Tab, ←→", "go to a tab"),
        ("↑↓ j k, PgUp PgDn, g G", "move the cursor"),
        ("w", "count the last 5m, 15m, 1h, 6h or 24h"),
        ("m  (Live)", "switch every harness: on, native, off"),
        (
            "o n x c  (Sessions)",
            "send a session to your models, to its own vendor, off, or back to its harness",
        ),
        ("/  (Models)", "filter by any word"),
        ("d  (Models)", "make the model the default"),
        (
            "H S O F  (Models)",
            "send Claude Code's haiku, sonnet, opus or fable to it",
        ),
        (
            "c C r  (Models)",
            "check the model, check the ones in use, reload the models",
        ),
        (
            "a e s S x r  (Providers)",
            "add or edit a provider, set or forget its key, remove it, reload its models",
        ),
        (
            "Tab ⏎ Esc  (forms)",
            "next field, next then save, cancel. A key is typed or pasted and drawn as dots",
        ),
        ("e ⏎  (Log)", "errors only, the whole request"),
        (
            "i u a r  (Setup)",
            "install or remove the connection, apply VS Code's recommended settings, recheck",
        ),
        ("r  (Health)", "run mmate doctor"),
        ("?", "this help"),
        ("q Esc Ctrl-C", "leave"),
        (
            "",
            "Changes are written at once; a running router picks them up.",
        ),
    ];
    let lines: Vec<Line> = rows
        .iter()
        .map(|(k, what)| {
            Line::from(vec![
                Span::styled(format!("{k:<24}"), t.accent().add_modifier(Modifier::BOLD)),
                Span::raw(*what),
            ])
        })
        .collect();
    let popup = centered(area, 100, rows.len() as u16 + 4);
    f.render_widget(Clear, popup);
    f.render_widget(
        Paragraph::new(Text::from(lines))
            .wrap(Wrap { trim: true })
            .block(
                t.block(Span::styled(
                    " mmate ",
                    t.accent().add_modifier(Modifier::BOLD),
                ))
                .border_style(t.accent())
                .padding(Padding::new(2, 2, 1, 1)),
            ),
        popup.inner(Margin::new(0, 0)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tui::state::tests_support::{app, press};
    use crate::tui::state::{Id, Msg, Popup};
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::crossterm::event::KeyCode;

    const LOG: &str = concat!(
        r#"{"at":"2026-12-08T19:59:00.000Z","id":1,"path":"/v1/messages","model":"claude-haiku-5-5","handle":"a","target":"p","upstreamModel":"vendor/a","session":"3f2b9c1e-8d4a-4b6f-9e2d-7a1c5b8e0f34","harness":"claude","status":200,"ttfbMs":300,"totalMs":2000,"tokensPerSec":40.0,"error":null,"inputTokens":1500,"outputTokens":300,"cacheReadTokens":900}"#,
        "\n",
        r#"{"at":"2026-12-08T19:59:30.000Z","id":2,"path":"/v1/messages","model":"b","handle":"b","target":"p","session":"3f2b9c1e-8d4a-4b6f-9e2d-7a1c5b8e0f34","harness":"claude","status":429,"totalMs":500,"error":"HTTP 429 rate limited"}"#,
    );

    fn screen(app: &App, w: u16, h: u16) -> String {
        let mut terminal = Terminal::new(TestBackend::new(w, h)).unwrap();
        terminal.draw(|f| draw(f, app, &Theme::detect())).unwrap();
        let buffer = terminal.backend().buffer().clone();
        (0..buffer.area.height)
            .map(|y| {
                (0..buffer.area.width)
                    .map(|x| buffer[(x, y)].symbol().to_string())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n")
    }

    #[test]
    fn every_tab_draws_what_the_snapshot_holds() {
        let mut a = app(LOG);
        let live = screen(&a, 120, 36);
        for want in [
            "◆ mmate",
            "Requests",
            "On your models",
            "Models in use",
            "Just now",
            "last 1h",
        ] {
            assert!(live.contains(want), "{want}\n{live}");
        }
        a.key(press(KeyCode::Char('2')));
        let sessions = screen(&a, 120, 36);
        for want in [
            "3f2b9c1e",
            "claude",
            "Where it goes now",
            "Models it used",
            "HTTP 429",
        ] {
            assert!(sessions.contains(want), "{want}\n{sessions}");
        }
        a.key(press(KeyCode::Char('3')));
        let models = screen(&a, 120, 36);
        for want in ["★", "vendor/a", "yours", "Claude Code slot"] {
            assert!(models.contains(want), "{want}\n{models}");
        }
        a.key(press(KeyCode::Char('5')));
        let log = screen(&a, 120, 36);
        assert!(log.contains("429") && log.contains("rate limited"), "{log}");
        a.key(press(KeyCode::Enter));
        assert!(screen(&a, 120, 36).contains("\"status\": 429"));
        a.key(press(KeyCode::Esc));
        a.key(press(KeyCode::Char('7')));
        assert!(screen(&a, 120, 36).contains("Health"));
        a.key(press(KeyCode::Char('?')));
        assert!(screen(&a, 120, 36).contains("make the model the default"));
    }

    #[test]
    fn the_setup_tab_lists_each_connection_with_what_its_check_found() {
        use crate::tui::data::Check;
        let mut a = app("");
        a.tab = Tab::Setup;
        // Checked already, so opening the tab starts no check of this machine.
        a.setup.insert(
            "vscode",
            vec![Check {
                state: State::Fail,
                text: "argv.json does not list the extension".into(),
            }],
        );
        a.setup.insert(
            "desktop",
            vec![Check {
                state: State::Ok,
                text: "Desktop runs through mmate".into(),
            }],
        );
        a.sel_setup = 2;
        let text = screen(&a, 120, 30);
        for want in [
            "Claude Desktop",
            "Claude Code plugin",
            "VS Code extension",
            "Shims on the PATH",
            "Antigravity subagent",
            "argv.json does not list",
            "apply the recommended settings",
        ] {
            assert!(text.contains(want), "missing {want:?}:\n{text}");
        }
    }

    #[test]
    fn a_small_window_and_an_empty_log_draw_without_panicking() {
        let mut a = app("");
        assert!(screen(&a, 50, 10).contains("at least 64x16"));
        for tab in (1..=Tab::ALL.len()).map(|n| char::from(b'0' + n as u8)) {
            a.key(press(KeyCode::Char(tab)));
            screen(&a, 64, 16);
        }
        a.key(press(KeyCode::Char('1')));
        assert!(screen(&a, 100, 30).contains("No requests in the last 1h"));
    }

    #[test]
    fn a_warning_shows_in_full_until_a_key_is_pressed() {
        let mut a = app("");
        let warning = "the old entry mmate:gw-000000000001 could not be deleted: it is locked";
        a.warning = Some(warning.into());
        // The reload that follows a new key covers it, and then says its own.
        a.busy.insert("refresh");
        a.key(press(KeyCode::Down));
        a.msg(Msg::Refreshed(Ok("loaded the models".into())));
        let shown = screen(&a, 100, 30);
        assert!(shown.contains(warning), "{shown}");
        a.key(press(KeyCode::Down));
        assert!(!screen(&a, 100, 30).contains(warning));
    }

    #[test]
    fn numbers_are_short() {
        assert_eq!(tokens(999), "999");
        assert_eq!(tokens(1500), "1.5k");
        assert_eq!(tokens(2_300_000), "2.3M");
        let [full, rest] = bar(&Theme::new(true, false), 0.5, 8);
        assert_eq!(
            (full.content.as_ref(), rest.content.as_ref()),
            ("████", "░░░░")
        );
        assert_eq!(trunc("abcdefgh", 5), "abcd…");
        assert!(matches!(rgb(false, 255, 0, 0), Color::Indexed(196)));
    }

    /// Any keys in any order on any terminal size, the empty log and the busy one: the dashboard is a
    /// terminal program, and it must not panic while the user holds a key down or drags a window corner.
    #[test]
    fn any_keys_on_any_size_of_terminal_never_panic() {
        use ratatui::crossterm::event::{KeyEvent, KeyEventKind, KeyEventState, KeyModifiers};
        let mut r = crate::testkit::Rng(17);
        let chars = "123456789?/qrcdefghjklmnopstuvwxyz+- \u{e9}\u{1F600}";
        let (mut tabs, mut filtering, mut help, mut detail) =
            (std::collections::HashSet::<String>::new(), 0, 0, 0);
        for round in 0..60 {
            let mut a = app(if round % 3 == 0 { "" } else { LOG });
            for _ in 0..200 {
                // The keys that open a mode or switch tab come up often, as they do under real fingers.
                let code = match r.below(24) {
                    16 | 17 => KeyCode::Char('/'),
                    18 => KeyCode::Char('?'),
                    19..=21 => KeyCode::Char(char::from(b'1' + r.below(Tab::ALL.len()) as u8)),
                    22 => KeyCode::Enter,
                    23 => KeyCode::Esc,
                    n => match n % 16 {
                        0 => KeyCode::Enter,
                        1 => KeyCode::Esc,
                        2 => KeyCode::Tab,
                        3 => KeyCode::BackTab,
                        4 => KeyCode::Up,
                        5 => KeyCode::Down,
                        6 => KeyCode::Left,
                        7 => KeyCode::Right,
                        8 => KeyCode::PageUp,
                        9 => KeyCode::PageDown,
                        10 => KeyCode::Home,
                        11 => KeyCode::End,
                        12 => KeyCode::Backspace,
                        13 => KeyCode::Delete,
                        14 => KeyCode::F(r.below(13) as u8),
                        _ => KeyCode::Char(
                            chars.chars().nth(r.below(chars.chars().count())).unwrap(),
                        ),
                    },
                };
                let modifiers = match r.below(5) {
                    0 => KeyModifiers::SHIFT,
                    1 => KeyModifiers::ALT,
                    _ => KeyModifiers::NONE,
                };
                a.key(KeyEvent {
                    code,
                    modifiers,
                    kind: KeyEventKind::Press,
                    state: KeyEventState::NONE,
                });
                if a.quit {
                    break;
                }
                tabs.insert(a.tab.title().to_string());
                (filtering, help, detail) = (
                    filtering + a.filtering as u32,
                    help + a.help as u32,
                    detail + a.log_detail as u32,
                );
                // Mostly a usable size, sometimes a sliver, sometimes nothing.
                let (w, h) = match r.below(6) {
                    0 => (r.below(70) as u16, r.below(20) as u16),
                    1 => (r.below(300) as u16, r.below(90) as u16),
                    _ => (64 + r.below(100) as u16, 16 + r.below(40) as u16),
                };
                screen(&a, w, h);
            }
        }
        // The walk reached every tab and every mode, not just the first screen.
        assert!(
            tabs.len() == Tab::ALL.len() && filtering > 10 && help > 10 && detail > 10,
            "{} tabs, {filtering}, {help}, {detail}",
            tabs.len()
        );
    }

    /// The audit log is appended to by a router that may be killed mid-line, and read by the dashboard on
    /// every refresh: a half line, a field of the wrong type or a huge number is shown or skipped, never fatal.
    #[test]
    fn a_damaged_audit_log_still_draws_on_every_tab() {
        use serde_json::{Value, json};
        let mut r = crate::testkit::Rng(23);
        let line: Value = serde_json::from_str(LOG.lines().next().unwrap()).unwrap();
        let wrong = [
            json!(null),
            json!(-1),
            json!(0),
            json!(1u64 << 40),
            json!(1e300),
            json!(""),
            json!("x"),
            json!([]),
            json!({}),
            json!(true),
            json!("2026-12-08T19:59:00.000Z"),
            json!("\u{1F600}"),
        ];
        let keys: Vec<String> = line.as_object().unwrap().keys().cloned().collect();
        for _ in 0..40 {
            let mut log = String::new();
            for _ in 0..1 + r.below(6) {
                let mut v = line.clone();
                for _ in 0..r.below(4) {
                    v[keys[r.below(keys.len())].as_str()] = wrong[r.below(wrong.len())].clone();
                }
                let text = v.to_string();
                // Some lines are cut where the router was killed.
                let cut = if r.below(4) == 0 {
                    (0..=r.below(text.len() + 1))
                        .rev()
                        .find(|i| text.is_char_boundary(*i))
                        .unwrap_or(0)
                } else {
                    text.len()
                };
                log += &text[..cut];
                log.push('\n');
            }
            let mut a = app(&log);
            for tab in (1..=Tab::ALL.len()).map(|n| char::from(b'0' + n as u8)) {
                a.key(press(KeyCode::Char(tab)));
                screen(&a, 120, 36);
                a.key(press(KeyCode::Enter));
                a.key(press(KeyCode::Down));
                screen(&a, 80, 24);
                a.key(press(KeyCode::Esc));
            }
        }
    }

    /// A key typed into a form, then every screen the dashboard can show while it is there.
    const SECRET: &str = "sk-or-v1-S3cr3tK3y-0123456789";

    /// The form that asks for a key, with the cursor on the key.
    fn asking_for_a_key() -> App {
        let mut a = app("");
        // The routes are read from files that other tests change while this one runs.
        a.snap.routes = ["claude", "codex", "copilot", "agy"]
            .map(|h| (h, Mode::On))
            .to_vec();
        a.key(press(KeyCode::Char('4')));
        a.key(press(KeyCode::Char('a')));
        a.key(press(KeyCode::Char('2')));
        a.key(press(KeyCode::Tab));
        assert!(matches!(&a.popup, Some(Popup::Form(f)) if f.fields[f.focus].id == Id::Key));
        a
    }

    fn type_key(a: &mut App, key: &str) {
        for c in key.chars() {
            a.key(press(KeyCode::Char(c)));
        }
    }

    /// Whether `text` holds a run of five or more characters of the key.
    fn shows_part_of(text: &str, key: &str) -> bool {
        let chars: Vec<char> = key.chars().collect();
        chars
            .windows(5)
            .any(|w| text.contains(&w.iter().collect::<String>()))
    }

    #[test]
    fn a_key_typed_or_pasted_is_never_drawn_whatever_the_size_of_the_window() {
        let mut typed = asking_for_a_key();
        type_key(&mut typed, SECRET);
        let mut pasted = asking_for_a_key();
        pasted.paste(SECRET);
        // Typed, then a paste: both end in the same field.
        let mut keyed = asking_for_a_key();
        type_key(&mut keyed, "sk-or");
        keyed.paste("-v1-S3cr3tK3y-0123456789");
        for a in [&typed, &pasted, &keyed] {
            for (w, h) in [(64, 16), (80, 24), (120, 36), (200, 60)] {
                let text = screen(a, w, h);
                assert!(!shows_part_of(&text, SECRET), "{w}x{h}\n{text}");
                if w >= 80 {
                    assert!(
                        text.contains("••••"),
                        "{w}x{h}: the dots show a key is there\n{text}"
                    );
                    assert!(
                        text.contains(&format!("{} characters", SECRET.len())),
                        "{text}"
                    );
                }
            }
        }
    }

    #[test]
    fn what_is_drawn_does_not_depend_on_the_key_only_on_how_long_it_is() {
        let draw = |key: &str| {
            let mut a = asking_for_a_key();
            type_key(&mut a, key);
            let mut terminal = Terminal::new(TestBackend::new(100, 30)).unwrap();
            terminal
                .draw(|f| draw(f, &a, &Theme::new(false, true)))
                .unwrap();
            terminal.backend().buffer().clone()
        };
        let other: String = SECRET.chars().rev().collect();
        assert_ne!(other, SECRET);
        let (one, two) = (draw(SECRET), draw(&other));
        let differ: Vec<_> = one
            .content
            .iter()
            .zip(&two.content)
            .enumerate()
            .filter(|(_, (a, b))| a != b)
            .take(3)
            .collect();
        assert!(differ.is_empty(), "same length, same screen: {differ:?}");
        assert_ne!(draw(SECRET), draw("short"), "the length is what shows");
    }

    /// What the terminal is sent, which is what its scrollback and any recording of it hold.
    #[test]
    fn the_bytes_sent_to_the_terminal_never_carry_the_key_either() {
        use ratatui::backend::CrosstermBackend;
        use ratatui::layout::Rect;
        use ratatui::{TerminalOptions, Viewport};
        /// A writer the test can read back after the terminal took it.
        #[derive(Clone, Default)]
        struct Sink(std::rc::Rc<std::cell::RefCell<Vec<u8>>>);
        impl std::io::Write for Sink {
            fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
                self.0.borrow_mut().extend_from_slice(buf);
                Ok(buf.len())
            }
            fn flush(&mut self) -> std::io::Result<()> {
                Ok(())
            }
        }
        let sent = |key: &str| {
            let mut a = asking_for_a_key();
            let sink = Sink::default();
            let backend = CrosstermBackend::new(sink.clone());
            let mut terminal = Terminal::with_options(
                backend,
                TerminalOptions {
                    viewport: Viewport::Fixed(Rect::new(0, 0, 100, 30)),
                },
            )
            .unwrap();
            for c in key.chars() {
                a.key(press(KeyCode::Char(c)));
                terminal
                    .draw(|f| draw(f, &a, &Theme::new(false, true)))
                    .unwrap();
            }
            a.key(press(KeyCode::Esc));
            terminal
                .draw(|f| draw(f, &a, &Theme::new(false, true)))
                .unwrap();
            sink.0.borrow().clone()
        };
        let bytes = sent(SECRET);
        let text = String::from_utf8_lossy(&bytes).into_owned();
        assert!(
            !bytes.is_empty() && !shows_part_of(&text, SECRET),
            "{text:?}"
        );
        let other: String = SECRET.chars().rev().collect();
        assert_eq!(
            bytes,
            sent(&other),
            "the same bytes for any key of the same length"
        );
    }

    #[test]
    fn the_popups_draw_on_a_small_window_and_the_form_says_what_went_wrong() {
        let mut a = asking_for_a_key();
        a.key(press(KeyCode::Enter));
        // Ollama needs no key, so it saved: the form is gone, and what was added is listed.
        assert!(a.popup.is_none());
        let list = screen(&a, 120, 30);
        assert!(
            list.contains("ollama") && list.contains("http://localhost:11434/v1"),
            "{list}"
        );
        for code in ['a', 'e', 's', 'x'] {
            a.key(press(KeyCode::Char(code)));
            for (w, h) in [(64, 16), (100, 24)] {
                screen(&a, w, h);
            }
            a.key(press(KeyCode::Esc));
        }
        // A refusal is on the form, in full.
        a.key(press(KeyCode::Char('a')));
        a.key(press(KeyCode::Char('5')));
        type_key(&mut a, "ollama");
        a.key(press(KeyCode::Tab));
        a.key(press(KeyCode::Tab));
        type_key(&mut a, "http://x");
        a.key(press(KeyCode::Enter));
        a.key(press(KeyCode::Enter));
        a.key(press(KeyCode::Enter));
        let text = screen(&a, 120, 36);
        assert!(text.contains("already exists"), "{text}");
    }

    #[test]
    fn seven_tabs_still_fit_the_narrowest_window() {
        let mut a = app("");
        for width in [64, 70, 90] {
            let text = screen(&a, width, 16);
            for title in Tab::ALL.iter().map(|t| t.title()) {
                assert!(text.contains(title), "{width}: {title}\n{text}");
            }
        }
        a.snap.checks.push(crate::tui::data::Check {
            state: State::Fail,
            text: "x".into(),
        });
        assert!(
            screen(&a, 64, 16).contains("Health ⚠1"),
            "{}",
            screen(&a, 64, 16)
        );
    }
}
