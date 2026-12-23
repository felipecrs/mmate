//! What the thinking measured at each reasoning level says about a model's `reasoning`. A server can accept a level's
//! name and ignore it, so accepting it proves nothing (docs/adr/0032-a-reasoning-level-is-measured.md).

use super::checks::Status;
use crate::config::{CLAUDE_LEVELS, Off, Reasoning};

/// A level no model has: what the server does with a name it ignores.
pub const GARBAGE: &str = "mmate-not-a-level";

/// The thinking of one kind of request, over its samples. Thinking varies from run to run, more so on a router that
/// picks among hosts, so two kinds only differ when their samples say so.
#[derive(Debug, Clone, Copy)]
pub struct Range {
    pub lo: u64,
    pub mid: u64,
    pub hi: u64,
}

impl Range {
    pub fn of(mut samples: Vec<u64>) -> Range {
        samples.sort_unstable();
        Range {
            lo: samples.first().copied().unwrap_or(0),
            mid: samples.get(samples.len() / 2).copied().unwrap_or(0),
            hi: samples.last().copied().unwrap_or(0),
        }
    }

    /// Cannot be told apart from `other`.
    pub fn like(self, other: Range) -> bool {
        (self.lo <= other.hi && other.lo <= self.hi) || close(self.mid, other.mid)
    }

    /// Clearly thinks less than `other`.
    pub fn lighter(self, other: Range) -> bool {
        self.hi < other.lo && !self.like(other)
    }
}

pub struct Measured {
    /// Each accepted level, the declared ones first and in their order, then the rest in their usual order.
    pub levels: Vec<(String, Range)>,
    /// With no effort sent.
    pub none: Range,
    /// With a made-up level, when the server takes one.
    pub garbage: Option<Range>,
    /// With what `off` sends, when the config has an `off`.
    pub off: Option<Range>,
    /// The server refuses what `off` sends.
    pub off_refused: bool,
}

pub struct Verdict {
    pub status: Status,
    pub title: String,
    /// The `reasoning` that cures what the title says, when one does.
    pub fix: Option<Reasoning>,
}

/// Two medians too near to tell apart.
pub fn close(a: u64, b: u64) -> bool {
    a.abs_diff(b) <= a.max(b) / 5 + 5
}

fn listed(levels: &[&str]) -> String {
    levels
        .iter()
        .map(|l| format!("`{l}`"))
        .collect::<Vec<_>>()
        .join(", ")
}

