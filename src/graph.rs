//! Lane layout for the commit graph.
//!
//! Commits arrive newest first in topological order (every commit before its parents). Each
//! open branch occupies a *lane* that waits for the commit it expects next. A commit sits in the
//! lane waiting for it, its first parent continues in that lane, and further parents either
//! join a lane that already waits for them or open a new one.
//!
//! The result is purely geometric: for every row the lane of its node and the line segments in
//! the band *above* it, so a renderer can draw smooth curves without knowing anything about git.

use crate::git::Commit;

/// A line between two lanes across the band above a row: lane `from` at the row above to lane
/// `to` at this row.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Seg {
    pub from: usize,
    pub to: usize,
    /// Index into the palette (the renderer takes it modulo the palette size).
    pub color: usize,
}

#[derive(Clone, Debug)]
pub struct GraphRow {
    /// Lane of the commit's node.
    pub lane: usize,
    pub color: usize,
    /// Segments in the band between the previous row and this one.
    pub above: Vec<Seg>,
    pub merge: bool,
}

#[derive(Clone, Debug, Default)]
pub struct Graph {
    pub rows: Vec<GraphRow>,
    /// How many lanes are needed in total.
    pub lanes: usize,
    /// Lanes still open below the last row (their commits were not loaded), with their colors.
    pub tail: Vec<(usize, usize)>,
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
    let mut lanes: Vec<Option<Lane>> = Vec::new();
    let mut next_color = 0usize;
    let mut fresh_color = || {
        next_color += 1;
        next_color - 1
    };
    let mut rows = Vec::with_capacity(commits.len());
    // edges leaving the previous node (to extra parents) and the lanes it opened
    let mut carry: Vec<Seg> = Vec::new();
    let mut born: Vec<usize> = Vec::new();

    for c in commits {
        let hits: Vec<usize> = lanes
            .iter()
            .enumerate()
            .filter(|(_, l)| l.as_ref().is_some_and(|l| l.expect == c.hash))
            .map(|(i, _)| i)
            .collect();
        let (lane, color) = match hits.first() {
            Some(&n) => (n, lanes[n].as_ref().map(|l| l.color).unwrap_or(0)),
            None => (take_free(&mut lanes), fresh_color()),
        };

        // the band above: open lanes pass straight through, lanes waiting for this commit bend
        // into its node, and the previous node's edges to its extra parents arrive
        let mut above: Vec<Seg> = std::mem::take(&mut carry);
        for seg in &mut above {
            if hits.contains(&seg.to) {
                seg.to = lane;
            }
        }
        for (l, slot) in lanes.iter().enumerate() {
            let Some(slot) = slot else { continue };
            if born.contains(&l) {
                continue; // started by the diagonal above
            }
            let to = if hits.contains(&l) { lane } else { l };
            above.push(Seg {
                from: l,
                to,
                color: slot.color,
            });
        }
        born.clear();

        for &l in &hits {
            lanes[l] = None;
        }
        let mut parents = c.parents.iter();
        if let Some(first) = parents.next() {
            lanes[lane] = Some(Lane {
                expect: first.clone(),
                color,
            });
        }
        for p in parents {
            let existing = lanes
                .iter()
                .position(|l| l.as_ref().is_some_and(|l| &l.expect == p));
            match existing {
                Some(m) => {
                    let color = lanes[m].as_ref().map(|l| l.color).unwrap_or(0);
                    carry.push(Seg {
                        from: lane,
                        to: m,
                        color,
                    });
                }
                None => {
                    let t = take_free(&mut lanes);
                    let color = fresh_color();
                    lanes[t] = Some(Lane {
                        expect: p.clone(),
                        color,
                    });
                    born.push(t);
                    carry.push(Seg {
                        from: lane,
                        to: t,
                        color,
                    });
                }
            }
        }

        rows.push(GraphRow {
            lane,
            color,
            above,
            merge: c.parents.len() > 1,
        });
    }

