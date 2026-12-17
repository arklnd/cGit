//! Lane layout for the commit graph.
//!
//! Commits arrive newest first in topological order (every commit before its parents). Each
//! open branch occupies a *lane* that waits for the commit it expects next. A commit sits in the
//! lane waiting for it, its first parent continues in that lane, and further parents either
//! join a lane that already waits for them or open a new one.
//!
//! The result is purely geometric and describes every row on its own: which lanes run straight
//! through it, which end in its node, and which new lines leave it. A renderer built on box
//! characters can then draw every bend inside the commit's own row.

use crate::git::Commit;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaneRef {
    pub lane: usize,
    /// Index into the palette (the renderer takes it modulo the palette size).
    pub color: usize,
}

/// A line leaving a node towards a parent that sits further down.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Out {
    pub lane: usize,
    pub color: usize,
    /// The lane was already open (another child waits for the same parent), so this line just
    /// joins it instead of starting a new one.
    pub joins: bool,
}

#[derive(Clone, Debug)]
pub struct GraphRow {
    /// Lane of the commit's node.
    pub lane: usize,
    pub color: usize,
    pub merge: bool,
    /// Other lanes running straight through this row.
    pub pass: Vec<LaneRef>,
    /// Lanes that end at this node by bending into it from above.
    pub merges_in: Vec<LaneRef>,
    /// Lines to further parents, leaving the node sideways and turning down.
    pub branches_out: Vec<Out>,
}

#[derive(Clone, Debug, Default)]
pub struct Graph {
    pub rows: Vec<GraphRow>,
    /// How many lanes are needed in total.
    pub lanes: usize,
}

struct Lane {
    expect: String,
    color: usize,
}

/// The lowest lane index that is free, growing the list when all are taken.
fn take_free(lanes: &mut Vec<Option<Lane>>) -> usize {
    match lanes.iter().position(|l| l.is_none()) {
        Some(i) => i,
        None => {
            lanes.push(None);
            lanes.len() - 1
        }
    }
}

pub fn layout(commits: &[Commit]) -> Graph {
    layout_nodes(
        commits
            .iter()
            .map(|c| (c.hash.as_str(), c.parents.as_slice())),
    )
}

