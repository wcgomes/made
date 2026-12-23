//! The lanes of the commit graph: which column each commit is drawn in and
//! which lines cross its row.
//!
//! A pure function of the commit list. A lane is a line of history on its way
//! down to a commit that is still to come; it keeps its column until it gets
//! there, so a branch has a line of its own down to where it forked. Where
//! several lanes wait for the same commit they meet in its node.

use std::collections::{HashMap, HashSet};

use made_remote::git_history::{Commit, CommitId, CommitRef};

/// The line of the current branch, from `HEAD` down through first parents.
pub const HEAD_LANE: u8 = 0;

/// Number of colors the other lanes take in turn; they are numbered from 1.
pub const LANE_COLORS: u8 = 5;

/// Lanes past this column are followed but not kept for painting: no explorer
/// is wide enough to show them.
pub const MAX_PAINTED_LANES: usize = 48;

/// Lanes followed at once. A repository decides how many parents and branch
/// tips there are, so the work of a row is bounded; a commit whose lane was
/// not followed starts one of its own.
const MAX_LANES: usize = 512;

/// The shape of a commit's node.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum NodeShape {
    /// One parent, or none.
    Plain,
    /// More than one parent.
    Merge,
    /// The commit checked out, whatever its parents.
    Head,
}

/// Which part of a row a line crosses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SegmentPart {
    /// From the top edge to the bottom edge, past the node.
    Pass,
    /// From the top edge into the node.
    In,
    /// From the node to the bottom edge.
    Out,
}

/// One line within a row. For [`SegmentPart::In`] `to` is the node's column,
/// for [`SegmentPart::Out`] `from` is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Segment {
    /// Column at the upper end.
    pub from: u16,
    /// Column at the lower end.
    pub to: u16,
    /// Lane color: [`HEAD_LANE`] or one of [`LANE_COLORS`].
    pub color: u8,
    /// Part of the row it crosses.
    pub part: SegmentPart,
}

/// The graph beside one commit.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct GraphRow {
    /// Column of the node.
    pub column: u16,
    /// Color of the node.
    pub color: u8,
    /// Its shape.
    pub shape: NodeShape,
    /// The lines of the row.
    pub segments: Vec<Segment>,
    /// Colors of the lanes that leave the row at the bottom, by column.
    pub below: Vec<u8>,
    /// Columns the row takes up.
    pub width: u16,
}

#[derive(Clone, Copy)]
struct Lane {
    /// The commit it leads to.
    to: usize,
    color: u8,
}

fn is_head(commit: &Commit) -> bool {
    commit.refs.iter().any(|reference| {
        matches!(
            reference,
            CommitRef::Head | CommitRef::Local { current: true, .. }
        )
    })
}

fn narrow(column: usize) -> u16 {
    u16::try_from(column).unwrap_or(u16::MAX)
}

