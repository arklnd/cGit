//! The jobs and steps of a workflow run, drawn as a graph like the one in History: a lane per
//! job, a dot per step, and lines where one job hands over to the next.
//!
//! GitHub does not say which job `needs` which, so the order is worked out from the clock: a
//! job that starts after another one finished is taken to follow it. That is right for the
//! usual `needs:` chains and fan-outs, and can only be wrong when a job waited for a free runner.
//!
//! The graph engine of History does the drawing. It lays out nodes that come before their
//! parents, so here a step's "parent" is what comes after it: the next step of the job, and for
//! the last step the first node of every job that follows. Time then runs from top to bottom.

use ratatui::style::{Color, Modifier, Style};
use ratatui::text::{Line, Span};

use super::text::TLine;
use crate::gh::model::when;
use crate::gh::{Job, Step};
use crate::graph;
use crate::graphview;
use crate::theme;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum State {
    Done,
    Failed,
    Cancelled,
    Skipped,
    Running,
    Waiting,
}

fn state(status: &str, conclusion: &str) -> State {
    match status {
        "completed" => match conclusion {
            "success" | "neutral" => State::Done,
            "skipped" => State::Skipped,
            "cancelled" => State::Cancelled,
            _ => State::Failed,
        },
        "in_progress" => State::Running,
        _ => State::Waiting,
    }
}

impl State {
    fn color(self) -> Color {
        match self {
            State::Done => theme::OK,
            State::Failed => theme::ERR,
            State::Running => theme::WARN,
            State::Cancelled | State::Skipped | State::Waiting => theme::MUTED,
        }
    }

    fn glyph(self) -> &'static str {
        match self {
            State::Done => "✓",
            State::Failed => "✗",
            State::Running => "●",
            State::Cancelled => "⊘",
            State::Skipped | State::Waiting => "○",
        }
    }

    fn word(self) -> &'static str {
        match self {
            State::Done => "",
            State::Failed => "failed",
            State::Running => "running",
            State::Cancelled => "cancelled",
            State::Skipped => "skipped",
            State::Waiting => "waiting",
        }
    }
}

/// "5s", "1m 05s", "2h 03m".
pub fn duration(secs: i64) -> String {
    let s = secs.max(0);
    match s {
        0..=59 => format!("{s}s"),
        60..=3599 => format!("{}m {:02}s", s / 60, s % 60),
        _ => format!("{}h {:02}m", s / 3600, s % 3600 / 60),
    }
}

/// How long something took (or has been running); empty when it has not started.
fn took(started: &str, completed: &str, running: bool, now: i64) -> String {
    let Some(start) = when(started) else {
        return String::new();
    };
    match when(completed) {
        Some(end) => duration(end - start),
        None if running => duration(now - start),
        None => String::new(),
    }
}

/// The jobs in the order they started (those that have not started keep their place at the
/// end), and for every job the jobs it follows.
pub fn dependencies(jobs: &[Job]) -> (Vec<usize>, Vec<Vec<usize>>) {
    let start: Vec<Option<i64>> = jobs.iter().map(|j| when(&j.started_at)).collect();
    let end: Vec<Option<i64>> = jobs.iter().map(|j| when(&j.completed_at)).collect();
    let mut order: Vec<usize> = (0..jobs.len()).collect();
    order.sort_by_key(|&i| (start[i].unwrap_or(i64::MAX), i));
    let rank: Vec<usize> = {
        let mut r = vec![0; jobs.len()];
        for (pos, &i) in order.iter().enumerate() {
            r[i] = pos;
        }
        r
    };

    let parents = (0..jobs.len())
        .map(|b| {
            let Some(sb) = start[b] else {
                return Vec::new();
            };
            // jobs that were over before this one began ...
            let before: Vec<usize> = (0..jobs.len())
                .filter(|&a| a != b && rank[a] < rank[b] && end[a].is_some_and(|e| e <= sb))
                .collect();
            // ... except those that an even later one already stood in front of
            before
                .iter()
                .copied()
                .filter(|&a| {
                    !before.iter().any(|&c| {
                        c != a && matches!((end[a], start[c]), (Some(e), Some(s)) if e <= s)
                    })
                })
                .collect()
        })
        .collect();
    (order, parents)
}

enum Kind {
    Job(usize),
    Step(usize, usize),
}

fn job_id(i: usize) -> String {
    format!("j{i}")
}

fn step_id(i: usize, n: usize) -> String {
    format!("j{i}s{n}")
}