/// The same layout for anything shaped like a history: `(id, parents)` in an order where every
/// node comes before its parents. The workflow graph of a run uses it with steps as nodes.
pub fn layout_nodes<'a>(nodes: impl IntoIterator<Item = (&'a str, &'a [String])>) -> Graph {
    let mut lanes: Vec<Option<Lane>> = Vec::new();
    let mut next_color = 0usize;
    let mut fresh_color = || {
        next_color += 1;
        next_color - 1
    };
    let mut rows = Vec::new();

    for (id, node_parents) in nodes {
        let hits: Vec<usize> = lanes
            .iter()
            .enumerate()
            .filter(|(_, l)| l.as_ref().is_some_and(|l| l.expect == id))
            .map(|(i, _)| i)
            .collect();
        let (lane, color) = match hits.first() {
            Some(&n) => (n, lanes[n].as_ref().map(|l| l.color).unwrap_or(0)),
            None => (take_free(&mut lanes), fresh_color()),
        };

        let pass: Vec<LaneRef> = lanes
            .iter()
            .enumerate()
            .filter(|(i, _)| !hits.contains(i))
            .filter_map(|(i, l)| {
                l.as_ref().map(|l| LaneRef {
                    lane: i,
                    color: l.color,
                })
            })
            .collect();
        let merges_in: Vec<LaneRef> = hits
            .iter()
            .filter(|&&l| l != lane)
            .map(|&l| LaneRef {
                lane: l,
                color: lanes[l].as_ref().map(|x| x.color).unwrap_or(0),
            })
            .collect();

        for &l in &hits {
            lanes[l] = None;
        }
        let mut parents = node_parents.iter();
        if let Some(first) = parents.next() {
            lanes[lane] = Some(Lane {
                expect: first.clone(),
                color,
            });
        }

        let mut branches_out = Vec::new();
        for p in parents {
            let existing = lanes
                .iter()
                .position(|l| l.as_ref().is_some_and(|l| &l.expect == p));
            match existing {
                Some(m) => branches_out.push(Out {
                    lane: m,
                    color: lanes[m].as_ref().map(|l| l.color).unwrap_or(0),
                    joins: true,
                }),
                None => {
                    let t = take_free(&mut lanes);
                    let color = fresh_color();
                    lanes[t] = Some(Lane {
                        expect: p.clone(),
                        color,
                    });
                    branches_out.push(Out {
                        lane: t,
                        color,
                        joins: false,
                    });
                }
            }
        }

        rows.push(GraphRow {
            lane,
            color,
            merge: node_parents.len() > 1,
            pass,
            merges_in,
            branches_out,
        });
    }

    Graph {
        rows,
        lanes: lanes.len(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn commit(hash: &str, parents: &[&str]) -> Commit {
        Commit {
            hash: hash.to_string(),
            parents: parents.iter().map(|p| p.to_string()).collect(),
            author: String::new(),
            email: String::new(),
            rel_date: String::new(),
            date: String::new(),
            refs: Vec::new(),
            subject: String::new(),
        }
    }

    /// Follow the line from commit `i` to its parent `p` (at row `j`): the lane must run
    /// through every row in between and end at (or bend into) the parent's node.
    fn edge_is_connected(g: &Graph, c: &Commit, i: usize, p: &str, commits: &[Commit]) -> bool {
        let Some(j) = commits.iter().position(|x| x.hash == p) else {
            return true; // the parent was not loaded
        };
        let index = c.parents.iter().position(|x| x == p).unwrap();
        let start = if index == 0 {
            g.rows[i].lane
        } else {
            g.rows[i].branches_out[index - 1].lane
        };
        for row in &g.rows[i + 1..j] {
            if !row.pass.iter().any(|l| l.lane == start) {
                return false;
            }
        }
        let end = &g.rows[j];
        end.lane == start || end.merges_in.iter().any(|l| l.lane == start)
    }

    #[test]
    fn a_straight_history_uses_one_lane() {
        let g = layout(&[commit("c", &["b"]), commit("b", &["a"]), commit("a", &[])]);
        assert_eq!(g.lanes, 1);
        assert!(g.rows.iter().all(|r| r.lane == 0 && r.pass.is_empty()));
        assert!(
            g.rows
                .iter()
                .all(|r| r.merges_in.is_empty() && r.branches_out.is_empty())
        );
        assert!(g.rows.iter().all(|r| r.color == 0), "one branch, one color");
    }

    #[test]
    fn a_merge_opens_a_lane_and_closes_it_again() {
        //  m (merge of a1 and b1)
        //  a1 b1
        //  base
        let g = layout(&[
            commit("m", &["a1", "b1"]),
            commit("a1", &["base"]),
            commit("b1", &["base"]),
            commit("base", &[]),
        ]);
        assert_eq!(g.lanes, 2);
        assert!(g.rows[0].merge);
        assert_eq!(
            g.rows[0].branches_out,
            vec![Out {
                lane: 1,
                color: 1,
                joins: false
            }]
        );
        assert_eq!((g.rows[1].lane, g.rows[2].lane), (0, 1));
        assert_eq!(
            g.rows[1].pass,
            vec![LaneRef { lane: 1, color: 1 }],
            "lane 1 runs past a1"
        );
        assert_eq!(
            g.rows[2].pass,
            vec![LaneRef { lane: 0, color: 0 }],
            "lane 0 runs past b1"
        );
        assert_eq!(g.rows[3].lane, 0);
        assert_eq!(g.rows[3].merges_in, vec![LaneRef { lane: 1, color: 1 }]);
        assert!(g.rows[3].pass.is_empty());
        assert_ne!(
            g.rows[0].color, g.rows[2].color,
            "the side branch has its own color"
        );
    }

    #[test]
    fn two_tips_sharing_a_parent_use_two_lanes() {
        let g = layout(&[
            commit("x", &["base"]),
            commit("y", &["base"]),
            commit("base", &[]),
        ]);
        assert_eq!(g.lanes, 2);
        assert_eq!((g.rows[0].lane, g.rows[1].lane, g.rows[2].lane), (0, 1, 0));
        assert_eq!(g.rows[2].merges_in.len(), 1);
    }

    #[test]
    fn lanes_are_reused_after_they_close() {
        let g = layout(&[
            commit("m1", &["a", "b"]),
            commit("a", &["x"]),
            commit("b", &["x"]),
            commit("x", &["m2a", "m2b"]),
            commit("m2a", &["z"]),
            commit("m2b", &["z"]),
            commit("z", &[]),
        ]);
        assert_eq!(
            g.lanes, 2,
            "the second fork fits into the lane the first one freed"
        );
    }

    #[test]
    fn octopus_merges_fan_out_to_every_parent() {
        let g = layout(&[
            commit("o", &["p1", "p2", "p3"]),
            commit("p1", &["r"]),
            commit("p2", &["r"]),
            commit("p3", &["r"]),
            commit("r", &[]),
        ]);
        assert_eq!(g.lanes, 3);
        let lanes: Vec<_> = g.rows[0].branches_out.iter().map(|o| o.lane).collect();
        assert_eq!(lanes, vec![1, 2]);
        assert!(g.rows[0].branches_out.iter().all(|o| !o.joins));
        assert_eq!(g.rows[4].merges_in.len(), 2);
    }

    #[test]
    fn a_parent_that_is_already_waited_for_just_joins_that_lane() {
        // m merges b and a, and b's own parent is a as well
        let g = layout(&[
            commit("m", &["b", "a"]),
            commit("b", &["a"]),
            commit("a", &[]),
        ]);
        assert_eq!(g.lanes, 2);
        assert_eq!(g.rows[0].branches_out.len(), 1);
        assert!(
            !g.rows[0].branches_out[0].joins,
            "a new lane for `a` is opened first"
        );
        // b's first parent is `a`, which lane 1 already waits for: two lanes now wait for it
        assert_eq!(g.rows[2].merges_in.len(), 1);
    }

    #[test]
    fn a_second_edge_to_an_open_lane_is_marked_as_joining() {
        let g = layout(&[
            commit("x", &["p"]),
            commit("m", &["q", "p"]),
            commit("q", &[]),
            commit("p", &[]),
        ]);
        // lane 0 already waits for `p` (from x), so m's edge to `p` joins it
        assert!(g.rows[1].branches_out[0].joins);
        assert_eq!(g.rows[1].branches_out[0].lane, 0);
    }

    #[test]
    fn empty_input_gives_an_empty_graph() {
        let g = layout(&[]);
        assert!(g.rows.is_empty() && g.lanes == 0);
    }

    /// Small deterministic generator so the test needs no extra crate.
    struct Lcg(u64);
    impl Lcg {
        fn next(&mut self, n: u64) -> u64 {
            self.0 = self
                .0
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            (self.0 >> 33) % n
        }
    }

    #[test]
    fn every_parent_edge_is_connected_in_random_histories() {
        for seed in 1..=40u64 {
            let mut rng = Lcg(seed);
            let n = 150 + rng.next(100) as usize;
            let commits: Vec<Commit> = (0..n)
                .map(|i| {
                    let window = 2 + rng.next(14) as usize;
                    let count = match rng.next(100) {
                        0..=2 => 0,
                        3..=17 => 2,
                        18..=19 => 3,
                        _ => 1,
                    };
                    let mut parents: Vec<String> = Vec::new();
                    for _ in 0..count {
                        let p = format!("c{}", i + 1 + rng.next(window as u64) as usize);
                        if !parents.contains(&p) {
                            parents.push(p);
                        }
                    }
                    Commit {
                        hash: format!("c{i}"),
                        parents,
                        ..commit("", &[])
                    }
                })
                .collect();
            let g = layout(&commits);
            assert_eq!(g.rows.len(), n);
            for (i, c) in commits.iter().enumerate() {
                assert_eq!(
                    g.rows[i].branches_out.len(),
                    c.parents.len().saturating_sub(1)
                );
                for p in &c.parents {
                    assert!(
                        edge_is_connected(&g, c, i, p, &commits),
                        "seed {seed}: edge {} -> {p} is broken",
                        c.hash
                    );
                }
            }
            for row in &g.rows {
                assert!(row.lane < g.lanes);
                assert!(
                    row.pass
                        .iter()
                        .all(|l| l.lane < g.lanes && l.lane != row.lane)
                );
                assert!(row.merges_in.iter().all(|l| l.lane != row.lane));
            }
        }
    }
}
