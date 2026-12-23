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
        self.overlaps(other) || close(self.mid, other.mid)
    }

    fn overlaps(self, other: Range) -> bool {
        self.lo <= other.hi && other.lo <= self.hi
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
    if !m.off_refused
        && !m.levels.is_empty()
        && m.levels.iter().all(|(_, v)| close(v.mid, m.none.mid))
    {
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
    // Names the server ignores: they think as a made-up one does. Both the samples and the medians must say so: either
    // alone happens to levels that differ.
    let ignored: Vec<&str> = m
        .garbage
        .into_iter()
        .flat_map(|g| {
            m.levels
                .iter()
                .filter(move |(_, v)| v.overlaps(g) && close(v.mid, g.mid))
        })
        .map(|(l, _)| l.as_str())
        .collect();
    let is_declared = |level: &str| current.levels.iter().any(|d| d == level);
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
    // One declared name may well be the honest default. Two that match the made-up one say the server ignores names.
    let names_lie = twins.len() > 1;
    if names_lie {
        problems.push(format!(
            "{} think as much as a made-up level",
            listed(&twins)
        ));
    }
    let unreachable = m.garbage.is_some_and(|g| close(g.mid, m.none.mid))
        && !declared.is_empty()
        && declared.iter().all(|(_, v)| v.lighter(m.none));
    if unreachable {
        problems.push("no declared level thinks as much as no effort does".into());
    }
    // Every pair, not only neighbours. A level that is ignored and not declared is not part of the ladder.
    let ladder: Vec<(&str, Range)> = m
        .levels
        .iter()
        .map(|(l, v)| (l.as_str(), *v))
        .filter(|(l, _)| is_declared(l) || !ignored.contains(l))
        .collect();
    let inverted = ladder.iter().enumerate().find_map(|(at, (l, v))| {
        let below = ladder[..at].iter().find(|(_, u)| v.lighter(*u))?;
        Some((*l, below.0))
    });
    if let Some((high, low)) = inverted {
        problems.push(format!("`{high}` thinks less than `{low}`"));
    }
    let reorder = !problems.is_empty();
    let dead_off = m.off.is_some_and(|off| close(off.mid, m.none.mid))
        && m.levels.iter().any(|(_, v)| v.lighter(m.none));
    if dead_off {
        problems.push("`off` thinks as much as no effort does".into());
    }
    if m.off_refused {
        problems.push("the server refuses what `off` sends".into());
    }
    if problems.is_empty() {
        return verdict(Status::Ok, "no level is ignored or out of order".into());
    }

    // What is not found wrong stays: a problem with `off` alone keeps `levels` and `map`. A server that refuses unknown
    // names has a finding about the ones it takes, which this fix replaces, so it holds them too.
    let mut fix = current.clone();
    if m.garbage.is_none() {
        fix.levels = ladder.iter().map(|(l, _)| l.to_string()).collect();
    }
    if reorder {
        // The name that stays for the mode every ignored name reaches.
        let keep = twins.first().copied().or_else(|| {
            let medium = ignored.iter().copied().find(|l| *l == "medium");
            unreachable
                .then(|| medium.or_else(|| ignored.first().copied()))
                .flatten()
        });
        let mut arms: Vec<(&str, Range)> = vec![];
        for (l, v) in &m.levels {
            if ignored.contains(&l.as_str()) && keep != Some(l.as_str()) {
                continue;
            }
            // Where it was, unless its samples clearly put it below one before it.
            let at = arms
                .iter()
                .position(|(_, u)| v.lighter(*u))
                .unwrap_or(arms.len());
            arms.insert(at, (l.as_str(), *v));
        }
        fix.levels = arms.iter().map(|(l, _)| l.to_string()).collect();
        // A name kept for the ignored ones says nothing about its weight, so the names are not gone by.
        spread(&mut fix, keep.is_some());
    }
    let lightest = fix
        .levels
        .first()
        .filter(|l| m.off_refused || (dead_off && of(l).is_some_and(|v| v.lighter(m.none))));
    if let Some(level) = lightest {
        fix.off = Some(Off::Level(level.clone()));
    }
    Verdict {
        status: Status::Warn,
        title: problems.join("; "),
        fix: (fix != *current).then_some(fix),
    }
}

/// Points Claude Code's levels at `fix.levels`: `map` gets an entry where a level would reach a lighter mode than a
/// lower one, or `max` not the heaviest. The user's own entries stay while what they point at does. `by_weight` spreads
/// the levels over the ladder whatever their names are: with three or fewer, `high` reaches the top.
fn spread(fix: &mut Reasoning, by_weight: bool) {
    let levels = &fix.levels;
    fix.map.retain(|_, to| levels.contains(to));
    let Some(top) = fix.levels.len().checked_sub(1) else {
        return;
    };
    let mut floor = 0;
    for (pos, claude) in CLAUDE_LEVELS.iter().enumerate() {
        let mapped = fix.map.contains_key(*claude);
        let natural = fix.level_for(claude);
        let mut at = match fix.levels.iter().position(|l| *l == natural) {
            Some(at) if mapped || !by_weight => at,
            _ if top < 3 => pos.min(top),
            _ => (pos * top + 2) / (CLAUDE_LEVELS.len() - 1),
        };
        if !mapped {
            at = if pos == CLAUDE_LEVELS.len() - 1 {
                top
            } else {
                at.max(floor)
            };
            if natural != fix.levels[at] {
                fix.map.insert(claude.to_string(), fix.levels[at].clone());
            }
        }
        floor = floor.max(at);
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
    fn a_refused_off_points_at_the_lightest_level_and_leaves_the_rest() {
        let v = judge(
            &reasoning(&["low", "medium", "high"], Some("none")),
            &Measured {
                // `xhigh` was taken too, though the config lacks it.
                levels: levels(&[("low", 40), ("medium", 80), ("high", 160), ("xhigh", 300)]),
                none: pt(80),
                garbage: None,
                off: None,
                off_refused: true,
            },
        );
        let fix = v.fix.expect("a fix");
        assert_eq!(fix.off, Some(Off::Level("low".into())));
        assert_eq!(fix.levels, ["low", "medium", "high", "xhigh"]);
        assert!(fix.map.is_empty());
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

    /// Accepting anything, a server may still honor its names: the one that matches the default is the default.
    #[test]
    fn a_dead_off_alone_changes_only_off() {
        let current = reasoning(&["low", "medium", "high"], Some("none"));
        let v = judge(
            &current,
            &Measured {
                levels: levels(&[
                    ("minimal", 200),
                    ("low", 80),
                    ("medium", 200),
                    ("high", 500),
                ]),
                none: pt(200),
                garbage: Some(pt(200)),
                off: Some(pt(200)),
                off_refused: false,
            },
        );
        assert_eq!(v.title, "`off` thinks as much as no effort does");
        let fix = v.fix.expect("a fix");
        assert_eq!((&fix.levels, &fix.map), (&current.levels, &current.map));
        assert_eq!(fix.off, Some(Off::Level("low".into())));
    }

    #[test]
    fn the_users_map_entries_stay() {
        let mut current = reasoning(&["low", "medium", "high"], Some("none"));
        current.map = [("max", "medium"), ("xhigh", "medium")]
            .map(|(a, b)| (a.to_string(), b.to_string()))
            .into();
        let measured = |levels| Measured {
            levels,
            none: pt(200),
            garbage: None,
            off: None,
            off_refused: true,
        };
        let v = judge(
            &current,
            &measured(levels(&[("low", 40), ("medium", 200), ("high", 500)])),
        );
        assert_eq!(v.fix.expect("a fix").map, current.map);
        // Reordering keeps them too.
        let v = judge(
            &current,
            &measured(levels(&[("low", 40), ("medium", 500), ("high", 200)])),
        );
        let fix = v.fix.expect("a fix");
        assert_eq!(fix.levels, ["low", "high", "medium"]);
        assert_eq!(
            (fix.level_for("max"), fix.level_for("xhigh")),
            ("medium".into(), "medium".into())
        );
    }

    /// An undeclared level the server takes is put by what it thinks, not by its name.
    #[test]
    fn a_level_lighter_than_its_name_is_found_among_the_undeclared_ones() {
        let v = judge(
            &reasoning(&["low", "high"], None),
            &Measured {
                levels: levels(&[("low", 20), ("high", 400), ("xhigh", 50)]),
                none: pt(400),
                garbage: None,
                off: None,
                off_refused: false,
            },
        );
        assert_eq!(v.title, "`xhigh` thinks less than `high`");
        let fix = v.fix.expect("a fix");
        assert_eq!(fix.levels, ["low", "xhigh", "high"]);
        assert_eq!(fix.level_for("xhigh"), "high");
        assert_eq!(fix.level_for("max"), "high");
    }

    #[test]
    fn noise_is_not_taken_for_an_ignored_name_and_hides_no_inversion() {
        let range = |lo, mid, hi| Range { lo, mid, hi };
        let measured = |levels, garbage, none| Measured {
            levels,
            none,
            garbage,
            off: None,
            off_refused: false,
        };
        let noisy = range(110, 400, 740);
        let v = judge(
            &reasoning(&["medium", "high"], None),
            &measured(
                vec![
                    ("medium".into(), range(120, 360, 600)),
                    ("high".into(), range(300, 600, 900)),
                ],
                Some(noisy),
                noisy,
            ),
        );
        assert_eq!(v.status, Status::Ok, "{}", v.title);
        // The noisy one in the middle overlaps both, which does not excuse `high` thinking less than `low`.
        let v = judge(
            &reasoning(&["low", "medium", "high"], None),
            &measured(
                vec![
                    ("low".into(), pt(200)),
                    ("medium".into(), range(5, 100, 250)),
                    ("high".into(), pt(10)),
                ],
                None,
                pt(200),
            ),
        );
        assert_eq!(v.title, "`high` thinks less than `low`");
    }

    /// The server of the issue with fewer levels declared: the name brought in for the default mode says nothing, so
    /// `high` still reaches it and `medium` the lighter `high` mode, as the hand-made config does.
    #[test]
    fn a_borrowed_default_name_does_not_move_medium_to_the_top() {
        for declared in [&["low", "high"][..], &["low", "medium", "high"]] {
            let v = judge(
                &reasoning(declared, None),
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
                    off: None,
                    off_refused: false,
                },
            );
            let fix = v.fix.expect("a fix");
            assert_eq!(fix.levels, ["low", "high", "medium"], "{declared:?}");
            let reach = ["low", "medium", "high", "max"].map(|l| fix.level_for(l));
            assert_eq!(reach, ["low", "high", "medium", "medium"], "{declared:?}");
        }
    }

    /// Medians near the made-up level's prove nothing when the samples are apart.
    #[test]
    fn levels_whose_samples_are_apart_from_the_made_up_one_are_not_ignored() {
        let range = |lo, mid, hi| Range { lo, mid, hi };
        let v = judge(
            &reasoning(&["low", "medium", "high"], None),
            &Measured {
                levels: vec![
                    ("low".into(), range(45, 76, 79)),
                    ("medium".into(), range(91, 113, 116)),
                    ("high".into(), range(131, 132, 150)),
                ],
                none: range(700, 705, 738),
                garbage: Some(range(91, 113, 116)),
                off: None,
                off_refused: false,
            },
        );
        assert!(
            !v.title.contains("made-up level`") && !v.title.contains("think as much as a made-up"),
            "{}",
            v.title
        );
    }
}