/// What the heading should admit about the graph.
#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub struct Notes {
    /// Some hand-over between jobs was drawn (those are worked out rather than known).
    pub inferred: bool,
    /// Some were left out because the jobs in parallel would not fit next to their names.
    pub thinned: bool,
}

/// How many lanes fit next to the names in a pane `cols` columns wide.
pub fn lane_budget(cols: usize) -> usize {
    if cols == 0 {
        10
    } else {
        (cols.saturating_sub(32) / 2).clamp(3, 16)
    }
}

/// The rows the graph is drawn from: every job and every step, in order.
fn nodes_of(
    jobs: &[Job],
    order: &[usize],
    parents: &[Vec<usize>],
) -> (Vec<(String, Vec<String>)>, Vec<Kind>) {
    let mut followers: Vec<Vec<usize>> = vec![Vec::new(); jobs.len()];
    for &b in order {
        for &a in &parents[b] {
            followers[a].push(b);
        }
    }
    let mut nodes: Vec<(String, Vec<String>)> = Vec::new();
    let mut kinds: Vec<Kind> = Vec::new();
    for &i in order {
        let after: Vec<String> = followers[i].iter().map(|&f| job_id(f)).collect();
        let steps = jobs[i].steps.len();
        let first = if steps == 0 {
            after.clone()
        } else {
            vec![step_id(i, 0)]
        };
        nodes.push((job_id(i), first));
        kinds.push(Kind::Job(i));
        for n in 0..steps {
            let next = if n + 1 < steps {
                vec![step_id(i, n + 1)]
            } else {
                after.clone()
            };
            nodes.push((step_id(i, n), next));
            kinds.push(Kind::Step(i, n));
        }
    }
    (nodes, kinds)
}

/// Leave out the hand-overs of the job with the most of them: a wide fan-out or fan-in is what
/// needs the lanes. False when there is no such job left.
fn thin(parents: &mut [Vec<usize>]) -> bool {
    let mut followers = vec![0usize; parents.len()];
    for p in parents.iter() {
        for &a in p {
            followers[a] += 1;
        }
    }
    let wide_in = (0..parents.len()).max_by_key(|&i| parents[i].len());
    let wide_out = (0..parents.len()).max_by_key(|&i| followers[i]);
    let (Some(i), Some(o)) = (wide_in, wide_out) else {
        return false;
    };
    if parents[i].len() < 2 && followers[o] < 2 {
        // only single chains are left, interleaved: none of it is worth the lanes
        let any = parents.iter().any(|p| !p.is_empty());
        parents.iter_mut().for_each(|p| p.clear());
        return any;
    }
    if followers[o] >= parents[i].len() {
        parents.iter_mut().for_each(|p| p.retain(|&a| a != o));
    } else {
        parents[i].clear();
    }
    true
}

/// The rows of the graph. It always shows every job and step; when the jobs in parallel would
/// need more than `max_lanes` lanes, the hand-overs around the widest ones are left out.
pub fn lines(jobs: &[Job], now: i64, max_lanes: usize) -> (Vec<TLine>, Notes) {
    let (order, mut parents) = dependencies(jobs);
    let mut thinned = false;
    let (g, kinds) = loop {
        let (nodes, kinds) = nodes_of(jobs, &order, &parents);
        let g = graph::layout_nodes(nodes.iter().map(|(id, p)| (id.as_str(), p.as_slice())));
        if g.lanes <= max_lanes || !thin(&mut parents) {
            break (g, kinds);
        }
        thinned = true;
    };
    let notes = Notes {
        inferred: parents.iter().any(|p| !p.is_empty()),
        thinned,
    };
    let width = graphview::width_for(&g);

    let out = g
        .rows
        .iter()
        .zip(&kinds)
        .map(|(row, kind)| {
            let (glyph, style, text) = match *kind {
                Kind::Job(i) => job_row(&jobs[i], now),
                Kind::Step(i, n) => step_row(&jobs[i].steps[n], now),
            };
            let mut spans = graphview::row_spans_styled(row, width, glyph, style);
            spans.extend(text);
            TLine::Spans(Line::from(spans))
        })
        .collect();
    (out, notes)
}