/// The graph of `commits`, one row each. Every commit must come before its
/// parents; a parent that is not listed leaves its lane open at the end.
pub fn layout(commits: &[Commit]) -> Vec<GraphRow> {
    let mut numbers: HashMap<CommitId, usize> = HashMap::with_capacity(commits.len());
    let mut number = |id: CommitId| {
        let next = numbers.len();
        *numbers.entry(id).or_insert(next)
    };
    let mut turn = 0;
    let mut next_color = || {
        turn = turn % LANE_COLORS + 1;
        turn
    };
    let mut lanes: Vec<Lane> = Vec::new();
    // By commit number: the row that last looked for its lane and where it is.
    let mut found: Vec<(usize, usize)> = Vec::new();
    let mut rows = Vec::with_capacity(commits.len());
    for (row, commit) in commits.iter().enumerate() {
        let id = number(commit.id);
        let head = is_head(commit);
        let arriving = lanes.iter().position(|lane| lane.to == id);
        let color = if head
            || lanes
                .iter()
                .any(|lane| lane.to == id && lane.color == HEAD_LANE)
        {
            HEAD_LANE
        } else {
            arriving.map_or_else(&mut next_color, |at| lanes[at].color)
        };
        let column = arriving.unwrap_or(lanes.len());
        let mut segments = Vec::new();
        let mut line = |from: usize, to: usize, color, part| {
            if from.max(to) < MAX_PAINTED_LANES {
                segments.push(Segment {
                    from: narrow(from),
                    to: narrow(to),
                    color,
                    part,
                });
            }
        };
        let first_parent = commit.parents.first().map(|parent| Lane {
            to: number(*parent),
            color,
        });
        let mut below: Vec<Lane> = Vec::with_capacity(lanes.len() + 1);
        for (at, lane) in lanes.iter().enumerate() {
            if lane.to == id {
                line(at, column, lane.color, SegmentPart::In);
                if at == column {
                    if let Some(own) = first_parent {
                        line(column, below.len(), color, SegmentPart::Out);
                        below.push(own);
                    }
                }
            } else {
                line(at, below.len(), lane.color, SegmentPart::Pass);
                below.push(*lane);
            }
        }
        if arriving.is_none() {
            if let Some(own) = first_parent.filter(|_| head || below.len() < MAX_LANES) {
                line(column, below.len(), color, SegmentPart::Out);
                below.push(own);
            }
        }
        if commit.parents.len() > 1 {
            // A line of history that already leads to a parent is joined rather
            // than drawn twice.
            let mut place = |to: usize, at: usize| {
                if found.len() <= to {
                    found.resize(to + 1, (usize::MAX, 0));
                }
                let known = found[to].0 == row;
                if !known {
                    found[to] = (row, at);
                }
                (known, found[to].1)
            };
            for (at, lane) in below.iter().enumerate() {
                place(lane.to, at);
            }
            let mut joined = HashSet::from([number(commit.parents[0])]);
            for parent in &commit.parents[1..] {
                let to = number(*parent);
                if !joined.insert(to) {
                    continue;
                }
                let (known, at) = place(to, below.len());
                if !known {
                    if below.len() >= MAX_LANES {
                        // Not followed, and found by no later parent either.
                        continue;
                    }
                    below.push(Lane {
                        to,
                        color: next_color(),
                    });
                }
                line(column, at, below[at].color, SegmentPart::Out);
            }
        }
        rows.push(GraphRow {
            column: narrow(column),
            color,
            shape: if head {
                NodeShape::Head
            } else if commit.parents.len() > 1 {
                NodeShape::Merge
            } else {
                NodeShape::Plain
            },
            segments,
            below: below
                .iter()
                .take(MAX_PAINTED_LANES)
                .map(|lane| lane.color)
                .collect(),
            width: narrow(lanes.len().max(below.len()).max(column + 1)),
        });
        lanes = below;
    }
    rows
}

#[cfg(test)]
mod tests {
    use super::*;

    fn id(name: char) -> CommitId {
        CommitId::parse(&format!("{:040x}", name as u32)).unwrap()
    }

    /// `a:bc` is commit `a` with parents `b` and `c`; a leading `*` marks
    /// `HEAD`.
    fn graph(text: &str) -> Vec<GraphRow> {
        let commits: Vec<Commit> = text
            .split_whitespace()
            .map(|commit| {
                let (name, parents) = commit.split_once(':').unwrap();
                Commit {
                    id: id(name.chars().last().unwrap()),
                    parents: parents.chars().map(id).collect(),
                    author: String::new(),
                    date: String::new(),
                    refs: name
                        .starts_with('*')
                        .then_some(CommitRef::Head)
                        .into_iter()
                        .collect(),
                    subject: String::new(),
                }
            })
            .collect();
        layout(&commits)
    }

    #[test]
    fn a_crafted_history_is_laid_out_in_bounded_work() {
        let id = |number: usize| CommitId::parse(&format!("{number:040x}")).unwrap();
        let make = |number: usize, parents: Vec<CommitId>| Commit {
            id: id(number),
            parents,
            author: String::new(),
            date: String::new(),
            refs: Vec::new(),
            subject: String::new(),
        };
        let started = std::time::Instant::now();
        // One commit with as many parents as fit an answer, some twice.
        let mut parents: Vec<CommitId> = (1..=190_000).map(id).collect();
        parents.extend((1..=100).map(id));
        let rows = layout(&[make(0, parents)]);
        assert!(rows[0].segments.len() <= MAX_PAINTED_LANES);
        // Every commit opens twenty lanes that never close.
        let wide: Vec<Commit> = (0..5_000)
            .map(|number| {
                let parents = (0..20).map(|parent| id(1_000_000 + number * 20 + parent));
                make(number, parents.collect())
            })
            .collect();
        let rows = layout(&wide);
        assert!(rows
            .iter()
            .all(|row| usize::from(row.width) <= MAX_LANES + 1));
        // Quadratic work took over ten times this in an optimized build.
        assert!(
            started.elapsed() < std::time::Duration::from_secs(5),
            "{:?}",
            started.elapsed()
        );
    }

