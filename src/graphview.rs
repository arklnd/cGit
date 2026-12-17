//! Draws one commit row of the graph with rounded box-drawing characters:
//! `●` commits, `○` merges, `◉` HEAD, `│` lanes and `╭ ╮ ╰ ╯ ─ ├ ┤ ┬ ┴ ┼` where lines bend,
//! join or cross.
//!
//! Lanes sit two columns apart; the column between two lanes carries the horizontal runs. Every
//! cell collects which of its four sides a line touches (a bit mask) and the mask picks the
//! glyph, so bends, T-junctions and crossings all come out of one table.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::Span;

use crate::graph::{Graph, GraphRow};
use crate::theme;

const UP: u8 = 1;
const DOWN: u8 = 2;
const LEFT: u8 = 4;
const RIGHT: u8 = 8;

/// Terminal columns needed to show every lane, plus one blank column before the text.
pub fn width_for(graph: &Graph) -> usize {
    graph.lanes.max(1) * 2 + 1
}

fn palette(index: usize) -> Color {
    theme::GRAPH_COLORS[index % theme::GRAPH_COLORS.len()]
}

fn glyph(mask: u8) -> char {
    match mask {
        0 => ' ',
        UP => '╵',
        DOWN => '╷',
        LEFT => '╴',
        RIGHT => '╶',
        m if m == UP | DOWN => '│',
        m if m == LEFT | RIGHT => '─',
        m if m == DOWN | RIGHT => '╭',
        m if m == DOWN | LEFT => '╮',
        m if m == UP | RIGHT => '╰',
        m if m == UP | LEFT => '╯',
        m if m == UP | DOWN | RIGHT => '├',
        m if m == UP | DOWN | LEFT => '┤',
        m if m == DOWN | LEFT | RIGHT => '┬',
        m if m == UP | LEFT | RIGHT => '┴',
        _ => '┼',
    }
}

#[derive(Clone, Copy, Default)]
struct Cell {
    mask: u8,
    color: Option<usize>,
    /// The commit's own node, which replaces whatever lines meet in that cell.
    node: Option<char>,
}

/// The glyph and palette index of every cell of a row. `width` is the number of columns.
pub fn row_cells(row: &GraphRow, width: usize, is_head: bool) -> Vec<(char, Option<usize>)> {
    let mut cells = vec![Cell::default(); width];
    let mut put = |col: usize, mask: u8, color: usize| {
        if let Some(cell) = cells.get_mut(col) {
            cell.mask |= mask;
            // the first line to claim a cell keeps its colour (lanes that run straight through
            // were added first, so a crossing keeps the colour of the lane that is crossed)
            cell.color.get_or_insert(color);
        }
    };
    let col = |lane: usize| lane * 2;
    let node = col(row.lane);

    for l in &row.pass {
        put(col(l.lane), UP | DOWN, l.color);
    }

    // horizontal run between the node and `target`, ending in a bend or junction there
    let run = |target: usize, end_mask: u8, color: usize, put: &mut dyn FnMut(usize, u8, usize)| {
        let (t, n) = (col(target), node);
        let toward_node = if t > n { LEFT } else { RIGHT };
        put(t, end_mask | toward_node, color);
        for c in (t.min(n) + 1)..t.max(n) {
            put(c, LEFT | RIGHT, color);
        }
    };
    for m in &row.merges_in {
        run(m.lane, UP, m.color, &mut put);
    }
    for o in &row.branches_out {
        // a line that joins an open lane meets its vertical; a new one starts there
        let end = if o.joins { 0 } else { DOWN };
        run(o.lane, end, o.color, &mut put);
    }

    if let Some(cell) = cells.get_mut(node) {
        cell.node = Some(if is_head {
            '◉'
        } else if row.merge {
            '○'
        } else {
            '●'
        });
        cell.color = Some(row.color);
    }

    cells
        .iter()
        .map(|c| (c.node.unwrap_or_else(|| glyph(c.mask)), c.color))
        .collect()
}

