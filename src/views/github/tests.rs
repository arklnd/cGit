//! The GitHub tab against a fake `gh`: real keys and mouse events go in, real screens come out,
//! and the fake records which commands were run and what was sent to them.

use std::thread;
use std::time::{Duration, Instant};

use ratatui::Terminal;
use ratatui::backend::TestBackend;
use ratatui::crossterm::event::{
    KeyCode, KeyEvent, KeyModifiers, MouseButton, MouseEvent, MouseEventKind,
};

use super::*;
use crate::app::Tab;
use crate::gh::query::PrState;
use crate::gh::testutil::FakeGh;
use crate::git::testutil::{TestRepo, add_bare_origin};
use crate::hits::Hit;
use crate::popup::Popup;
use crate::settings::Settings;

const PRS: &str = r#"[
 {"number":7,"title":"Add login form","state":"OPEN","isDraft":false,"author":{"login":"alice"},
  "headRefName":"feat/login","baseRefName":"main","updatedAt":"2026-12-16T10:00:00Z",
  "reviewDecision":"APPROVED","labels":[{"name":"enhancement"}],
  "statusCheckRollup":[{"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"SUCCESS","workflowName":"CI"}],
  "url":"https://github.com/o/r/pull/7","mergeable":"MERGEABLE"},
 {"number":5,"title":"Fix crash on startup","state":"OPEN","isDraft":true,"author":{"login":"bob"},
  "headRefName":"fix/crash","baseRefName":"main","updatedAt":"2026-12-15T10:00:00Z",
  "reviewDecision":"","labels":[],
  "statusCheckRollup":[{"__typename":"CheckRun","name":"test","status":"COMPLETED","conclusion":"FAILURE","workflowName":"CI"}],
  "url":"https://github.com/o/r/pull/5","mergeable":"CONFLICTING"}
]"#;

const PR_DETAIL: &str = r#"{"body":"Adds the login form.\n<!-- template hint -->","additions":10,"deletions":2,"changedFiles":1,
 "headRefOid":"abc123","reviewRequests":[{"login":"erin"}],
 "comments":[{"author":{"login":"bob"},"body":"Looks good to me","createdAt":"2026-12-16T11:00:00Z"}],
 "reviews":[{"author":{"login":"carol"},"state":"APPROVED","body":"ship it","submittedAt":"2026-12-16T12:00:00Z"}],
 "files":[{"path":"src/login.rs","additions":10,"deletions":2}]}"#;

const CHECKS: &str =
    r#"[{"name":"test","workflow":"CI","bucket":"pass","state":"SUCCESS","link":""}]"#;

const DIFF: &str = "diff --git a/login.rs b/login.rs\nindex 111..222 100644\n--- a/login.rs\n+++ b/login.rs\n@@ -1,2 +1,3 @@\n fn login() {}\n+fn logout() {}\n fn other() {}\n";

const ISSUES: &str = r#"[{"number":3,"title":"Crash when saving","state":"OPEN","author":{"login":"dave"},
 "assignees":[],"labels":[{"name":"bug"}],"updatedAt":"2026-12-14T10:00:00Z","url":"https://github.com/o/r/issues/3"}]"#;

const ISSUE_DETAIL: &str = r#"{"body":"Steps to reproduce: save twice.","comments":[],"createdAt":"2026-12-14T09:00:00Z"}"#;

const RUNS: &str = r#"[
 {"conclusion":"failure","createdAt":"2026-12-16T10:43:22Z","databaseId":55,"displayTitle":"feat: login","event":"push",
  "headBranch":"main","status":"completed","url":"https://github.com/o/r/actions/runs/55","workflowName":"CI"},
 {"conclusion":"","createdAt":"2026-12-16T11:43:22Z","databaseId":56,"displayTitle":"chore: bump","event":"push",
  "headBranch":"main","status":"in_progress","url":"https://github.com/o/r/actions/runs/56","workflowName":"CI"}
]"#;

const RUN_DETAIL: &str = r#"{"jobs":[{"name":"Build","status":"completed","conclusion":"failure",
 "steps":[{"name":"Set up job","status":"completed","conclusion":"success"},
          {"name":"Run tests","status":"completed","conclusion":"failure"}]}]}"#;

const LOG: &str = "Build\tRun tests\t2026Z ##[group]cargo test\nBuild\tRun tests\t2026Z test login ... FAILED\nBuild\tRun tests\t2026Z ##[error]Process completed with exit code 101.\n";

struct Fx {
    repo: TestRepo,
    fake: FakeGh,
    app: App,
}

fn fake_with_everything() -> FakeGh {
    let fake = FakeGh::new();
    fake.ready();
    fake.reply("pr list", PRS, 0);
    fake.reply("pr view", PR_DETAIL, 0);
    fake.reply("pr checks", CHECKS, 0);
    fake.reply("pr diff", DIFF, 0);
    fake.reply("issue list", ISSUES, 0);
    fake.reply("issue view", ISSUE_DETAIL, 0);
    fake.reply("run list", RUNS, 0);
    fake.reply("run view", RUN_DETAIL, 0);
    fake.reply("run view 55 --log-failed", LOG, 0);
    fake.reply(
        "workflow list",
        r#"[{"id":9,"name":"CI","state":"active","path":"ci.yml"}]"#,
        0,
    );
    // the commands that change something succeed quietly, and stdin is recorded for them
    for verb in [
        "pr checkout",
        "pr merge",
        "pr review",
        "pr comment",
        "pr close",
        "pr reopen",
        "pr ready",
        "pr edit",
        "issue develop",
        "issue create",
        "issue close",
        "issue comment",
        "issue edit",
        "run rerun",
        "run cancel",
        "workflow run",
    ] {
        fake.reply(verb, "", 0);
    }
    fake
}

fn setup() -> Fx {
    let repo = TestRepo::new();
    repo.commit_file("a.txt", "1\n", "init");
    repo.sh(&["remote", "add", "origin", "https://github.com/o/r.git"]);
    let fake = fake_with_everything();
    let mut app = App::new(repo.git.clone());
    app.gh.program = fake.path();
    app.detect_gh();
    Fx { repo, fake, app }
}

fn press(app: &mut App, c: char) {
    app.on_key(KeyEvent::new(KeyCode::Char(c), KeyModifiers::NONE));
}

fn key(app: &mut App, code: KeyCode) {
    app.on_key(KeyEvent::new(code, KeyModifiers::NONE));
}

fn ctrl_s(app: &mut App) {
    app.on_key(KeyEvent::new(KeyCode::Char('s'), KeyModifiers::CONTROL));
}

fn type_text(app: &mut App, text: &str) {
    for c in text.chars() {
        press(app, c);
    }
}

fn screen(app: &mut App, w: u16, h: u16) -> String {
    let mut term = Terminal::new(TestBackend::new(w, h)).unwrap();
    term.draw(|f| crate::ui::draw(f, app)).unwrap();
    let buf = term.backend().buffer().clone();
    (0..buf.area.height)
        .map(|y| {
            (0..buf.area.width)
                .map(|x| buf[(x, y)].symbol().to_string())
                .collect::<String>()
                .trim_end()
                .to_string()
        })
        .collect::<Vec<_>>()
        .join("\n")
}

fn click(app: &mut App, hit: Hit) {
    let r = app
        .hits
        .find(hit)
        .unwrap_or_else(|| panic!("{hit:?} is not on screen"));
    app.on_mouse(MouseEvent {
        kind: MouseEventKind::Down(MouseButton::Left),
        column: r.x + 1,
        row: r.y,
        modifiers: KeyModifiers::NONE,
    });
}

fn open_github(app: &mut App) {
    press(app, '7');
    assert_eq!(app.tab, Tab::Github, "the GitHub tab should open");
}

