//! Draws the commit graph with ratatui's `Canvas` in Braille dots (2×4 per terminal cell), so
//! branches and merges are smooth curves instead of rows of `/` and `\` characters.
//!
//! One canvas unit is exactly one dot: the bounds are `[0, 2·cells − 1] × [0, 4·rows − 1]`, so
//! lanes sit 4 dots (2 cells) apart and every commit row is 4 dots tall.

use ratatui::Frame;
use ratatui::layout::Rect;
use ratatui::style::Color;
use ratatui::symbols::Marker;
use ratatui::widgets::canvas::{Canvas, Context, Line, Points};

use crate::graph::{Graph, Seg};
use crate::theme;

/// Dots between the centres of two neighbouring lanes.
const LANE_DOTS: usize = 4;
/// Dots per commit row.
const ROW_DOTS: usize = 4;
/// How many straight pieces an S-shaped branch or merge curve is made of.
const CURVE_STEPS: usize = 8;

/// Terminal columns needed to show every lane, plus one blank column before the text.
pub fn width_for(graph: &Graph) -> usize {
    graph.lanes.max(1) * 2 + 1
}

fn color(index: usize) -> Color {
    theme::GRAPH_COLORS[index % theme::GRAPH_COLORS.len()]
}

/// 3×3 dots: a solid disc for a commit, a ring for a merge.
const DISC: [(usize, usize); 9] = [
    (0, 0),
    (1, 0),
    (2, 0),
    (0, 1),
    (1, 1),
    (2, 1),
    (0, 2),
    (1, 2),
    (2, 2),
];
const RING: [(usize, usize); 8] = [
    (0, 0),
    (1, 0),
    (2, 0),
    (0, 1),
    (2, 1),
    (0, 2),
    (1, 2),
    (2, 2),
];

/// Draw rows `offset..` of `graph` into `area` (one row of the area per commit).
/// `is_head(row)` marks the commit HEAD points at.
pub fn render(
    f: &mut Frame,
    area: Rect,
    graph: &Graph,
    offset: usize,
    is_head: impl Fn(usize) -> bool,
) {
    if area.width < 2 || area.height == 0 || graph.rows.is_empty() {
        return;
    }
    let cap = area.height as usize;
    let res_y = f64::from(area.height) * ROW_DOTS as f64;
    let res_x = f64::from(area.width) * 2.0;

    let canvas = Canvas::default()
        .marker(Marker::Braille)
        .x_bounds([0.0, res_x - 1.0])
        .y_bounds([0.0, res_y - 1.0])
        .paint(|ctx| paint(ctx, graph, offset, cap, res_y, &is_head));
    f.render_widget(canvas, area);
}

fn paint(
    ctx: &mut Context,
    graph: &Graph,
    offset: usize,
    cap: usize,
    res_y: f64,
    is_head: &dyn Fn(usize) -> bool,
) {
    // dot row (counted from the top of the area) of the middle of a commit row
    let centre = |row: isize| ((row - offset as isize) * ROW_DOTS as isize + 2) as f64;
    // canvas y grows upwards
    let world_y = |from_top: f64| res_y - 1.0 - from_top;
    let lane_x = |lane: usize| (lane * LANE_DOTS + 1) as f64;

    let total = graph.rows.len();
    let last = (offset + cap + 1).min(total);

    // lines first, then the commit nodes on top of them
    for r in offset.min(total)..last {
        let row = &graph.rows[r];
        let above = r.checked_sub(1).map(|p| &graph.rows[p]);
        for seg in &row.above {
            // a merge node is a ring: keep the lines out of its hole
            let ends = Ends {
                clip_top: above.is_some_and(|p| p.merge && p.lane == seg.from),
                clip_bottom: row.merge && row.lane == seg.to,
            };
            band(
                ctx,
                seg,
                ends,
                centre(r as isize - 1),
                centre(r as isize),
                &lane_x,
                &world_y,
            );
        }
    }
    // lines that run off the bottom because their commits are not loaded yet
    if total > 0 && total - 1 < offset + cap {
        let y = centre(total as isize - 1);
        for &(lane, c) in &graph.tail {
            let x = lane_x(lane);
            ctx.draw(&Line::new(x, world_y(y), x, -4.0, color(c)));
        }
    }

    let visible_nodes = offset.min(total)..(offset + cap).min(total);
    for (r, row) in graph
        .rows
        .iter()
        .enumerate()
        .take(visible_nodes.end)
        .skip(visible_nodes.start)
    {
        let top = ((r - offset) * ROW_DOTS + 1) as f64;
        let left = (row.lane * LANE_DOTS) as f64;
        let shape: &[(usize, usize)] = if row.merge && !is_head(r) {
            &RING
        } else {
            &DISC
        };
        let c = if is_head(r) {
            Color::White
        } else {
            color(row.color)
        };
        let coords: Vec<(f64, f64)> = shape
            .iter()
            .map(|&(dx, dy)| (left + dx as f64, world_y(top + dy as f64)))
            .collect();
        ctx.draw(&Points {
            coords: &coords,
            color: c,
        });
    }
}