    fn columns(rows: &[GraphRow]) -> Vec<u16> {
        rows.iter().map(|row| row.column).collect()
    }

    /// Every line that leaves a row is met by one of the same color in the
    /// next, so no line breaks or changes color between rows.
    fn assert_joined(rows: &[GraphRow]) {
        for pair in rows.windows(2) {
            for (column, color) in pair[0].below.iter().enumerate() {
                assert!(
                    pair[1]
                        .segments
                        .iter()
                        .any(|segment| segment.part != SegmentPart::Out
                            && usize::from(segment.from) == column
                            && segment.color == *color),
                    "lane {column} breaks: {pair:?}"
                );
            }
        }
    }

    #[test]
    fn a_straight_history_is_one_lane_of_the_current_branch() {
        let rows = graph("*a:b b:c c:");
        assert_eq!(columns(&rows), [0, 0, 0]);
        assert!(rows.iter().all(|row| row.color == HEAD_LANE));
        assert_eq!(rows[0].shape, NodeShape::Head);
        assert!(rows[2].below.is_empty(), "the first commit ends its lane");
        assert_joined(&rows);
    }

    #[test]
    fn a_merge_has_a_line_to_each_parent_and_the_lanes_meet_at_the_fork() {
        let rows = graph("*m:ab b:c a:c c:");
        assert_eq!(columns(&rows), [0, 1, 0, 0]);
        let out: Vec<_> = rows[0]
            .segments
            .iter()
            .filter(|segment| segment.part == SegmentPart::Out)
            .map(|segment| segment.to)
            .collect();
        assert_eq!(out, [0, 1]);
        let into_fork = rows[3]
            .segments
            .iter()
            .filter(|segment| segment.part == SegmentPart::In)
            .count();
        assert_eq!(into_fork, 2);
        assert_eq!(rows[3].color, HEAD_LANE);
        assert_joined(&rows);
    }

    #[test]
    fn a_branch_keeps_its_lane_down_to_where_it_forked() {
        // `x` and `y` are unmerged branches off `c`, below two commits of the
        // current branch.
        let rows = graph("x:c y:c *a:b b:c c:d d:");
        assert_eq!(columns(&rows), [0, 1, 2, 2, 0, 0]);
        assert_eq!(rows[3].width, 3);
        assert_ne!(rows[0].color, rows[1].color);
        // The current branch keeps its color past the fork, whatever the
        // column.
        assert_eq!(rows[4].color, HEAD_LANE);
        assert_eq!(rows[5].color, HEAD_LANE);
        assert_joined(&rows);
    }

    #[test]
    fn newer_commits_above_head_keep_their_own_color() {
        let rows = graph("r:a *a:b b:");
        assert_eq!(columns(&rows), [0, 0, 0]);
        assert_ne!(rows[0].color, HEAD_LANE);
        assert_ne!(rows[1].segments[0].color, HEAD_LANE);
        assert_eq!(rows[1].color, HEAD_LANE);
        assert_eq!(rows[2].color, HEAD_LANE);
        assert_joined(&rows);
    }

    #[test]
    fn merges_shapes_and_joined_parents() {
        // `n` merges `b`, which the lane of `a` already leads to.
        let rows = graph("*a:b n:cb b:c c:");
        assert_eq!(rows[1].shape, NodeShape::Merge);
        assert_eq!(rows[1].width, 2, "no lane is drawn twice");
        assert_eq!(rows[2].shape, NodeShape::Plain);
        assert_joined(&rows);
    }

    #[test]
    fn many_lanes_are_followed_and_not_kept() {
        let text: String = (0..100u32)
            .map(|at| format!("{}:z ", char::from_u32(0x4e00 + at).unwrap()))
            .chain(["z:".to_owned()])
            .collect();
        let rows = graph(&text);
        assert_eq!(rows[99].width, 100);
        assert!(rows
            .iter()
            .all(|row| row.segments.len() <= MAX_PAINTED_LANES + 1
                && row.below.len() <= MAX_PAINTED_LANES));
        assert_eq!(rows[100].column, 0);
    }
}