fn flash(app: &App) -> String {
    app.flash
        .as_ref()
        .map(|f| f.text.clone())
        .unwrap_or_default()
}

fn popup_title(app: &App) -> String {
    match &app.popup {
        Some(Popup::Confirm(c)) => c.title.clone(),
        Some(Popup::Menu(m)) => m.title.clone(),
        Some(Popup::Input(i)) => i.title.clone(),
        Some(Popup::Body(b)) => b.title.clone(),
        Some(Popup::Message(m)) => m.title.clone(),
        _ => String::new(),
    }
}

// ------------------------------------------------------------------ availability

#[test]
fn the_tab_only_exists_while_gh_is_ready() {
    let mut fx = setup();
    assert!(fx.app.tabs().contains(&Tab::Github));
    assert!(screen(&mut fx.app, 120, 20).contains("7 GitHub"));

    // not logged in: no tab, and its number does nothing
    let repo = TestRepo::new();
    repo.commit_file("a.txt", "1\n", "init");
    repo.sh(&["remote", "add", "origin", "https://github.com/o/r.git"]);
    let fake = FakeGh::new();
    fake.reply("--version", "gh version 2\n", 0);
    fake.reply("repo view", "run gh auth login\n", 4);
    let mut app = App::new(repo.git.clone());
    app.gh.program = fake.path();
    app.detect_gh();
    assert_eq!(app.gh.avail, Availability::NotLoggedIn);
    assert!(!app.tabs().contains(&Tab::Github));
    press(&mut app, '7');
    assert_eq!(app.tab, Tab::Changes);
    assert!(!screen(&mut app, 120, 20).contains("GitHub  "));

    // L walks through the tabs that are shown
    app.set_tab(Tab::Settings);
    press(&mut app, 'L');
    assert_eq!(app.tab, Tab::Changes, "wraps around without the GitHub tab");
}

#[test]
fn h_and_l_include_the_github_tab_when_it_is_there() {
    let mut fx = setup();
    fx.app.set_tab(Tab::Settings);
    press(&mut fx.app, 'L');
    assert_eq!(fx.app.tab, Tab::Github);
    press(&mut fx.app, 'L');
    assert_eq!(fx.app.tab, Tab::Changes);
    press(&mut fx.app, 'H');
    assert_eq!(fx.app.tab, Tab::Github);
}

#[test]
fn a_missing_gh_is_explained_in_settings() {
    let repo = TestRepo::new();
    repo.commit_file("a.txt", "1\n", "init");
    repo.sh(&["remote", "add", "origin", "https://github.com/o/r.git"]);
    let mut app = App::new(repo.git.clone());
    app.gh.program = repo.dir.path().join("no-such-gh");
    app.detect_gh();
    assert_eq!(app.gh.avail, Availability::Missing);
    app.set_tab(Tab::Settings);
    press(&mut app, 'G');
    press(&mut app, 'k');
    let s = screen(&mut app, 120, 40);
    assert!(s.contains("GitHub CLI"), "{s}");
    assert!(s.contains("gh not found"), "{s}");
    assert!(s.contains("cli.github.com"), "{s}");
}

#[test]
fn settings_shows_who_is_logged_in_and_the_switch_hides_the_tab() {
    let mut fx = setup();
    fx.app.set_tab(Tab::Settings);
    let s = screen(&mut fx.app, 140, 44);
    assert!(s.contains("✓ o/r · @alice"), "{s}");
    assert!(s.contains("GitHub integration"), "{s}");

    let off = Settings {
        github: false,
        ..fx.app.settings.clone()
    };
    fx.app.update_settings(off);
    assert_eq!(fx.app.gh.avail, Availability::Disabled);
    assert!(!fx.app.tabs().contains(&Tab::Github));

    // switching it on again finds gh again
    let on = Settings {
        github: true,
        ..fx.app.settings.clone()
    };
    fx.app.update_settings(on);
    assert!(fx.app.github_ready());
}

#[test]
fn a_network_hiccup_does_not_take_the_tab_away() {
    let mut fx = setup();
    open_github(&mut fx.app);
    fx.fake.reply("repo view", "dial tcp: i/o timeout\n", 1);
    press(&mut fx.app, 'r');
    assert_eq!(fx.app.tab, Tab::Github);
    assert!(fx.app.github_ready());
    assert!(
        flash(&fx.app).contains("Could not reach GitHub"),
        "{}",
        flash(&fx.app)
    );
}

#[test]
fn losing_gh_while_on_the_tab_goes_back_to_changes() {
    let mut fx = setup();
    open_github(&mut fx.app);
    fx.fake.reply("repo view", "login please\n", 4);
    press(&mut fx.app, 'r');
    // `r` looks again; the tab is gone and we are not left on it
    assert_eq!(fx.app.tab, Tab::Changes);
    assert!(
        flash(&fx.app).contains("no longer available"),
        "{}",
        flash(&fx.app)
    );
}

// ------------------------------------------------------------------ pull requests

#[test]
fn the_list_and_the_overview_of_the_first_pull_request_are_shown() {
    let mut fx = setup();
    open_github(&mut fx.app);
    let s = screen(&mut fx.app, 150, 34);
    println!("{s}");
    assert!(s.contains("7 GitHub (2)"), "tab count");
    assert!(s.contains("Pull requests (2)"));
    assert!(s.contains("Add login form") && s.contains("Fix crash on startup"));
    assert!(s.contains("alice") && s.contains("feat/login → main"));
    // overview of #7
    assert!(s.contains("can be merged"), "mergeable chip");
    assert!(s.contains("CI / test"), "the detailed checks");
    assert!(s.contains("Adds the login form."), "description");
    assert!(!s.contains("template hint"), "html comments are dropped");
    assert!(s.contains("Looks good to me"), "comment");
    assert!(s.contains("carol") && s.contains("ship it"), "review");
    assert!(s.contains("src/login.rs"), "files");
    assert!(s.contains("Review requested from erin"));
    assert!(fx.fake.called("pr list --json"));
}

#[test]
fn moving_down_shows_the_next_pull_request() {
    let mut fx = setup();
    open_github(&mut fx.app);
    press(&mut fx.app, 'j');
    let s = screen(&mut fx.app, 150, 34);
    assert!(s.contains("#5"), "{s}");
    assert!(s.contains("DRAFT"));
    assert!(s.contains("has conflicts"));
    assert!(fx.fake.called("pr view 5"));
}

#[test]
fn e_in_the_pull_request_diff_opens_the_file_at_the_hunk() {
    let mut fx = setup();
    open_github(&mut fx.app);
    press(&mut fx.app, 'd');
    let s = screen(&mut fx.app, 150, 30);
    assert!(s.contains("fn logout() {}"), "{s}");

    // login.rs is not in this work tree: say so instead of opening an empty buffer
    press(&mut fx.app, 'e');
    assert!(fx.app.external.is_none());
    assert!(
        fx.app.popup.is_none(),
        "`e` in the diff must not edit the pull request"
    );
    assert!(flash(&fx.app).contains("login.rs"), "{}", flash(&fx.app));

    fx.repo.write("login.rs", "fn login() {}\nfn other() {}\n");
    press(&mut fx.app, 'e');
    match fx.app.external.take() {
        Some(crate::app::External::Editor { path, line }) => {
            assert_eq!(path, fx.app.git.root.join("login.rs"));
            assert_eq!(line, Some(2), "the added line is line 2");
        }
        _ => panic!("no editor was requested"),
    }

    // in the overview `e` is still "edit the pull request"
    key(&mut fx.app, KeyCode::Tab);
    press(&mut fx.app, 'e');
    assert!(fx.app.external.is_none());
    assert!(fx.app.popup.is_some());
}

