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

/// More lanes than this (a wide matrix) would leave no room for the names.
const MAX_LANES: usize = 10;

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

/// The rows of the graph, and whether any hand-over between jobs was drawn (those are the part
/// that is worked out rather than known). None when there are too many lanes to draw.
pub fn lines(jobs: &[Job], now: i64) -> Option<(Vec<TLine>, bool)> {
    let (order, parents) = dependencies(jobs);
    let mut followers: Vec<Vec<usize>> = vec![Vec::new(); jobs.len()];
    for &b in &order {
        for &a in &parents[b] {
            followers[a].push(b);
        }
    }
    let inferred = parents.iter().any(|p| !p.is_empty());

    let mut nodes: Vec<(String, Vec<String>)> = Vec::new();
    let mut kinds: Vec<Kind> = Vec::new();
    for &i in &order {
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

    let g = graph::layout_nodes(nodes.iter().map(|(id, p)| (id.as_str(), p.as_slice())));
    if g.lanes > MAX_LANES {
        return None;
    }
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
    Some((out, inferred))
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
        let (rows, _) = lines(jobs, 0).unwrap();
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
        let p = lines(&[j], now).unwrap().0;
        let TLine::Spans(line) = &p[0] else { panic!() };
        let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
        assert!(
            text.contains("running") && text.contains("1m 30s"),
            "{text}"
        );
    }

    #[test]
    fn too_many_jobs_following_one_fall_back_to_the_plain_list() {
        // a setup job and a wide matrix after it: every matrix job needs its own lane
        let mut jobs = vec![job("setup", "success", 0, 5, &["a"])];
        jobs.extend((0..14).map(|i| job(&format!("matrix {i}"), "success", 9, 40, &["a", "b"])));
        assert!(lines(&jobs, 0).is_none());
        // a narrower one is drawn
        jobs.truncate(5);
        assert!(lines(&jobs, 0).is_some());
        // and jobs that merely overlap never need more than one lane
        let flat: Vec<Job> = (0..14)
            .map(|i| job(&format!("m{i}"), "success", 0, 30, &["a"]))
            .collect();
        assert!(lines(&flat, 0).is_some());
    }

    #[test]
    fn durations_read_naturally() {
        assert_eq!(duration(0), "0s");
        assert_eq!(duration(59), "59s");
        assert_eq!(duration(60), "1m 00s");
        assert_eq!(duration(3725), "1h 02m");
        assert_eq!(duration(-5), "0s");
    }
}