/// The row as styled spans (neighbouring cells of one colour share a span).
pub fn row_spans(row: &GraphRow, width: usize, is_head: bool) -> Vec<Span<'static>> {
    let look = is_head.then(|| {
        (
            None,
            Style::new().fg(Color::White).add_modifier(Modifier::BOLD),
        )
    });
    row_spans_with(row, width, is_head, look)
}

/// Like `row_spans`, with the node drawn in `style` (and as `glyph` when given) instead of the
/// colour of its lane: the workflow graph colours nodes by how a job or step went.
pub fn row_spans_styled(
    row: &GraphRow,
    width: usize,
    glyph: Option<char>,
    style: Style,
) -> Vec<Span<'static>> {
    row_spans_with(row, width, false, Some((glyph, style)))
}

fn row_spans_with(
    row: &GraphRow,
    width: usize,
    is_head: bool,
    node_look: Option<(Option<char>, Style)>,
) -> Vec<Span<'static>> {
    let cells = row_cells(row, width, is_head);
    let node = row.lane * 2;
    let mut spans: Vec<Span<'static>> = Vec::new();
    let mut text = String::new();
    let mut style: Option<Style> = None;
    for (i, (mut ch, color)) in cells.into_iter().enumerate() {
        let mut s = match color {
            Some(c) if ch != ' ' => Style::new().fg(palette(c)),
            _ => Style::new(),
        };
        if i == node
            && let Some((glyph, look)) = node_look
        {
            s = look;
            if let Some(g) = glyph {
                ch = g;
            }
        }
        if style.is_some_and(|prev| prev != s) {
            spans.push(Span::styled(
                std::mem::take(&mut text),
                style.unwrap_or_default(),
            ));
        }
        style = Some(s);
        text.push(ch);
    }
    if !text.is_empty() {
        spans.push(Span::styled(text, style.unwrap_or_default()));
    }
    spans
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::git::Commit;
    use crate::graph::layout;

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

    fn picture(commits: &[Commit]) -> Vec<String> {
        let g = layout(commits);
        let w = width_for(&g);
        g.rows
            .iter()
            .map(|r| {
                row_cells(r, w, false)
                    .into_iter()
                    .map(|(c, _)| c)
                    .collect::<String>()
                    .trim_end()
                    .to_string()
            })
            .collect()
    }

    #[test]
    fn a_straight_history_is_a_column_of_dots() {
        let p = picture(&[commit("c", &["b"]), commit("b", &["a"]), commit("a", &[])]);
        assert_eq!(p, vec!["●", "●", "●"]);
    }

    #[test]
    fn a_merge_and_its_side_branch() {
        let p = picture(&[
            commit("m", &["a1", "b1"]),
            commit("a1", &["base"]),
            commit("b1", &["base"]),
            commit("base", &[]),
        ]);
        assert_eq!(p, vec!["○─╮", "● │", "│ ●", "●─╯"]);
    }

    #[test]
    fn a_new_branch_can_leave_to_the_left_of_the_node() {
        // lane 0 closes at X, then Y (on lane 1) forks: the free lane 0 is reused on its left
        let p = picture(&[
            commit("x0", &["X"]),
            commit("y0", &["Y"]),
            commit("X", &[]),
            commit("Y", &["P", "Q"]),
            commit("Q", &[]),
            commit("P", &[]),
        ]);
        assert_eq!(p[2], "● │", "{p:?}");
        assert_eq!(p[3], "╭─○", "{p:?}");
    }

    #[test]
    fn an_octopus_merge_fans_out_with_a_junction() {
        let p = picture(&[
            commit("o", &["p1", "p2", "p3"]),
            commit("p1", &["r"]),
            commit("p2", &["r"]),
            commit("p3", &["r"]),
            commit("r", &[]),
        ]);
        assert_eq!(p[0], "○─┬─╮");
        assert_eq!(p[1], "● │ │");
        assert_eq!(p[2], "│ ● │");
        assert_eq!(p[3], "│ │ ●");
        assert_eq!(p[4], "●─┴─╯");
    }

    #[test]
    fn a_line_crossing_an_open_lane_is_drawn_as_a_cross() {
        // lanes 0 and 2 both wait for X while lane 1 waits for Y: merging lane 2 into lane 0
        // has to cross lane 1
        let p = picture(&[
            commit("a", &["X"]),
            commit("b", &["Y"]),
            commit("c", &["X"]),
            commit("X", &["R"]),
            commit("Y", &["R"]),
            commit("R", &[]),
        ]);
        assert_eq!(p[3], "●─┼─╯", "{p:?}");
    }

    #[test]
    fn a_line_that_joins_an_open_lane_ends_in_a_t_junction() {
        let p = picture(&[
            commit("x", &["p"]),
            commit("m", &["q", "p"]),
            commit("q", &[]),
            commit("p", &[]),
        ]);
        // m sits on lane 1; its second parent `p` is already waited for by lane 0
        assert_eq!(p[1], "├─○", "{p:?}");
    }

    #[test]
    fn the_head_node_is_distinct_and_white() {
        let g = layout(&[commit("c", &["b"]), commit("b", &[])]);
        let cells = row_cells(&g.rows[0], 3, true);
        assert_eq!(cells[0].0, '◉');
        let spans = row_spans(&g.rows[0], 3, true);
        assert_eq!(spans[0].style.fg, Some(Color::White));
        assert!(spans[0].style.add_modifier.contains(Modifier::BOLD));
    }

    #[test]
    fn nodes_and_lines_take_their_lane_colour() {
        let g = layout(&[
            commit("m", &["a1", "b1"]),
            commit("a1", &["base"]),
            commit("b1", &["base"]),
            commit("base", &[]),
        ]);
        // row 0: the merge node has lane 0's colour, the line it opens has lane 1's
        let cells = row_cells(&g.rows[0], 5, false);
        assert_eq!(cells[0].1, Some(g.rows[0].color));
        assert_eq!(cells[1].1, Some(1));
        assert_eq!(cells[2].1, Some(1));
        // row 2: lane 0 runs past the side branch's node
        let cells = row_cells(&g.rows[2], 5, false);
        assert_eq!(cells[0].1, Some(0));
        assert_eq!(cells[2].1, Some(g.rows[2].color));
        // spans group equal colours and cover the whole width
        let spans = row_spans(&g.rows[0], 5, false);
        let text: String = spans.iter().map(|s| s.content.to_string()).collect();
        assert_eq!(text.chars().count(), 5);
        assert!(spans.len() >= 2);
    }

    #[test]
    fn rows_are_clipped_to_the_available_width() {
        let g = layout(&[
            commit("o", &["p1", "p2", "p3"]),
            commit("p1", &[]),
            commit("p2", &[]),
            commit("p3", &[]),
        ]);
        for w in 0..8 {
            for row in &g.rows {
                let cells = row_cells(row, w, false);
                assert_eq!(cells.len(), w);
            }
        }
        // a node in a lane that does not fit is simply not drawn
        let cells = row_cells(&g.rows[3], 2, false);
        assert!(cells.iter().all(|(c, _)| *c != '●'));
    }

    #[test]
    fn width_follows_the_number_of_lanes() {
        assert_eq!(width_for(&Graph::default()), 3);
        let g = layout(&[commit("a", &["b", "c"]), commit("b", &[]), commit("c", &[])]);
        assert_eq!(width_for(&g), 5);
    }

    #[test]
    #[ignore = "prints the graph: cargo test dump_graph -- --ignored --nocapture"]
    fn dump_graph() {
        let commits = [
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
        ];
        println!("{}", picture(&commits).join("\n"));
    }
}