#[test]
fn the_diff_comes_from_gh_into_the_diff_viewer() {
    let mut fx = setup();
    open_github(&mut fx.app);
    press(&mut fx.app, 'd');
    assert!(fx.app.github.pulls.show_diff);
    assert_eq!(fx.app.github.pulls.focus, pulls::Focus::Detail);
    let s = screen(&mut fx.app, 150, 30);
    assert!(s.contains("fn logout() {}"), "{s}");
    assert!(s.contains("#7 diff") && s.contains("+1"));
    assert!(fx.fake.called("pr diff 7 --color never"));
    // Tab flips back to the overview, Esc to the list
    key(&mut fx.app, KeyCode::Tab);
    assert!(!fx.app.github.pulls.show_diff);
    key(&mut fx.app, KeyCode::Esc);
    assert_eq!(fx.app.github.pulls.focus, pulls::Focus::List);
}

#[test]
fn a_filter_change_asks_again_with_the_new_arguments() {
    let mut fx = setup();
    open_github(&mut fx.app);
    press(&mut fx.app, 's');
    assert_eq!(fx.app.github.pulls.query.state, PrState::Merged);
    assert!(fx.fake.called("--state merged"));
    press(&mut fx.app, 'a');
    assert!(fx.fake.called("--author @me"));
    let s = screen(&mut fx.app, 150, 20);
    assert!(s.contains("merged") && s.contains("mine"), "{s}");

    // searching
    press(&mut fx.app, '/');
    assert_eq!(popup_title(&fx.app), "Search pull requests");
    type_text(&mut fx.app, "login");
    key(&mut fx.app, KeyCode::Enter);
    assert!(fx.fake.called("--search login"));
}

#[test]
fn checkout_runs_gh_and_refreshes_git() {
    let mut fx = setup();
    open_github(&mut fx.app);
    press(&mut fx.app, 'c');
    assert!(fx.fake.called("pr checkout 7 -R o/r"));
    assert!(flash(&fx.app).contains("Checked out pull request #7"));
}

#[test]
fn merging_asks_which_way_then_confirms_and_pins_the_commit() {
    let mut fx = setup();
    open_github(&mut fx.app);
    press(&mut fx.app, 'm');
    assert_eq!(popup_title(&fx.app), "Merge #7");
    // the repository allows squash and merge commits, not rebase
    let Some(Popup::Menu(m)) = &fx.app.popup else {
        panic!("a menu of merge methods");
    };
    let labels: Vec<&str> = m.items.iter().map(|(l, _)| l.as_str()).collect();
    assert_eq!(labels.len(), 4, "{labels:?}");
    assert!(labels[0].contains("Squash") && !labels.iter().any(|l| l.contains("Rebase")));
    press(&mut fx.app, '1');
    assert!(matches!(fx.app.popup, Some(Popup::Confirm(_))));
    assert!(
        !fx.fake.called("pr merge"),
        "nothing happens before the confirmation"
    );
    press(&mut fx.app, 'y');
    assert!(
        fx.fake
            .called("pr merge 7 --squash --match-head-commit abc123 -R o/r"),
        "{:?}",
        fx.fake.calls()
    );
    assert!(flash(&fx.app).contains("Merged pull request #7"));
}

#[test]
fn merge_and_delete_branch_is_a_separate_choice() {
    let mut fx = setup();
    open_github(&mut fx.app);
    press(&mut fx.app, 'm');
    press(&mut fx.app, '2');
    press(&mut fx.app, 'y');
    assert!(fx.fake.called("pr merge 7 --squash --delete-branch"));
}

#[test]
fn drafts_and_conflicting_pull_requests_are_not_offered_for_merging() {
    let mut fx = setup();
    open_github(&mut fx.app);
    press(&mut fx.app, 'j');
    press(&mut fx.app, 'm');
    assert!(fx.app.popup.is_none());
    assert!(flash(&fx.app).contains("draft"), "{}", flash(&fx.app));
    assert!(!fx.fake.called("pr merge"));
}

#[test]
fn comments_go_to_gh_on_stdin() {
    let mut fx = setup();
    open_github(&mut fx.app);
    fx.fake
        .reply("pr comment", "https://github.com/o/r/pull/7#c1\n", 0);
    press(&mut fx.app, 'C');
    assert_eq!(popup_title(&fx.app), "Comment on #7");
    type_text(&mut fx.app, "Thanks, **merged** soon");
    key(&mut fx.app, KeyCode::Enter); // a newline inside the text
    type_text(&mut fx.app, "second line");
    ctrl_s(&mut fx.app);
    assert!(fx.app.popup.is_none());
    assert!(fx.fake.called("pr comment 7 --body-file - -R o/r"));
    assert_eq!(
        fx.fake.stdin_of("pr comment").as_deref(),
        Some("Thanks, **merged** soon\nsecond line")
    );
    assert!(flash(&fx.app).contains("pull/7#c1"), "the link is shown");
}

#[test]
fn reviewing_offers_approve_and_texts() {
    let mut fx = setup();
    open_github(&mut fx.app);
    press(&mut fx.app, 'v');
    press(&mut fx.app, '1');
    assert!(fx.fake.called("pr review 7 --approve"));

    press(&mut fx.app, 'v');
    press(&mut fx.app, '2');
    assert_eq!(popup_title(&fx.app), "Request changes on #7");
    ctrl_s(&mut fx.app); // an empty message is refused
    assert!(matches!(fx.app.popup, Some(Popup::Body(_))));
    type_text(&mut fx.app, "please add tests");
    ctrl_s(&mut fx.app);
    assert!(
        fx.fake
            .called("pr review 7 --request-changes --body-file -")
    );
    assert_eq!(
        fx.fake.stdin_of("pr review").as_deref(),
        Some("please add tests")
    );
}

#[test]
fn closing_asks_first_and_a_closed_one_reopens_at_once() {
    let mut fx = setup();
    open_github(&mut fx.app);
    press(&mut fx.app, 'x');
    assert_eq!(popup_title(&fx.app), "Close #7");
    assert!(!fx.fake.called("pr close"));
    press(&mut fx.app, 'y');
    assert!(fx.fake.called("pr close 7"));

    // a closed pull request: x reopens without a question
    let closed = PRS.replace("\"state\":\"OPEN\"", "\"state\":\"CLOSED\"");
    fx.fake.reply("pr list", &closed, 0);
    press(&mut fx.app, 'r');
    press(&mut fx.app, 'x');
    assert!(fx.fake.called("pr reopen 7"), "{:?}", fx.fake.calls());
}

#[test]
fn ready_for_review_and_back_to_draft() {
    let mut fx = setup();
    open_github(&mut fx.app);
    press(&mut fx.app, 'j'); // the draft
    press(&mut fx.app, 'R');
    assert!(fx.fake.called("pr ready 5 -R o/r"));
    press(&mut fx.app, 'k'); // #7 is not a draft: converting asks first
    press(&mut fx.app, 'R');
    assert!(matches!(fx.app.popup, Some(Popup::Confirm(_))));
    press(&mut fx.app, 'y');
    assert!(fx.fake.called("pr ready 7 --undo"));
}

#[test]
fn opening_the_browser_failing_shows_the_link() {
    let mut fx = setup();
    open_github(&mut fx.app);
    fx.fake.reply("pr view 7 --web", "no browser\n", 1);
    press(&mut fx.app, 'o');
    match &fx.app.popup {
        Some(Popup::Message(m)) => {
            assert_eq!(m.title, "Could not open the browser");
            assert!(m.text.contains("https://github.com/o/r/pull/7"));
        }
        _ => panic!("the link should be shown"),
    }
}