/// Which ends of a segment attach to a hollow (merge) node.
#[derive(Clone, Copy)]
struct Ends {
    clip_top: bool,
    clip_bottom: bool,
}

/// One segment of the band between two commit rows: straight when it stays in its lane,
/// otherwise a smooth S-curve. Ends that attach to a ring stop at the ring's edge.
fn band(
    ctx: &mut Context,
    seg: &Seg,
    ends: Ends,
    y_top: f64,
    y_bottom: f64,
    lane_x: &dyn Fn(usize) -> f64,
    world_y: &dyn Fn(f64) -> f64,
) {
    let c = color(seg.color);
    let (x1, x2) = (lane_x(seg.from), lane_x(seg.to));
    if seg.from == seg.to {
        let ya = y_top + if ends.clip_top { 2.0 } else { 0.0 };
        let yb = y_bottom - if ends.clip_bottom { 2.0 } else { 0.0 };
        if yb >= ya {
            ctx.draw(&Line::new(x1, world_y(ya), x1, world_y(yb), c));
        }
        return;
    }
    let smooth = |t: f64| t * t * (3.0 - 2.0 * t);
    let point = |t: f64| (x1 + (x2 - x1) * smooth(t), y_top + (y_bottom - y_top) * t);
    // is a point inside the 3x3 box of the node at (cx, cy)?
    let in_box =
        |(x, y): (f64, f64), cx: f64, cy: f64| (x - cx).abs() <= 1.0 && (y - cy).abs() <= 1.0;
    for k in 0..CURVE_STEPS {
        let (a, b) = (
            point(k as f64 / CURVE_STEPS as f64),
            point((k + 1) as f64 / CURVE_STEPS as f64),
        );
        if (ends.clip_top && in_box(a, x1, y_top)) || (ends.clip_bottom && in_box(b, x2, y_bottom))
        {
            continue;
        }
        ctx.draw(&Line::new(a.0, world_y(a.1), b.0, world_y(b.1), c));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::Commit;
    use crate::graph::layout;
    use ratatui::Terminal;
    use ratatui::backend::TestBackend;
    use ratatui::buffer::Buffer;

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

    fn draw(graph: &Graph, w: u16, h: u16, offset: usize, head: usize) -> Buffer {
        let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
        term.draw(|f| render(f, f.area(), graph, offset, |r| r == head))
            .unwrap();
        term.backend().buffer().clone()
    }

    fn text(buf: &Buffer) -> Vec<String> {
        (0..buf.area.height)
            .map(|y| {
                (0..buf.area.width)
                    .map(|x| buf[(x, y)].symbol().to_string())
                    .collect()
            })
            .collect()
    }

    fn is_braille(s: &str) -> bool {
        s.chars()
            .next()
            .is_some_and(|c| ('\u{2801}'..='\u{28FF}').contains(&c))
    }

    fn merge_graph() -> Graph {
        layout(&[
            commit("m", &["a1", "b1"]),
            commit("a1", &["base"]),
            commit("b1", &["base"]),
            commit("base", &[]),
        ])
    }

    #[test]
    fn width_follows_the_number_of_lanes() {
        assert_eq!(width_for(&Graph::default()), 3);
        assert_eq!(width_for(&merge_graph()), 5);
    }

    #[test]
    fn every_commit_row_has_a_node_in_its_lane() {
        let g = merge_graph();
        let buf = draw(&g, 5, 4, 0, 0);
        for (r, row) in g.rows.iter().enumerate() {
            let cells = [row.lane * 2, row.lane * 2 + 1];
            assert!(
                cells
                    .iter()
                    .any(|&x| is_braille(buf[(x as u16, r as u16)].symbol())),
                "row {r} has no node in lane {}:\n{}",
                row.lane,
                text(&buf).join("\n")
            );
        }
    }

    #[test]
    fn a_straight_history_is_one_unbroken_column() {
        let g = layout(&[commit("c", &["b"]), commit("b", &["a"]), commit("a", &[])]);
        let buf = draw(&g, 3, 3, 0, 99);
        for y in 0..3 {
            assert!(
                is_braille(buf[(0, y)].symbol()) || is_braille(buf[(1, y)].symbol()),
                "{:?}",
                text(&buf)
            );
            assert_eq!(buf[(2, y)].symbol(), " ", "the spare column stays empty");
        }
    }

    #[test]
    fn nodes_use_the_lane_colour_and_head_is_white() {
        let g = merge_graph();
        let buf = draw(&g, 5, 4, 0, 1);
        let fg = |x: u16, y: u16| buf[(x, y)].fg;
        assert_eq!(
            fg(0, 1),
            Color::White,
            "HEAD is the second row (lane 0) here"
        );
        let side = &g.rows[2];
        assert_eq!(fg(side.lane as u16 * 2, 2), color(side.color));
        assert_ne!(
            fg(0, 1),
            fg(0, 0),
            "the head node differs from its neighbours"
        );
    }

    #[test]
    fn merge_commits_are_hollow_and_normal_commits_solid() {
        let g = merge_graph();
        let buf = draw(&g, 5, 4, 0, 99);
        let dots = |y: u16| -> u32 {
            (0..2)
                .map(|x| {
                    buf[(x, y)]
                        .symbol()
                        .chars()
                        .next()
                        .map_or(0, |c| (c as u32 - 0x2800).count_ones())
                })
                .sum()
        };
        // rows 0 (merge) and 1 (regular) both sit in lane 0
        assert_eq!(
            dots(0),
            8,
            "a ring is 3x3 without its centre, and no line fills the hole"
        );
        assert!(
            dots(1) >= 9,
            "a regular commit is a solid 3x3 disc (plus the lines around it)"
        );
    }

    #[test]
    fn scrolling_shows_the_matching_part_of_the_graph() {
        let g = merge_graph();
        let top = draw(&g, 5, 2, 0, 99);
        let scrolled = draw(&g, 5, 2, 2, 99);
        // row 2 (the side branch, lane 1) is now the first row; row 3 (base, lane 0) the second
        assert!(is_braille(scrolled[(2, 0)].symbol()) || is_braille(scrolled[(3, 0)].symbol()));
        assert!(is_braille(scrolled[(0, 1)].symbol()) || is_braille(scrolled[(1, 1)].symbol()));
        assert_ne!(text(&top), text(&scrolled));
    }

    #[test]
    fn open_lanes_run_off_the_bottom() {
        let g = layout(&[commit("a", &["unloaded"])]);
        let buf = draw(&g, 3, 4, 0, 99);
        for y in 1..4 {
            assert!(
                is_braille(buf[(0, y)].symbol()) || is_braille(buf[(1, y)].symbol()),
                "row {y}"
            );
        }
    }

    #[test]
    fn tiny_or_empty_areas_do_not_panic() {
        let g = merge_graph();
        for (w, h) in [(0, 0), (1, 1), (2, 1), (3, 0), (40, 1)] {
            let mut term = Terminal::new(TestBackend::new(40, 10)).unwrap();
            term.draw(|f| render(f, Rect::new(0, 0, w, h), &g, 0, |_| false))
                .unwrap();
        }
        let mut term = Terminal::new(TestBackend::new(10, 5)).unwrap();
        term.draw(|f| render(f, f.area(), &Graph::default(), 0, |_| false))
            .unwrap();
        term.draw(|f| render(f, f.area(), &g, 999, |_| false))
            .unwrap();
    }

    #[test]
    #[ignore = "prints the graph for eyeballing: cargo test dump_graph -- --ignored --nocapture"]
    fn dump_graph() {
        let g = layout(&[
            commit("m2", &["x2", "f2"]),
            commit("x2", &["x1"]),
            commit("f2", &["f1"]),
            commit("m1", &["x1b", "f1b"]),
            commit("x1b", &["x1"]),
            commit("f1b", &["f1"]),
            commit("f1", &["x0"]),
            commit("x1", &["x0"]),
            commit("o", &["a", "b", "c"]),
            commit("a", &["x0"]),
            commit("b", &["x0"]),
            commit("c", &["x0"]),
            commit("x0", &[]),
        ]);
        let buf = draw(&g, width_for(&g) as u16, 13, 0, 0);
        println!("{}", text(&buf).join("\n"));
    }

    /// Expand braille cells into their dots (`#` on, `.` off) to inspect the shapes.
    #[allow(clippy::needless_range_loop)]
    fn dot_matrix(buf: &Buffer) -> String {
        // braille bit layout: (col, row) -> bit
        const BITS: [[u32; 4]; 2] = [[0x01, 0x02, 0x04, 0x40], [0x08, 0x10, 0x20, 0x80]];
        let mut out = String::new();
        for y in 0..buf.area.height {
            for dy in 0..4 {
                for x in 0..buf.area.width {
                    let bits = buf[(x, y)].symbol().chars().next().map_or(0, |c| {
                        if ('\u{2800}'..='\u{28FF}').contains(&c) {
                            c as u32 - 0x2800
                        } else {
                            0
                        }
                    });
                    for dx in 0..2 {
                        out.push(if bits & BITS[dx][dy] != 0 { '#' } else { '.' });
                    }
                }
                out.push('\n');
            }
        }
        out
    }

    #[test]
    #[ignore = "prints the dots: cargo test dump_dots -- --ignored --nocapture"]
    fn dump_dots() {
        let g = layout(&[
            commit("m", &["a1", "b1"]),
            commit("a1", &["base"]),
            commit("b1", &["base"]),
            commit("o", &["x", "y", "z"]),
            commit("x", &["r"]),
            commit("y", &["r"]),
            commit("z", &["r"]),
            commit("r", &[]),
        ]);
        let buf = draw(&g, width_for(&g) as u16, 8, 0, 1);
        println!("{}", dot_matrix(&buf));
    }
}