fn job_row(job: &Job, now: i64) -> (Option<char>, Style, Vec<Span<'static>>) {
    let st = state(&job.status, &job.conclusion);
    let mut text = vec![Span::styled(job.name.clone(), theme::bold())];
    let mut tail = format!("  {}", st.glyph());
    if !st.word().is_empty() {
        tail.push_str(&format!(" {}", st.word()));
    }
    let dur = took(
        &job.started_at,
        &job.completed_at,
        st == State::Running,
        now,
    );
    if !dur.is_empty() {
        tail.push_str(&format!(" · {dur}"));
    }
    text.push(Span::styled(tail, Style::new().fg(st.color())));
    (
        Some('◉'),
        Style::new().fg(st.color()).add_modifier(Modifier::BOLD),
        text,
    )
}

fn step_row(step: &Step, now: i64) -> (Option<char>, Style, Vec<Span<'static>>) {
    let st = state(&step.status, &step.conclusion);
    let name_style = match st {
        State::Failed => Style::new().fg(theme::ERR).add_modifier(Modifier::BOLD),
        State::Running => Style::new().fg(theme::WARN),
        State::Skipped | State::Waiting | State::Cancelled => theme::muted(),
        State::Done => Style::new(),
    };
    let mut text = vec![Span::styled(step.name.clone(), name_style)];
    let dur = took(
        &step.started_at,
        &step.completed_at,
        st == State::Running,
        now,
    );
    let mut tail = String::new();
    if !dur.is_empty() {
        tail.push_str(&format!("  {dur}"));
    }
    if !st.word().is_empty() {
        tail.push_str(&format!("  {} {}", st.glyph(), st.word()));
    }
    if !tail.is_empty() {
        let style = match st {
            State::Failed | State::Running => Style::new().fg(st.color()),
            _ => theme::muted(),
        };
        text.push(Span::styled(tail, style));
    }
    (None, Style::new().fg(st.color()), text)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A timestamp `secs` seconds into an afternoon of 2026-12-16.
    fn at(secs: i64) -> String {
        let t = 10 * 3600 + secs;
        format!(
            "2026-12-16T{:02}:{:02}:{:02}Z",
            t / 3600,
            t % 3600 / 60,
            t % 60
        )
    }

    fn step(name: &str, conclusion: &str, from: i64, to: i64) -> Step {
        Step {
            name: name.into(),
            status: "completed".into(),
            conclusion: conclusion.into(),
            started_at: at(from),
            completed_at: at(to),
        }
    }

    fn job(name: &str, conclusion: &str, from: i64, to: i64, steps: &[&str]) -> Job {
        let n = steps.len().max(1) as i64;
        Job {
            name: name.into(),
            status: "completed".into(),
            conclusion: conclusion.into(),
            started_at: at(from),
            completed_at: at(to),
            steps: steps
                .iter()
                .enumerate()
                .map(|(i, s)| {
                    step(
                        s,
                        "success",
                        from + i as i64 * (to - from) / n,
                        from + (i as i64 + 1) * (to - from) / n,
                    )
                })
                .collect(),
        }
    }

    /// The release workflow of this very repository: one job, two builds in parallel, then a
    /// publishing job.
    fn release() -> Vec<Job> {
        vec![
            job(
                "Read version",
                "success",
                0,
                5,
                &["Set up job", "Read version"],
            ),
            job("Build windows", "success", 9, 62, &["Set up job", "Build"]),
            job("Build linux", "success", 9, 55, &["Set up job", "Build"]),
            job(
                "Publish release",
                "success",
                65,
                78,
                &["Set up job", "Publish"],
            ),
        ]
    }

    fn picture(jobs: &[Job]) -> Vec<String> {
        let (rows, _) = lines(jobs, 0, 10);
        rows.into_iter()
            .map(|l| match l {
                TLine::Spans(line) => line.spans.iter().map(|s| s.content.as_ref()).collect(),
                _ => String::new(),
            })
            .collect()
    }

    #[test]
    fn jobs_that_start_after_others_finished_follow_them() {
        let jobs = release();
        let (order, parents) = dependencies(&jobs);
        assert_eq!(order, vec![0, 1, 2, 3]);
        assert!(parents[0].is_empty(), "the first job has nothing before it");
        assert_eq!(parents[1], vec![0]);
        assert_eq!(
            parents[2],
            vec![0],
            "parallel builds both follow the first job"
        );
        let mut last = parents[3].clone();
        last.sort();
        assert_eq!(
            last,
            vec![1, 2],
            "the publishing job follows both builds, not the first"
        );
    }

    #[test]
    fn jobs_that_overlap_are_side_by_side() {
        let jobs = vec![
            job("lint", "success", 0, 20, &["a"]),
            job("test", "success", 1, 40, &["b"]),
        ];
        let (_, parents) = dependencies(&jobs);
        assert!(parents.iter().all(|p| p.is_empty()));
    }

    #[test]
    fn jobs_that_have_not_started_follow_nothing_and_come_last() {
        let mut waiting = job("deploy", "", 0, 0, &["Set up job"]);
        waiting.status = "queued".into();
        waiting.started_at = "0001-01-01T00:00:00Z".into();
        waiting.completed_at = "0001-01-01T00:00:00Z".into();
        let jobs = vec![waiting, job("build", "success", 0, 30, &["Build"])];
        let (order, parents) = dependencies(&jobs);
        assert_eq!(order, vec![1, 0]);
        assert!(parents[0].is_empty());
    }

    #[test]
    fn the_graph_forks_into_parallel_jobs_and_joins_again() {
        let p = picture(&release());
        // every job and every step is a row: 4 jobs + 8 steps
        assert_eq!(p.len(), 12, "{p:#?}");
        // a fork after the first job's last step, a join into the publishing job
        assert!(
            p.iter().any(|r| r.contains('╮')),
            "a lane leaves:\n{}",
            p.join("\n")
        );
        assert!(
            p.iter().any(|r| r.contains('╯')),
            "lanes come together:\n{}",
            p.join("\n")
        );
        // jobs are the big dots, steps the small ones
        assert_eq!(p.iter().filter(|r| r.contains('◉')).count(), 4);
        assert!(p[0].contains('◉') && p[0].contains("Read version"));
        assert!(p[1].contains('●') && p[1].contains("Set up job"));
        println!("{}", p.join("\n"));
    }

    #[test]
    fn a_single_job_is_a_plain_column() {
        let p = picture(&[job("only", "success", 0, 10, &["one", "two"])]);
        assert_eq!(p.len(), 3);
        assert!(
            p.iter().all(|r| !r.contains('│') && !r.contains('╮')),
            "{p:?}"
        );
    }

    #[test]
    fn steps_say_how_long_they_took_and_what_went_wrong() {
        let mut j = job("Build", "failure", 0, 70, &["Set up job"]);
        j.steps.push(step("Run tests", "failure", 10, 70));
        j.steps.push(Step {
            name: "Upload".into(),
            status: "completed".into(),
            conclusion: "skipped".into(),
            ..Default::default()
        });
        let p = picture(&[j]);
        assert!(p[0].contains("✗") && p[0].contains("1m 10s"), "{}", p[0]);
        assert!(
            p[2].contains("Run tests") && p[2].contains("1m 00s") && p[2].contains("failed"),
            "{}",
            p[2]
        );
        assert!(
            p[3].contains("Upload") && p[3].contains("skipped"),
            "{}",
            p[3]
        );
    }

    #[test]
    fn a_running_job_counts_up_from_its_start() {
        let mut j = job("Build", "", 0, 0, &[]);
        j.status = "in_progress".into();
        j.completed_at = "0001-01-01T00:00:00Z".into();
        let now = when(&at(90)).unwrap();
        let p = lines(&[j], now, 10).0;
        let TLine::Spans(line) = &p[0] else { panic!() };
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(
            text.contains("running") && text.contains("1m 30s"),
            "{text}"
        );
    }

    fn text_of(l: &TLine) -> String {
        match l {
            TLine::Spans(line) => line.spans.iter().map(|s| s.content.as_ref()).collect(),
            _ => String::new(),
        }
    }

    /// A setup job, `n` jobs in parallel after it, and a job that waits for all of them.
    fn wide(n: usize) -> Vec<Job> {
        let mut jobs = vec![job("setup", "success", 0, 5, &["a"])];
        jobs.extend((0..n).map(|i| job(&format!("matrix {i}"), "success", 9, 40, &["a", "b"])));
        jobs.push(job("finish", "success", 45, 50, &["a"]));
        jobs
    }

    #[test]
    fn a_wide_matrix_is_still_a_graph_with_every_job_and_step() {
        let jobs = wide(20);
        let (rows, notes) = lines(&jobs, 0, 8);
        // 22 jobs, 1 + 20 * 2 + 1 steps: nothing is left out
        assert_eq!(rows.len(), 22 + 42);
        let text: Vec<String> = rows.iter().map(text_of).collect();
        for i in 0..20 {
            assert!(text.iter().any(|r| r.contains(&format!("matrix {i}"))));
        }
        assert!(text.iter().all(|r| !r.trim().is_empty()));
        assert!(notes.thinned, "and it says that hand-overs were left out");
        // the dots are the graph's own: big for jobs, small for steps
        assert_eq!(text.iter().filter(|r| r.contains('◉')).count(), 22);
        // no more lanes than were allowed: the text starts at the same column everywhere
        let start = |r: &String| r.chars().position(|c| c.is_alphabetic()).unwrap();
        assert!(
            text.iter().all(|r| start(r) <= 8 * 2 + 1),
            "{}",
            text.join("\n")
        );
    }

    #[test]
    fn what_fits_keeps_its_real_forks_and_joins() {
        let jobs = wide(3);
        let (rows, notes) = lines(&jobs, 0, 8);
        let text: Vec<String> = rows.iter().map(text_of).collect();
        assert!(!notes.thinned && notes.inferred);
        assert!(text.iter().any(|r| r.contains('╮')) && text.iter().any(|r| r.contains('╯')));
    }

    #[test]
    fn only_the_widest_hand_overs_are_dropped() {
        // two fan-outs of different width: the wide one goes first, the small one stays
        let mut jobs = vec![job("a", "success", 0, 5, &["x"])];
        jobs.extend((0..2).map(|i| job(&format!("small {i}"), "success", 9, 20, &["x"])));
        jobs.push(job("b", "success", 25, 30, &["x"]));
        jobs.extend((0..9).map(|i| job(&format!("big {i}"), "success", 35, 60, &["x"])));
        let (rows, notes) = lines(&jobs, 0, 4);
        let text: Vec<String> = rows.iter().map(text_of).collect();
        assert!(notes.thinned);
        assert!(
            text.iter().any(|r| r.contains('╮')),
            "the small fork is still drawn"
        );
        let start = |r: &String| r.chars().position(|c| c.is_alphabetic()).unwrap();
        assert!(text.iter().all(|r| start(r) <= 4 * 2 + 1));
    }

    #[test]
    fn interleaved_chains_do_not_run_away_either() {
        // five unrelated two-job chains that all start together
        let mut jobs = Vec::new();
        for i in 0..5 {
            jobs.push(job(&format!("first {i}"), "success", i, 20 + i, &["x"]));
        }
        for i in 0..5 {
            jobs.push(job(
                &format!("second {i}"),
                "success",
                30 + i,
                50 + i,
                &["x"],
            ));
        }
        let (rows, _) = lines(&jobs, 0, 3);
        assert_eq!(rows.len(), 10 + 10);
    }

    #[test]
    fn the_lane_budget_follows_the_width_of_the_pane() {
        assert_eq!(lane_budget(0), 10);
        assert_eq!(lane_budget(30), 3, "never fewer than three");
        assert!(lane_budget(60) < lane_budget(100));
        assert_eq!(lane_budget(400), 16);
    }

    #[test]
    fn durations_read_naturally() {
        assert_eq!(duration(0), "0s");
        assert_eq!(duration(59), "59s");
        assert_eq!(duration(60), "1m 00s");
        assert_eq!(duration(3725), "1h 02m");
        assert_eq!(duration(-5), "0s");
    }

    /// A real run, drawn for several pane widths.
    /// `CGIT_SMOKE_REPO=tokio-rs/tokio CGIT_SMOKE_RUN=50121051183 cargo test real_run_graph -- --ignored --nocapture`
    #[test]
    #[ignore = "needs gh, a login and the network"]
    fn real_run_graph() {
        let repo = std::env::var("CGIT_SMOKE_REPO").unwrap();
        let run: u64 = std::env::var("CGIT_SMOKE_RUN").unwrap().parse().unwrap();
        let mut gh = crate::gh::Gh::new(
            &std::env::current_dir().unwrap(),
            std::path::Path::new("gh"),
        );
        gh.repo = Some(repo);
        let detail = gh.run_detail(run).unwrap();
        let steps: usize = detail.jobs.iter().map(|j| j.steps.len()).sum();
        println!("{} jobs, {steps} steps", detail.jobs.len());
        for cols in [50, 90, 140] {
            let (rows, notes) = lines(
                &detail.jobs,
                crate::gh::model::now_secs(),
                lane_budget(cols),
            );
            let width = rows
                .first()
                .map(text_of)
                .map(|t| t.chars().take_while(|c| !c.is_alphabetic()).count());
            println!(
                "--- pane of {cols} columns: {} lanes at most, {} rows, {notes:?}, text starts at column {width:?}",
                lane_budget(cols),
                rows.len()
            );
            if cols == 90 {
                for r in rows.iter().take(70) {
                    println!("{}", text_of(r));
                }
            }
        }
    }
}