#[test]
fn editing_offers_title_description_labels_and_reviewers() {
    let mut fx = setup();
    open_github(&mut fx.app);
    press(&mut fx.app, 'e');
    press(&mut fx.app, '1');
    assert_eq!(popup_title(&fx.app), "Pull request title");
    // the current title is the starting point
    for _ in 0.."Add login form".len() {
        key(&mut fx.app, KeyCode::Backspace);
    }
    type_text(&mut fx.app, "New title");
    key(&mut fx.app, KeyCode::Enter);
    assert!(fx.fake.called("pr edit 7 --title New title"));

    press(&mut fx.app, 'e');
    press(&mut fx.app, '2');
    let Some(Popup::Body(b)) = &fx.app.popup else {
        panic!("the description editor");
    };
    assert!(b.editor.text().contains("Adds the login form."));
    ctrl_s(&mut fx.app);
    assert!(fx.fake.called("pr edit 7 --body-file -"));
}

// -------------------------------------------------------------- creating a pull request

#[test]
fn a_new_pull_request_pushes_the_branch_first_and_then_creates_it() {
    let repo = TestRepo::new();
    repo.commit_file("a.txt", "1\n", "init");
    repo.sh(&["switch", "-q", "-c", "feature/x"]);
    repo.commit_file("b.txt", "2\n", "Add b");
    let bare = add_bare_origin(&repo);
    let fake = fake_with_everything();
    fake.reply("pr create", "https://github.com/o/r/pull/9\n", 0);
    let mut app = App::new(repo.git.clone());
    app.gh.program = fake.path();
    app.detect_gh();
    open_github(&mut app);

    press(&mut app, 'n');
    assert!(
        popup_title(&app).contains("feature/x"),
        "{}",
        popup_title(&app)
    );
    assert!(popup_title(&app).contains("pushes it first"));
    press(&mut app, '1');
    assert!(fake.called("pr create --fill -R o/r"), "{:?}", fake.calls());
    assert!(flash(&app).contains("pull/9"), "{}", flash(&app));
    // the push really happened and set the upstream
    let branches = std::process::Command::new("git")
        .args(["-C"])
        .arg(bare.path())
        .args(["branch", "--list", "feature/x"])
        .output()
        .unwrap();
    assert!(String::from_utf8_lossy(&branches.stdout).contains("feature/x"));
    assert_eq!(
        app.status.branch.upstream.as_deref(),
        Some("origin/feature/x")
    );
}

#[test]
fn a_new_pull_request_with_a_written_title_and_description() {
    let repo = TestRepo::new();
    repo.commit_file("a.txt", "1\n", "init");
    repo.sh(&["switch", "-q", "-c", "feature/x"]);
    repo.commit_file("b.txt", "2\n", "Add b");
    let _bare = add_bare_origin(&repo);
    repo.sh(&["push", "-q", "-u", "origin", "feature/x"]);
    let fake = fake_with_everything();
    fake.reply("pr create", "https://github.com/o/r/pull/9\n", 0);
    let mut app = App::new(repo.git.clone());
    app.gh.program = fake.path();
    app.detect_gh();
    open_github(&mut app);

    press(&mut app, 'n');
    assert!(!popup_title(&app).contains("pushes"), "already pushed");
    press(&mut app, '3');
    assert_eq!(popup_title(&app), "Pull request title");
    // the title starts as the last commit's subject
    assert!(matches!(&app.popup, Some(Popup::Input(i)) if i.editor.text() == "Add b"));
    key(&mut app, KeyCode::Enter);
    assert!(popup_title(&app).starts_with("Describe: Add b"));
    type_text(&mut app, "Because b is needed.");
    ctrl_s(&mut app);
    assert!(fake.called("pr create --title Add b --body-file - -R o/r"));
    assert_eq!(
        fake.stdin_of("pr create").as_deref(),
        Some("Because b is needed.")
    );
    assert!(!fake.called("push"), "gh never pushes: git does");
}

#[test]
fn new_pull_request_refuses_the_default_branch_and_detached_heads() {
    let mut fx = setup();
    open_github(&mut fx.app);
    press(&mut fx.app, 'n');
    assert!(
        flash(&fx.app).contains("default branch"),
        "{}",
        flash(&fx.app)
    );
    assert!(fx.app.popup.is_none());

    fx.repo.sh(&["switch", "-q", "--detach", "HEAD"]);
    fx.app.refresh_all();
    press(&mut fx.app, 'n');
    assert!(flash(&fx.app).contains("detached"), "{}", flash(&fx.app));
}

#[test]
fn a_branch_with_an_open_pull_request_does_not_get_a_second_one() {
    let mut fx = setup();
    fx.repo.sh(&["switch", "-q", "-c", "feat/login"]); // #7's branch
    fx.app.refresh_all();
    open_github(&mut fx.app);
    press(&mut fx.app, 'n');
    assert!(flash(&fx.app).contains("already has an open pull request"));
}

// --------------------------------------------------------------------- recoveries

#[test]
fn a_login_problem_offers_gh_auth_login() {
    let mut fx = setup();
    open_github(&mut fx.app);
    fx.fake
        .reply("pr checkout", "To get started, run gh auth login\n", 4);
    press(&mut fx.app, 'c');
    assert_eq!(popup_title(&fx.app), "GitHub login required");
    press(&mut fx.app, 'y');
    match &fx.app.external {
        Some(crate::app::External::Command { args, .. }) => {
            assert_eq!(args, &["auth".to_string(), "login".to_string()]);
        }
        _ => panic!("gh auth login should be handed the terminal"),
    }
}

#[test]
fn checkout_blocked_by_local_changes_offers_to_stash() {
    let mut fx = setup();
    open_github(&mut fx.app);
    fx.fake.reply(
        "pr checkout",
        "error: Your local changes to the following files would be overwritten by checkout:\n\ta.txt\n",
        1,
    );
    press(&mut fx.app, 'c');
    assert_eq!(popup_title(&fx.app), "Local changes in the way");
}

#[test]
fn other_failures_show_gh_s_own_words() {
    let mut fx = setup();
    open_github(&mut fx.app);
    fx.fake
        .reply("pr review", "can not approve your own pull request\n", 1);
    press(&mut fx.app, 'v');
    press(&mut fx.app, '1');
    match &fx.app.popup {
        Some(Popup::Message(m)) => {
            assert_eq!(m.title, "gh pr review failed");
            assert!(m.text.contains("your own pull request"));
        }
        _ => panic!("an error popup"),
    }
}

#[test]
fn a_failing_list_says_so_and_r_tries_again() {
    let repo = TestRepo::new();
    repo.commit_file("a.txt", "1\n", "init");
    repo.sh(&["remote", "add", "origin", "https://github.com/o/r.git"]);
    let fake = fake_with_everything();
    fake.reply("pr list", "HTTP 502: bad gateway\n", 1);
    let mut app = App::new(repo.git.clone());
    app.gh.program = fake.path();
    app.detect_gh();
    open_github(&mut app);
    let s = screen(&mut app, 120, 20);
    assert!(
        s.contains("Could not load") && s.contains("HTTP 502"),
        "{s}"
    );

    fake.reply("pr list", PRS, 0);
    press(&mut app, 'r');
    assert!(screen(&mut app, 120, 20).contains("Add login form"));
}

#[test]
fn answers_asked_before_a_refresh_are_dropped() {
    let mut fx = setup();
    open_github(&mut fx.app);
    assert_eq!(fx.app.github.pulls.list.items.len(), 2);
    let key = fx.app.github.pulls.query.key();
    let stale = GhJob {
        generation: fx.app.github.generation - 1,
        key,
        data: Ok(GhData::Pulls(Vec::new())),
    };
    on_job(&mut fx.app, stale);
    assert_eq!(
        fx.app.github.pulls.list.items.len(),
        2,
        "the old answer is ignored"
    );
}