    let tail = lanes
        .iter()
        .enumerate()
        .filter_map(|(i, l)| l.as_ref().map(|l| (i, l.color)))
        .collect();
    Graph {
        rows,
        lanes: lanes.len(),
        tail,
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

    /// Is there an unbroken path of segments from the node at `from` to the node at `to`?
    fn connected(g: &Graph, from: usize, to: usize) -> bool {
        let mut reach = vec![g.rows[from].lane];
        for row in &g.rows[from + 1..=to] {
            let mut next: Vec<usize> = Vec::new();
            for s in &row.above {
                if reach.contains(&s.from) && !next.contains(&s.to) {
                    next.push(s.to);
                }
            }
            if next.is_empty() {
                return false;
            }
            reach = next;
        }
        reach.contains(&g.rows[to].lane)
    }

    #[test]
    fn a_straight_history_uses_one_lane() {
        let g = layout(&[commit("c", &["b"]), commit("b", &["a"]), commit("a", &[])]);
        assert_eq!(g.lanes, 1);
        assert!(g.rows.iter().all(|r| r.lane == 0));
        assert!(g.rows[0].above.is_empty());
        assert_eq!(
            g.rows[1].above,
            vec![Seg {
                from: 0,
                to: 0,
                color: 0
            }]
        );
        assert!(g.tail.is_empty());
        assert!(g.rows.iter().all(|r| r.color == 0), "one branch, one color");
    }

    #[test]
    fn a_merge_opens_a_lane_and_closes_it_again() {
        //  m (merge of a1 and b1)
        //  |\
        //  a1 b1
        //  |/
        //  base
        let g = layout(&[
            commit("m", &["a1", "b1"]),
            commit("a1", &["base"]),
            commit("b1", &["base"]),
            commit("base", &[]),
        ]);
        assert_eq!(g.lanes, 2);
        assert_eq!(g.rows[0].lane, 0);
        assert!(g.rows[0].merge);
        assert_eq!((g.rows[1].lane, g.rows[2].lane), (0, 1));
        // the merge's second parent starts as a diagonal from lane 0 to lane 1
        assert!(g.rows[1].above.contains(&Seg {
            from: 0,
            to: 1,
            color: 1
        }));
        // both lanes bend into `base` on lane 0
        assert_eq!(g.rows[3].lane, 0);
        let into_base: Vec<_> = g.rows[3].above.iter().map(|s| (s.from, s.to)).collect();
        assert!(
            into_base.contains(&(0, 0)) && into_base.contains(&(1, 0)),
            "{into_base:?}"
        );
        assert!(g.tail.is_empty(), "everything closed");
        assert_ne!(
            g.rows[0].color, g.rows[2].color,
            "the side branch has its own color"
        );
    }

    #[test]
    fn a_branch_tip_without_children_opens_its_own_lane() {
        // two tips (x and y) that share a parent
        let g = layout(&[
            commit("x", &["base"]),
            commit("y", &["base"]),
            commit("base", &[]),
        ]);
        assert_eq!(g.lanes, 2);
        assert_eq!((g.rows[0].lane, g.rows[1].lane), (0, 1));
        assert_eq!(g.rows[2].lane, 0);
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
        let fan: Vec<_> = g.rows[1]
            .above
            .iter()
            .filter(|s| s.from == 0 && s.to != 0)
            .map(|s| s.to)
            .collect();
        assert_eq!(fan, vec![1, 2]);
        for p in 1..=3 {
            assert!(connected(&g, 0, p), "parent p{p}");
        }
    }

    #[test]
    fn a_parent_that_is_already_waited_for_gets_a_diagonal_not_a_new_lane() {
        // m merges a and b, but `a` is also the parent of b's commit chain
        let g = layout(&[
            commit("m", &["b", "a"]),
            commit("b", &["a"]),
            commit("a", &[]),
        ]);
        assert_eq!(g.lanes, 2);
        assert!(connected(&g, 0, 1));
        assert!(connected(&g, 0, 2));
        assert!(connected(&g, 1, 2));
    }

    #[test]
    fn lanes_whose_parents_were_not_loaded_stay_open_below() {
        let g = layout(&[
            commit("a", &["not-loaded-1"]),
            commit("b", &["not-loaded-2"]),
        ]);
        assert_eq!(g.lanes, 2);
        assert_eq!(g.tail.len(), 2, "both lines run off the bottom");
    }

    #[test]
    fn empty_input_gives_an_empty_graph() {
        let g = layout(&[]);
        assert!(g.rows.is_empty() && g.lanes == 0 && g.tail.is_empty());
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
                    let pick = |rng: &mut Lcg| i + 1 + rng.next(window as u64) as usize;
                    let kind = rng.next(100);
                    let mut parents: Vec<String> = Vec::new();
                    let count = match kind {
                        0..=2 => 0,
                        3..=17 => 2,
                        18..=19 => 3,
                        _ => 1,
                    };
                    for _ in 0..count {
                        let p = format!("c{}", pick(&mut rng));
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
                for p in &c.parents {
                    let Some(j) = commits.iter().position(|x| &x.hash == p) else {
                        continue;
                    };
                    assert!(j > i, "generator keeps parents after children");
                    assert!(
                        connected(&g, i, j),
                        "seed {seed}: edge {} -> {p} is broken",
                        c.hash
                    );
                }
            }
            // no row asks for a lane outside the total
            assert!(g.rows.iter().all(|r| r.lane < g.lanes));
            assert!(
                g.rows
                    .iter()
                    .flat_map(|r| &r.above)
                    .all(|s| s.from < g.lanes && s.to < g.lanes)
            );
        }
    }
}