pub fn judge(current: &Reasoning, m: &Measured) -> Verdict {
    let of = |level: &str| m.levels.iter().find(|(l, _)| l == level).map(|(_, v)| *v);
    let verdict = |status, title: String| Verdict {
        status,
        title,
        fix: None,
    };
    if !m.off_refused && !m.levels.is_empty() && m.levels.iter().all(|(_, v)| v.like(m.none)) {
        return match m.garbage {
            Some(_) => verdict(
                Status::Warn,
                "no level changes how much it thinks: the server may ignore `reasoning.param`"
                    .into(),
            ),
            None => verdict(
                Status::Info,
                "no level changed how much it thought about a small puzzle".into(),
            ),
        };
    }
    // Names the server ignores: they think as a made-up one does.
    let ignored: Vec<&str> = m
        .garbage
        .into_iter()
        .flat_map(|g| m.levels.iter().filter(move |(_, v)| v.like(g)))
        .map(|(l, _)| l.as_str())
        .collect();
    let declared: Vec<(&str, Range)> = current
        .levels
        .iter()
        .filter_map(|l| of(l).map(|v| (l.as_str(), v)))
        .collect();
    let mut problems = vec![];
    let twins: Vec<&str> = declared
        .iter()
        .map(|(l, _)| *l)
        .filter(|l| ignored.contains(l))
        .collect();
    if twins.len() > 1 {
        problems.push(format!(
            "{} think as much as a made-up level",
            listed(&twins)
        ));
    }
    if m.garbage.is_some_and(|g| g.like(m.none))
        && !declared.is_empty()
        && declared.iter().all(|(_, v)| v.lighter(m.none))
    {
        problems.push("no declared level thinks as much as no effort does".into());
    }
    if let Some(w) = declared.windows(2).find(|w| w[1].1.lighter(w[0].1)) {
        problems.push(format!("`{}` thinks less than `{}`", w[1].0, w[0].0));
    }
    let dead_off = m.off.is_some_and(|off| off.like(m.none))
        && m.levels.iter().any(|(_, v)| v.lighter(m.none));
    if dead_off {
        problems.push("`off` thinks as much as no effort does".into());
    }
    if m.off_refused {
        problems.push("the server refuses what `off` sends".into());
    }
    if problems.is_empty() {
        return verdict(
            Status::Ok,
            "each declared level thinks more than the one below it".into(),
        );
    }

    // One name stays for the mode every ignored name reaches.
    let keep = declared
        .iter()
        .map(|(l, _)| *l)
        .find(|l| ignored.contains(l))
        .or_else(|| ignored.iter().copied().find(|l| *l == "medium"))
        .or_else(|| ignored.first().copied());
    let mut arms: Vec<(&str, Range)> = vec![];
    for (l, v) in &m.levels {
        if ignored.contains(&l.as_str()) && keep != Some(l.as_str()) {
            continue;
        }
        // Where it was, unless its samples clearly put it below what comes before it.
        let mut at = arms.len();
        while at > 0 && v.lighter(arms[at - 1].1) {
            at -= 1;
        }
        arms.insert(at, (l.as_str(), *v));
    }
    let mut fix = current.clone();
    fix.levels = arms.iter().map(|(l, _)| l.to_string()).collect();
    fix.map.clear();
    // `map` where one of Claude Code's levels would reach a lighter mode than a lower one, or `max` not the
    // heaviest. When names are ignored they say nothing, so the levels are spread by weight instead: with three or
    // fewer, `high` reaches the heaviest.
    let n = fix.levels.len();
    let mut floor = 0;
    for (pos, claude) in CLAUDE_LEVELS.iter().enumerate() {
        let natural = fix.level_for(claude);
        let mut at = match fix.levels.iter().position(|l| *l == natural) {
            Some(at) if ignored.is_empty() => at,
            _ if n <= 3 => pos.min(n - 1),
            _ => (pos * (n - 1) + 2) / (CLAUDE_LEVELS.len() - 1),
        };
        at = if pos == CLAUDE_LEVELS.len() - 1 {
            n - 1
        } else {
            at.max(floor)
        };
        floor = at;
        if natural != fix.levels[at] {
            fix.map.insert(claude.to_string(), fix.levels[at].clone());
        }
    }
    if m.off_refused || (dead_off && arms.first().is_some_and(|(_, v)| v.lighter(m.none))) {
        fix.off = Some(Off::Level(fix.levels[0].clone()));
    }
    Verdict {
        status: Status::Warn,
        title: problems.join("; "),
        fix: (fix != *current).then_some(fix),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reasoning(levels: &[&str], off: Option<&str>) -> Reasoning {
        Reasoning {
            levels: levels.iter().map(|l| l.to_string()).collect(),
            off: off.map(|o| Off::Level(o.into())),
            ..Reasoning::default()
        }
    }

    /// Samples that agree, as a model at temperature 0 on one host gives.
    fn pt(v: u64) -> Range {
        Range::of(vec![v; 3])
    }

    fn levels(measured: &[(&str, u64)]) -> Vec<(String, Range)> {
        measured
            .iter()
            .map(|(l, v)| (l.to_string(), pt(*v)))
            .collect()
    }

    /// The numbers of the issue (GLM-5.3 behind an OpenAI-compatible endpoint): the server takes every name, and only
    /// `low` and `high` change anything. The expected config is the one that was measured by hand.
    #[test]
    fn ignored_names_collapse_into_one_and_the_ladder_is_sorted_by_thinking() {
        let current = reasoning(&["low", "medium", "high", "xhigh", "max"], Some("none"));
        let v = judge(
            &current,
            &Measured {
                levels: levels(&[
                    ("low", 7),
                    ("medium", 176),
                    ("high", 19),
                    ("xhigh", 176),
                    ("max", 176),
                ]),
                none: pt(176),
                garbage: Some(pt(176)),
                off: Some(pt(176)),
                off_refused: false,
            },
        );
        assert_eq!(v.status, Status::Warn);
        for part in ["`medium`, `xhigh`, `max`", "`high` thinks less", "`off`"] {
            assert!(v.title.contains(part), "{}", v.title);
        }
        let fix = v.fix.expect("a fix");
        assert_eq!(fix.levels, ["low", "high", "medium"]);
        assert_eq!(
            fix.map,
            [("medium", "high"), ("high", "medium")]
                .map(|(a, b)| (a.to_string(), b.to_string()))
                .into()
        );
        assert_eq!(fix.off, Some(Off::Level("low".into())));
        // Claude Code's `high` and `max` reach the heaviest mode.
        assert_eq!(fix.level_for("high"), "medium");
        assert_eq!(fix.level_for("max"), "medium");
        // And the fixed config passes.
        let again = judge(
            &fix,
            &Measured {
                levels: levels(&[("low", 7), ("high", 19), ("medium", 176)]),
                none: pt(176),
                garbage: Some(pt(176)),
                off: Some(pt(7)),
                off_refused: false,
            },
        );
        assert_eq!(again.status, Status::Ok, "{}", again.title);
    }

    #[test]
    fn a_ladder_that_climbs_is_left_alone() {
        let v = judge(
            &reasoning(&["low", "medium", "high"], None),
            &Measured {
                levels: levels(&[("low", 40), ("medium", 150), ("high", 400)]),
                none: pt(150),
                // The default mode is `medium`, which one declared name may well reach.
                garbage: Some(pt(150)),
                off: None,
                off_refused: false,
            },
        );
        assert_eq!(v.status, Status::Ok, "{}", v.title);
        assert!(v.fix.is_none());
    }

    #[test]
    fn a_default_above_every_declared_level_brings_in_a_name_that_reaches_it() {
        let v = judge(
            &reasoning(&["low", "high"], None),
            &Measured {
                levels: levels(&[("low", 20), ("high", 60), ("medium", 400), ("max", 400)]),
                none: pt(400),
                garbage: Some(pt(400)),
                off: None,
                off_refused: false,
            },
        );
        assert_eq!(v.status, Status::Warn, "{}", v.title);
        assert_eq!(v.fix.expect("a fix").levels, ["low", "high", "medium"]);
    }

    #[test]
    fn a_refused_off_points_at_the_lightest_level_and_honored_names_keep_their_meaning() {
        let v = judge(
            &reasoning(&["minimal", "low", "medium", "high"], Some("none")),
            &Measured {
                levels: levels(&[("minimal", 10), ("low", 40), ("medium", 80), ("high", 160)]),
                none: pt(80),
                garbage: None,
                off: None,
                off_refused: true,
            },
        );
        let fix = v.fix.expect("a fix");
        assert_eq!(fix.off, Some(Off::Level("minimal".into())));
        // `xhigh` alone would reach `medium`, below `high`.
        assert_eq!(fix.map, [("xhigh".to_string(), "high".to_string())].into());
    }

    /// What three samples of GLM-5.3 on OpenRouter gave: the lower levels overlap, so their medians alone would
    /// reorder the ladder on noise. Only the refused `off` is wrong.
    #[test]
    fn samples_that_overlap_are_not_taken_for_a_difference() {
        let range = |lo, mid, hi| Range { lo, mid, hi };
        let v = judge(
            &reasoning(&["low", "medium", "high"], Some("none")),
            &Measured {
                levels: vec![
                    ("low".into(), range(80, 117, 290)),
                    ("medium".into(), range(60, 80, 130)),
                    ("high".into(), range(100, 117, 160)),
                ],
                none: range(900, 1095, 1400),
                garbage: None,
                off: None,
                off_refused: true,
            },
        );
        assert_eq!(v.title, "the server refuses what `off` sends");
        let fix = v.fix.expect("a fix");
        assert_eq!(fix.levels, ["low", "medium", "high"]);
        assert_eq!(fix.off, Some(Off::Level("low".into())));
    }

    #[test]
    fn levels_that_all_think_alike_are_reported_without_a_fix() {
        let same = |garbage: Option<u64>| Measured {
            levels: levels(&[("low", 100), ("high", 102)]),
            none: pt(101),
            garbage: garbage.map(pt),
            off: None,
            off_refused: false,
        };
        let current = reasoning(&["low", "high"], None);
        let ignored = judge(&current, &same(Some(99)));
        assert_eq!(
            (ignored.status, ignored.fix.is_none()),
            (Status::Warn, true)
        );
        // A server that refuses unknown names does read the level: maybe the puzzle was too small.
        assert_eq!(judge(&current, &same(None)).status, Status::Info);
    }
}