fn count_calls(fx: &Fx, prefix: &str) -> usize {
    fx.fake
        .calls()
        .iter()
        .filter(|c| c.starts_with(prefix))
        .count()
}

fn ctrl_r(app: &mut App) {
    app.on_key(KeyEvent::new(KeyCode::Char('r'), KeyModifiers::CONTROL));
}

#[test]
fn ctrl_r_refreshes_pull_requests_issues_and_actions_together() {
    let mut fx = setup();
    open_github(&mut fx.app);
    // only the pull requests have been looked at so far
    assert_eq!(count_calls(&fx, "issue list"), 0);
    assert_eq!(count_calls(&fx, "run list"), 0);
    let prs = count_calls(&fx, "pr list");

    ctrl_r(&mut fx.app);
    assert_eq!(count_calls(&fx, "pr list"), prs + 1);
    assert_eq!(count_calls(&fx, "issue list"), 1, "the other sections too");
    assert_eq!(count_calls(&fx, "run list"), 1);
    assert_eq!(flash(&fx.app), "GitHub is up to date");

    // what changed on GitHub shows up, in every section
    let changed = ISSUES.replace("Crash when saving", "Crash when closing");
    fx.fake.reply("issue list", &changed, 0);
    ctrl_r(&mut fx.app);
    press(&mut fx.app, '.');
    assert!(screen(&mut fx.app, 150, 30).contains("Crash when closing"));
    // and the counts of the sections that are not on screen are there too
    let s = screen(&mut fx.app, 150, 30);
    assert!(
        s.contains("Pull requests (2)") && s.contains("Issues (1)"),
        "{s}"
    );
}

#[test]
fn f5_does_the_same_and_leaves_git_alone() {
    let mut fx = setup();
    open_github(&mut fx.app);
    // a change in the work tree that git has not been asked about
    std::fs::write(fx.repo.dir.path().join("new.txt"), "x").unwrap();
    let before = count_calls(&fx, "pr list");
    key(&mut fx.app, KeyCode::F(5));
    assert_eq!(count_calls(&fx, "pr list"), before + 1);
    assert_eq!(count_calls(&fx, "issue list"), 1);
    assert_eq!(flash(&fx.app), "GitHub is up to date");
    assert_ne!(flash(&fx.app), "Refreshed", "that is what `r` says");
    assert!(
        !fx.app.status.entries.iter().any(|e| e.path == "new.txt"),
        "git was not asked again"
    );

    // `r`, the global key, does refresh git as well
    press(&mut fx.app, 'r');
    assert!(fx.app.status.entries.iter().any(|e| e.path == "new.txt"));
}

#[test]
fn the_selected_pull_request_is_loaded_again_too() {
    let mut fx = setup();
    open_github(&mut fx.app);
    assert_eq!(count_calls(&fx, "pr view 7"), 1);
    let more = PR_DETAIL.replace("Looks good to me", "Now with a new comment");
    fx.fake.reply("pr view", &more, 0);
    ctrl_r(&mut fx.app);
    assert_eq!(count_calls(&fx, "pr view 7"), 2);
    assert!(screen(&mut fx.app, 150, 34).contains("Now with a new comment"));
}

#[test]
fn a_refresh_that_fails_says_which_part_failed() {
    let mut fx = setup();
    open_github(&mut fx.app);
    fx.fake.reply("issue list", "HTTP 502: bad gateway\n", 1);
    ctrl_r(&mut fx.app);
    assert!(
        flash(&fx.app).contains("Could not refresh GitHub"),
        "{}",
        flash(&fx.app)
    );
    assert!(flash(&fx.app).contains("HTTP 502"));
    // the pull requests were fine and are still there
    assert_eq!(fx.app.github.pulls.list.items.len(), 2);
}

#[test]
fn ctrl_r_does_nothing_where_github_is_not_ready() {
    let repo = TestRepo::new();
    repo.commit_file("a.txt", "1\n", "init");
    let mut app = App::new(repo.git.clone());
    app.gh.avail = Availability::Missing;
    ctrl_r(&mut app);
    key(&mut app, KeyCode::F(5));
    assert_eq!(app.tab, Tab::Changes);
    assert!(!app.github.refreshing);
}

#[test]
fn in_the_background_a_refresh_says_so_and_then_that_it_is_done() {
    let mut fx = setup();
    fx.app.jobs.enabled = true;
    press(&mut fx.app, '7');
    let start = Instant::now();
    while fx.app.github.pulls.list.items.is_empty() {
        fx.app.tick();
        thread::sleep(Duration::from_millis(10));
        assert!(start.elapsed() < Duration::from_secs(20), "timed out");
    }
    ctrl_r(&mut fx.app);
    assert_eq!(flash(&fx.app), "Refreshing GitHub…");
    assert!(fx.app.github.refreshing);
    // the old list stays on screen while the new one is on its way
    assert!(screen(&mut fx.app, 150, 30).contains("Add login form"));
    while fx.app.github.refreshing {
        fx.app.tick();
        thread::sleep(Duration::from_millis(10));
        assert!(start.elapsed() < Duration::from_secs(20), "timed out");
    }
    assert_eq!(flash(&fx.app), "GitHub is up to date");
    assert_eq!(count_calls(&fx, "issue list"), 1);
}

#[test]
fn refreshing_with_r_asks_github_again() {
    let mut fx = setup();
    open_github(&mut fx.app);
    let count = |fx: &Fx| {
        fx.fake
            .calls()
            .iter()
            .filter(|c| c.starts_with("pr list"))
            .count()
    };
    let before = count(&fx);
    press(&mut fx.app, 'r');
    assert_eq!(count(&fx), before + 1);
}

// ------------------------------------------------------------------------- issues

#[test]
fn issues_list_overview_and_actions() {
    let mut fx = setup();
    open_github(&mut fx.app);
    press(&mut fx.app, '.');
    assert_eq!(fx.app.github.section, Section::Issues);
    let s = screen(&mut fx.app, 150, 30);
    assert!(s.contains("Crash when saving") && s.contains("dave"), "{s}");
    assert!(s.contains("Steps to reproduce"), "the description");
    assert!(s.contains("[bug]"));

    // new issue: title, then description
    press(&mut fx.app, 'n');
    assert_eq!(popup_title(&fx.app), "New issue");
    type_text(&mut fx.app, "It breaks");
    key(&mut fx.app, KeyCode::Enter);
    type_text(&mut fx.app, "Details here");
    ctrl_s(&mut fx.app);
    assert!(
        fx.fake
            .called("issue create --title It breaks --body-file - -R o/r")
    );
    assert_eq!(
        fx.fake.stdin_of("issue create").as_deref(),
        Some("Details here")
    );

    // closing asks first
    press(&mut fx.app, 'x');
    assert_eq!(popup_title(&fx.app), "Close #3");
    press(&mut fx.app, 'y');
    assert!(fx.fake.called("issue close 3"));

    // a comment
    press(&mut fx.app, 'C');
    type_text(&mut fx.app, "me too");
    ctrl_s(&mut fx.app);
    assert!(fx.fake.called("issue comment 3 --body-file -"));
}

#[test]
fn a_branch_for_an_issue_is_created_and_checked_out_by_gh() {
    let mut fx = setup();
    open_github(&mut fx.app);
    press(&mut fx.app, '.');
    press(&mut fx.app, 'B');
    assert_eq!(popup_title(&fx.app), "Branch for #3");
    key(&mut fx.app, KeyCode::Enter); // an empty name lets GitHub choose
    assert!(
        fx.fake.called("issue develop 3 --checkout -R o/r"),
        "{:?}",
        fx.fake.calls()
    );
    assert!(!fx.fake.called("--name"));

    press(&mut fx.app, 'B');
    type_text(&mut fx.app, "fix-3");
    key(&mut fx.app, KeyCode::Enter);
    assert!(fx.fake.called("issue develop 3 --checkout --name fix-3"));
}

#[test]
fn issues_switched_off_are_said_so() {
    let repo = TestRepo::new();
    repo.commit_file("a.txt", "1\n", "init");
    repo.sh(&["remote", "add", "origin", "https://github.com/o/r.git"]);
    let fake = fake_with_everything();
    fake.reply(
        "repo view",
        &crate::gh::testutil::REPO_JSON
            .replace("\"hasIssuesEnabled\":true", "\"hasIssuesEnabled\":false"),
        0,
    );
    let mut app = App::new(repo.git.clone());
    app.gh.program = fake.path();
    app.detect_gh();
    open_github(&mut app);
    press(&mut app, '.');
    assert!(screen(&mut app, 120, 20).contains("switched off"));
    assert!(!fake.called("issue list"));
    press(&mut app, 'n');
    assert!(flash(&app).contains("switched off"));
}

// ------------------------------------------------------------------------- actions

#[test]
fn runs_show_jobs_logs_and_can_be_rerun_and_cancelled() {
    let mut fx = setup();
    open_github(&mut fx.app);
    press(&mut fx.app, '.');
    press(&mut fx.app, '.');
    assert_eq!(fx.app.github.section, Section::Runs);
    let s = screen(&mut fx.app, 150, 30);
    assert!(
        s.contains("feat: login") && s.contains("chore: bump"),
        "{s}"
    );
    assert!(
        s.contains("Build") && s.contains("Run tests"),
        "jobs and steps:\n{s}"
    );
    assert!(s.contains("Actions ●"), "something is running");

    // the log of the failed steps, scrolled to the end
    press(&mut fx.app, 'v');
    let s = screen(&mut fx.app, 150, 30);
    assert!(s.contains("test login ... FAILED"), "{s}");
    assert!(s.contains("Process completed with exit code 101"));
    key(&mut fx.app, KeyCode::Esc);
    assert!(screen(&mut fx.app, 150, 30).contains("Run tests"));

    press(&mut fx.app, 'R');
    assert!(fx.fake.called("run rerun 55 -R o/r"));
    press(&mut fx.app, 'F');
    assert!(fx.fake.called("run rerun 55 --failed"));

    // only a run that is running can be cancelled
    key(&mut fx.app, KeyCode::Esc); // back to the list
    press(&mut fx.app, 'X');
    assert!(flash(&fx.app).contains("not running"));
    press(&mut fx.app, 'j');
    press(&mut fx.app, 'X');
    assert_eq!(popup_title(&fx.app), "Cancel the run");
    press(&mut fx.app, 'y');
    assert!(fx.fake.called("run cancel 56"));
}

fn many_runs(n: usize) -> String {
    let runs: Vec<String> = (1..=n)
        .rev()
        .map(|i| {
            format!(
                r#"{{"conclusion":"success","createdAt":"2026-12-16T10:43:22Z","databaseId":{i},"displayTitle":"run {i}","event":"push","headBranch":"main","status":"completed","url":"https://github.com/o/r/actions/runs/{i}","workflowName":"CI"}}"#
            )
        })
        .collect();
    format!("[{}]", runs.join(","))
}

#[test]
fn reaching_the_end_of_a_full_list_loads_the_next_page() {
    let mut fx = setup();
    fx.fake.reply("run list", &many_runs(100), 0);
    open_github(&mut fx.app);
    press(&mut fx.app, '.');
    press(&mut fx.app, '.');
    assert_eq!(fx.app.github.runs.list.items.len(), 100);
    assert!(fx.fake.called("run list --json"), "{:?}", fx.fake.calls());
    assert!(fx.fake.called("--limit 100"));
    assert!(
        !fx.fake.called("--limit 200"),
        "the second page waits until it is needed"
    );
    assert!(screen(&mut fx.app, 140, 20).contains("(100+)"));

    // moving around in the middle of the list does not ask for more
    press(&mut fx.app, 'j');
    assert!(!fx.fake.called("--limit 200"));

    // the end: 130 runs exist, so the next page comes back short and that is all there is
    fx.fake.reply("run list", &many_runs(130), 0);
    press(&mut fx.app, 'G');
    assert!(fx.fake.called("--limit 200"), "{:?}", fx.fake.calls());
    assert_eq!(fx.app.github.runs.list.items.len(), 130);
    let s = screen(&mut fx.app, 140, 20);
    assert!(s.contains("(130)"), "the count no longer says 100+:\n{s}");

    // no more pages: the end of the list is the end
    let asked = fx
        .fake
        .calls()
        .iter()
        .filter(|c| c.starts_with("run list"))
        .count();
    press(&mut fx.app, 'G');
    press(&mut fx.app, 'j');
    let now = fx
        .fake
        .calls()
        .iter()
        .filter(|c| c.starts_with("run list"))
        .count();
    assert_eq!(asked, now, "a short page means there is nothing more");
    // the selection was kept on the same entry while the list grew
    assert_eq!(fx.app.github.runs.list.selected, 129);
}

#[test]
fn a_failing_next_page_keeps_the_list_and_does_not_retry_in_a_loop() {
    let mut fx = setup();
    fx.fake.reply("run list", &many_runs(100), 0);
    open_github(&mut fx.app);
    press(&mut fx.app, '.');
    press(&mut fx.app, '.');
    fx.fake.reply("run list", "HTTP 504: Gateway Timeout\n", 1);
    press(&mut fx.app, 'G');
    let lists = |fx: &Fx| {
        fx.fake
            .calls()
            .iter()
            .filter(|c| c.starts_with("run list"))
            .count()
    };
    let asked = lists(&fx);
    assert_eq!(
        fx.app.github.runs.list.items.len(),
        100,
        "what we had stays"
    );
    let s = screen(&mut fx.app, 140, 20);
    assert!(s.contains("refresh failed"), "{s}");
    for _ in 0..5 {
        fx.app.tick();
        press(&mut fx.app, 'j');
        press(&mut fx.app, 'G');
    }
    assert_eq!(lists(&fx), asked, "no hammering of a failing GitHub");

    // r tries again, and the next page arrives
    fx.fake.reply("run list", &many_runs(120), 0);
    press(&mut fx.app, 'r');
    assert_eq!(fx.app.github.runs.list.items.len(), 120);
}

#[test]
fn changing_the_filter_starts_again_from_the_first_page() {
    let mut fx = setup();
    fx.fake.reply("run list", &many_runs(100), 0);
    open_github(&mut fx.app);
    press(&mut fx.app, '.');
    press(&mut fx.app, '.');
    fx.fake.reply("run list", &many_runs(150), 0);
    press(&mut fx.app, 'G');
    assert_eq!(fx.app.github.runs.query.more, 1);
    press(&mut fx.app, 's');
    assert_eq!(fx.app.github.runs.query.more, 0);
    let last_list = fx
        .fake
        .calls()
        .into_iter()
        .rfind(|c| c.starts_with("run list"))
        .unwrap();
    assert!(last_list.contains("--limit 100"), "{last_list}");
}

#[test]
fn pull_requests_and_issues_page_too() {
    let mut fx = setup();
    let prs: Vec<String> = (1..=100)
        .rev()
        .map(|i| {
            format!(
                r#"{{"number":{i},"title":"pr {i}","state":"OPEN","isDraft":false,"author":{{"login":"a"}},"headRefName":"b{i}","baseRefName":"main","updatedAt":"2026-12-16T10:00:00Z","reviewDecision":"","labels":[],"statusCheckRollup":[],"url":"u","mergeable":"MERGEABLE"}}"#
            )
        })
        .collect();
    fx.fake.reply("pr list", &format!("[{}]", prs.join(",")), 0);
    open_github(&mut fx.app);
    assert_eq!(fx.app.github.pulls.list.items.len(), 100);
    let s = screen(&mut fx.app, 140, 20);
    assert!(
        s.contains("7 GitHub (100+)"),
        "the tab says there may be more:\n{s}"
    );
    assert!(s.contains("Pull requests (100+)"));
    press(&mut fx.app, 'G');
    assert!(fx.fake.called("pr list --json"), "{:?}", fx.fake.calls());
    assert!(fx.fake.called("--limit 200"), "{:?}", fx.fake.calls());
    // the same hundred came back (the canned answer): that is a full page again, no loop
    assert_eq!(fx.app.github.pulls.query.more, 1);
    assert_eq!(fx.app.github.pulls.list.items.len(), 100);
}

#[test]
fn a_long_log_opens_at_its_end() {
    let mut fx = setup();
    let long: String = (1..=200)
        .map(|i| format!("Build\tRun tests\t2026-12-16T10:43:27.0000000Z line number {i}\n"))
        .collect();
    fx.fake.reply("run view 55 --log-failed", &long, 0);
    open_github(&mut fx.app);
    press(&mut fx.app, '.');
    press(&mut fx.app, '.');
    screen(&mut fx.app, 120, 20);
    press(&mut fx.app, 'v');
    let s = screen(&mut fx.app, 120, 20);
    assert!(s.contains("line number 200"), "{s}");
    assert!(!s.contains("line number 1 "), "{s}");
    // scrolling up and then G gets back
    press(&mut fx.app, 'g');
    assert!(screen(&mut fx.app, 120, 20).contains("line number 1"));
    press(&mut fx.app, 'G');
    assert!(screen(&mut fx.app, 120, 20).contains("line number 200"));
}

#[test]
fn the_jobs_and_steps_of_a_run_are_drawn_as_a_graph() {
    let mut fx = setup();
    // the shape of a release workflow: one job, two in parallel, then one that waits for both
    let job = |name: &str, from: &str, to: &str, steps: &str| {
        format!(
            r#"{{"name":"{name}","status":"completed","conclusion":"success","startedAt":"{from}","completedAt":"{to}","steps":[{steps}]}}"#
        )
    };
    let step = |name: &str, from: &str, to: &str| {
        format!(
            r#"{{"name":"{name}","status":"completed","conclusion":"success","startedAt":"{from}","completedAt":"{to}"}}"#
        )
    };
    let day = "2026-12-16T10";
    let detail = format!(
        r#"{{"jobs":[{},{},{},{}]}}"#,
        job(
            "Read version",
            &format!("{day}:00:00Z"),
            &format!("{day}:00:05Z"),
            &step(
                "Set up job",
                &format!("{day}:00:00Z"),
                &format!("{day}:00:02Z")
            )
        ),
        job(
            "Build windows",
            &format!("{day}:00:09Z"),
            &format!("{day}:01:02Z"),
            &step(
                "Compile",
                &format!("{day}:00:10Z"),
                &format!("{day}:01:00Z")
            )
        ),
        job(
            "Build linux",
            &format!("{day}:00:09Z"),
            &format!("{day}:00:55Z"),
            &step(
                "Compile",
                &format!("{day}:00:10Z"),
                &format!("{day}:00:50Z")
            )
        ),
        job(
            "Publish release",
            &format!("{day}:01:05Z"),
            &format!("{day}:01:20Z"),
            &step("Upload", &format!("{day}:01:06Z"), &format!("{day}:01:19Z"))
        ),
    );
    fx.fake.reply("run view 55 --json", &detail, 0);
    open_github(&mut fx.app);
    press(&mut fx.app, '.');
    press(&mut fx.app, '.');
    let s = screen(&mut fx.app, 150, 40);
    assert!(s.contains("Jobs (4)"), "{s}");
    for name in [
        "Read version",
        "Build windows",
        "Build linux",
        "Publish release",
        "Set up job",
        "Compile",
        "Upload",
    ] {
        assert!(s.contains(name), "{name} is shown:\n{s}");
    }
    assert!(s.contains("◉"), "jobs are big dots:\n{s}");
    assert!(
        s.contains("╮") && s.contains("╯"),
        "the fork and the join are drawn:\n{s}"
    );
    assert!(s.contains("Compile  50s"), "how long a step took:\n{s}");
    assert!(s.contains("✓ · 53s"), "and a whole job:\n{s}");
    assert!(s.contains("worked out from the start and finish times"));
    // a run without times (all the other tests) has no hand-overs, so no such note
    fx.fake.reply("run view 55 --json", RUN_DETAIL, 0);
    press(&mut fx.app, 'r');
    let s = screen(&mut fx.app, 150, 40);
    assert!(
        s.contains("Run tests") && !s.contains("worked out from"),
        "{s}"
    );
}

#[test]
fn a_wide_matrix_is_a_graph_at_any_width_and_adapts_when_the_terminal_is_resized() {
    let mut fx = setup();
    let day = "2026-12-16T10";
    let job = |name: &str, from: &str, to: &str| {
        format!(
            r#"{{"name":"{name}","status":"completed","conclusion":"success","startedAt":"{day}:{from}Z","completedAt":"{day}:{to}Z","steps":[{{"name":"Compile","status":"completed","conclusion":"success","startedAt":"{day}:{from}Z","completedAt":"{day}:{to}Z"}}]}}"#
        )
    };
    let mut jobs = vec![job("setup", "00:00", "00:05")];
    jobs.extend((0..12).map(|i| job(&format!("matrix {i}"), "00:09", "00:40")));
    jobs.push(job("finish", "00:45", "00:50"));
    fx.fake.reply(
        "run view 55 --json",
        &format!(r#"{{"jobs":[{}]}}"#, jobs.join(",")),
        0,
    );
    open_github(&mut fx.app);
    press(&mut fx.app, '.');
    press(&mut fx.app, '.');

    // wide: room for every fork, so they are all drawn
    let wide = screen(&mut fx.app, 170, 60);
    assert!(wide.contains("Jobs (14)"), "{wide}");
    assert!(wide.contains("matrix 11") && wide.contains("finish"));
    assert!(wide.contains('╮') && wide.contains('╯'), "{wide}");
    assert!(!wide.contains("not drawn"), "{wide}");

    // narrow: the same graph, with the widest hand-overs left out and a note about it
    let narrow = screen(&mut fx.app, 70, 80);
    assert!(narrow.contains("Jobs (14)"), "{narrow}");
    for i in 0..12 {
        assert!(
            narrow.contains(&format!("matrix {i}")),
            "matrix {i} is there:\n{narrow}"
        );
    }
    assert!(
        narrow.contains("◉") && narrow.contains("Compile"),
        "{narrow}"
    );
    assert!(narrow.contains("not drawn"), "{narrow}");
    assert!(!narrow.contains("Jobs (14) ✓"), "it is not the plain list");

    // and back again: drawn for the room there is now
    let again = screen(&mut fx.app, 170, 60);
    assert!(
        !again.contains("not drawn") && again.contains('╯'),
        "{again}"
    );
}

#[test]
fn a_workflow_can_be_started_on_the_current_branch() {
    let mut fx = setup();
    open_github(&mut fx.app);
    press(&mut fx.app, '.');
    press(&mut fx.app, '.');
    press(&mut fx.app, 'W');
    assert_eq!(popup_title(&fx.app), "Run a workflow on 'main'");
    press(&mut fx.app, '1');
    assert!(fx.fake.called("workflow run 9 --ref main -R o/r"));
}

#[test]
fn the_run_filters_use_gh_s_own_flags() {
    let mut fx = setup();
    open_github(&mut fx.app);
    press(&mut fx.app, '.');
    press(&mut fx.app, '.');
    press(&mut fx.app, 's');
    assert!(fx.fake.called("run list --json"));
    assert!(fx.fake.called("--status failure"));
    press(&mut fx.app, 'a');
    assert!(fx.fake.called("--branch main"), "{:?}", fx.fake.calls());
}

// ------------------------------------------------------------------ mouse and keys

#[test]
fn the_section_chips_and_rows_can_be_clicked() {
    let mut fx = setup();
    open_github(&mut fx.app);
    screen(&mut fx.app, 150, 30);
    click(&mut fx.app, Hit::Section(1));
    assert_eq!(fx.app.github.section, Section::Issues);
    screen(&mut fx.app, 150, 30);
    click(&mut fx.app, Hit::Section(0));
    assert_eq!(fx.app.github.section, Section::Pulls);

    screen(&mut fx.app, 150, 30);
    click(&mut fx.app, Hit::Row(Pane::GhList, 1));
    assert_eq!(fx.app.github.pulls.list.selected, 1);
    assert!(screen(&mut fx.app, 150, 30).contains("DRAFT"));

    // a click in the right pane gives it the keyboard
    click(&mut fx.app, Hit::Area(Pane::GhText));
    assert_eq!(fx.app.github.pulls.focus, pulls::Focus::Detail);
    click(&mut fx.app, Hit::Area(Pane::GhList));
    assert_eq!(fx.app.github.pulls.focus, pulls::Focus::List);
}

#[test]
fn a_double_click_opens_the_pull_request() {
    let mut fx = setup();
    open_github(&mut fx.app);
    screen(&mut fx.app, 150, 30);
    click(&mut fx.app, Hit::Row(Pane::GhList, 0));
    click(&mut fx.app, Hit::Row(Pane::GhList, 0));
    assert_eq!(fx.app.github.pulls.focus, pulls::Focus::Detail);
}

#[test]
fn global_keys_keep_working_inside_the_github_tab() {
    let mut fx = setup();
    open_github(&mut fx.app);
    // b opens the branch switcher, 1 goes to Changes, ? opens help: none are swallowed
    press(&mut fx.app, 'b');
    assert!(matches!(fx.app.popup, Some(Popup::Switcher(_))));
    key(&mut fx.app, KeyCode::Esc);
    press(&mut fx.app, '?');
    assert!(matches!(fx.app.popup, Some(Popup::Help(_))));
    key(&mut fx.app, KeyCode::Esc);
    press(&mut fx.app, '1');
    assert_eq!(fx.app.tab, Tab::Changes);
}

#[test]
fn git_tabs_do_not_start_gh_requests() {
    let mut fx = setup();
    let before = fx.fake.calls().len();
    for t in [Tab::History, Tab::Branches, Tab::Stashes, Tab::Settings] {
        fx.app.set_tab(t);
        fx.app.tick();
    }
    assert_eq!(
        fx.fake.calls().len(),
        before,
        "only the GitHub tab talks to GitHub"
    );
}

#[test]
fn every_section_and_focus_renders_at_any_size() {
    let mut fx = setup();
    open_github(&mut fx.app);
    for section in Section::ALL {
        set_section(&mut fx.app, section);
        for focus in 0..2 {
            if focus == 1 {
                key(&mut fx.app, KeyCode::Enter);
            }
            for (w, h) in [(1, 1), (20, 6), (40, 10), (80, 12), (150, 40)] {
                screen(&mut fx.app, w, h);
            }
        }
        key(&mut fx.app, KeyCode::Esc);
    }
    // the diff view too
    set_section(&mut fx.app, Section::Pulls);
    press(&mut fx.app, 'd');
    for (w, h) in [(1, 1), (30, 8), (150, 40)] {
        screen(&mut fx.app, w, h);
    }
}

// -------------------------------------------------------------- background threads

#[test]
fn with_background_threads_the_screen_never_waits_for_gh() {
    let mut fx = setup();
    fx.app.jobs.enabled = true;
    press(&mut fx.app, '7');
    // nothing is there yet: the list says so instead of blocking
    assert!(screen(&mut fx.app, 120, 20).contains("Loading"));
    let start = Instant::now();
    while fx.app.github.pulls.list.items.is_empty() || fx.app.github.pulls.detail.is_none() {
        fx.app.tick();
        thread::sleep(Duration::from_millis(10));
        assert!(start.elapsed() < Duration::from_secs(20), "timed out");
    }
    let s = screen(&mut fx.app, 150, 30);
    assert!(
        s.contains("Add login form") && s.contains("Looks good to me"),
        "{s}"
    );
}

#[test]
fn a_gh_action_runs_in_the_background_without_pausing_input() {
    let mut fx = setup();
    fx.app.jobs.enabled = true;
    press(&mut fx.app, '7');
    let start = Instant::now();
    while fx.app.github.pulls.list.items.is_empty() {
        fx.app.tick();
        thread::sleep(Duration::from_millis(10));
        assert!(start.elapsed() < Duration::from_secs(20), "timed out");
    }
    fx.fake.reply("pr comment", "", 0);
    press(&mut fx.app, 'C');
    type_text(&mut fx.app, "hi");
    ctrl_s(&mut fx.app);
    let task = fx
        .app
        .task
        .as_ref()
        .expect("the comment is posted in the background");
    assert!(!task.blocking, "commenting does not change the work tree");
    assert!(!fx.app.input_blocked());
    while fx.app.task.is_some() {
        fx.app.tick();
        thread::sleep(Duration::from_millis(10));
        assert!(start.elapsed() < Duration::from_secs(20), "timed out");
    }
    assert!(fx.fake.called("pr comment 7"));
}

// ------------------------------------------------------------------- the real thing

/// The tab against the real `gh` and GitHub, on the repository this is run from.
/// `cargo test real_github_tab -- --ignored --nocapture`
#[test]
#[ignore = "needs gh, a login, the network and a GitHub remote"]
fn real_github_tab_dump() {
    let git = crate::git::Git::discover(&std::env::current_dir().unwrap()).unwrap();
    let mut app = App::new(git);
    app.jobs.enabled = true;
    app.detect_gh();
    let start = Instant::now();
    let wait = |app: &mut App, done: &dyn Fn(&App) -> bool| {
        while !done(app) {
            app.tick();
            thread::sleep(Duration::from_millis(20));
            assert!(start.elapsed() < Duration::from_secs(60), "timed out");
        }
    };
    wait(&mut app, &|a| a.gh.avail != Availability::Unknown);
    println!("availability: {:?}", app.gh.avail);
    assert!(app.github_ready());
    press(&mut app, '7');
    wait(&mut app, &|a| a.github.pulls.list.loaded.is_some());
    println!("{}\n", screen(&mut app, 140, 22));
    press(&mut app, '.');
    wait(&mut app, &|a| a.github.issues.list.loaded.is_some());
    println!("{}\n", screen(&mut app, 140, 22));
    press(&mut app, '.');
    wait(&mut app, &|a| a.github.runs.detail.is_some());
    println!("{}\n", screen(&mut app, 140, 64));
    press(&mut app, 'v');
    let until = Instant::now() + Duration::from_secs(8);
    while Instant::now() < until {
        app.tick();
        thread::sleep(Duration::from_millis(20));
    }
    println!("{}\n", screen(&mut app, 140, 30));
    ctrl_r(&mut app);
    println!("after Ctrl+R: {}", flash(&app));
    wait(&mut app, &|a| !a.github.refreshing);
    println!("when done:    {}", flash(&app));
    println!("{}\n", screen(&mut app, 140, 12));
    app.set_tab(Tab::Settings);
    press(&mut app, 'G');
    press(&mut app, 'k');
    println!("{}\n", screen(&mut app, 140, 44));
}
