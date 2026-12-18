# cGit

A terminal Git client in the spirit of GitHub Desktop and Sourcetree, built with
[Ratatui](https://ratatui.rs). Point it at any repository and get a tree-style history,
a fuzzy branch switcher, a diff viewer with hunk staging, stash management and an
interactive conflict resolver, all from the keyboard. With the [GitHub CLI](https://cli.github.com)
installed it also grows a GitHub tab: pull requests, issues and Actions runs.

```sh
cargo run --release -- /path/to/any/repo    # or just: cargo run --release   (current directory)
cargo install --path .                      # installs the `cGit` binary
```

Requires `git` on your `PATH`. The GitHub tab additionally needs [`gh`](https://cli.github.com)
(logged in with `gh auth login`) and a repository with a GitHub remote; without them it is simply
not there and nothing else changes. Press `?` inside the app for the key reference.

## Install and update

| How | Install | Update |
|---|---|---|
| **Release download** (Linux and Windows, x86_64) | unpack the archive from the [Releases](https://github.com/arklnd/cGit/releases) page anywhere on your `PATH` | `cGit --update` |
| **cargo** | `cargo binstall cGit` (downloads the release build) or `cargo install cGit` (compiles it) | run the same command again, or `cargo install-update cGit` (the cargo-update tool) |

cGit looks for a newer release by itself, in the background, at most once a day. A note appears in
the status bar and a `↑ 0.0.6` marker stays in the header until you update; nothing is downloaded
or changed until you ask.

```sh
cGit --check-update                    # is there a newer version? changes nothing
cGit --update                          # replace this copy with the newest release
cGit --update --channel pre-release    # also consider the builds made for every push
```

* `--update` checks the download against the release's `SHA256SUMS.txt`, starts the new program
  once to make sure it really is the expected version, and only then replaces the old one (on
  Windows the running `.exe` is moved aside and removed when it exits). If anything fails the old
  copy is left as it was.
* It refuses to replace a copy that cargo, Homebrew, npm, Scoop, WinGet or a system package manager
  put there, and tells you what to run instead; `CGIT_INSTALL_SOURCE=standalone|cargo|<name>`
  overrides how that is worked out.
* **Stable** (the default) means the releases made when the version in `Cargo.toml` changes;
  **pre-release** also includes the builds made for every other push to master, versioned as
  pre-releases of the next number (`0.0.7-pre.20` after `0.0.6`). Those go to crates.io as well,
  where cargo never picks them by itself: `cargo install cGit` stays on the last full release, and
  a pre-release has to be asked for by its version (`cargo install cGit --version 0.0.7-pre.20`
  or `cargo binstall cGit@0.0.7-pre.20`), which is what cGit tells a cargo-installed copy. Choose in
  *Settings → Updates* (`update_channel` in `settings.conf`) or per run with `--channel`.
  Switching the channel there asks GitHub again instead of using the list kept from the last
  check (which can be a day old, and pre-releases come with every push). `cGit --update` itself
  uses the saved channel, so what cGit prints for a pre-release is
  `cGit --update --channel pre-release`, and `--check-update` on stable mentions a newer
  pre-release when there is one. (Windows builds up to 0.0.7 could not save settings at all, so
  for them `--channel pre-release` is the way to opt in.)
* **Opting out:** *Settings → Updates → Check for updates* (`update_check = false`), or
  `CGIT_NO_UPDATE_CHECK=1`; the automatic check is also skipped when `CI` is set. All it sends is an
  ordinary HTTPS request for the list of releases of `arklnd/cGit` on GitHub, with a
  `cGit/<version>` user agent. Proxies are taken from `HTTPS_PROXY` / `ALL_PROXY` / `NO_PROXY`. A
  build made with `--no-default-features` contains no network code at all.

## Features

| Tab | What it does |
|---|---|
| **1 Changes** | Staged / unstaged / conflicted files with a live diff. Stage or unstage files, **single hunks, or everything at once**; discard, stash, commit (with amend), open a file in `$VISUAL`/`$EDITOR` (from a diff: at the selected hunk). Refreshes by itself when files change on disk. |
| **2 History** | Commit graph drawn with rounded box characters (`●` commit, `○` merge, `◉` HEAD, `│ ╭ ╮ ╰ ╯ ├ ┤ ┬ ┴ ┼ ─` for lanes, forks, merges and crossings), one row per commit, one color per branch, plus branch/tag/remote badges. Commit details, per-file diffs with `+/−` counts, zoom mode, search (subject, author, ref name or commit hash, short or full, one or several separated by spaces or commas, even for commits that are not paged in yet; `n` `N` step through the matches), all-branches vs current-branch scope, older commits are paged in on demand, and details load in the background so scrolling stays smooth. Checkout, branch here, tag, cherry-pick, revert, reset (soft/mixed/hard), copy hash. |
| **3 Branches** | Local, remote and tag lists with ahead/behind, what is unique to each side, switch, create, rename, delete (local, remote, tag), merge (ff / no-ff / squash), rebase, copy hash. |
| **4 Stashes** | List, preview the diff, new stash (includes untracked files), apply, pop, drop, branch from stash. |
| **6 Settings** | **Git identity**: view and edit `user.name` / `user.email` for *this repository* and *globally*, see which one wins, remove a value. **Diff options**: unified or **side-by-side** layout, four independent **side-by-side** switches (**align lines**, so matching lines share a row even when a block was re-indented; **hatched gaps** where a side has no line; **word highlights** inside changed lines, worked out like VS Code does; **`+`/`-` markers** next to the line numbers: all off is the classic look, all on is the way VS Code shows a diff), **fold unchanged areas or show the whole file**, ignore whitespace, context lines, tab width and the **syntax colour theme** with a live preview (all global: they apply to every diff in every tab). **Interface**: turn mouse support on or off. **Updates**: whether a newer cGit exists (Enter checks again), switch the daily check off, choose stable or pre-release builds. **Remotes**: list, add, change URL, rename, remove, and fetch a single remote. **GitHub**: what `gh` can do here (not installed, not logged in, no GitHub remote, or ready as which user), `Enter` logs in, and a switch for the whole integration. |
| **5 Conflicts** | Resolve each hunk with *current / incoming / both / neither*, undo, save and stage; take a whole side; keep/remove files for delete conflicts; continue, abort or skip the running merge, rebase, cherry-pick or revert. Conflicts found after any operation take you here automatically. |
| **7 GitHub** | Only shown when `gh` is installed, logged in and the repository has a GitHub remote. Three sections, switched with `,` `.` or by clicking: **Pull requests** (list with checks and review state, overview with description, comments, reviews, checks and files, the diff in cGit's own diff viewer; check out, **create one (the branch is pushed first)**, merge with the method you pick, approve / request changes / comment, edit title, description, labels and reviewers, close, reopen, draft ⇄ ready, update branch), **Issues** (list, description and comments; new, comment, close, reopen, edit, **create and check out a branch for the issue**) and **Actions** (workflow runs; their jobs and steps drawn as a **graph** with the same lanes and dots as History: a lane per job, a dot per step with how long it took, forks and joins where jobs wait for one another; the log of what failed, re-run, re-run failed jobs, cancel, start a workflow). Everything can also be opened in the browser or copied as a link. |
| **Branch switcher** (`b`) | Fuzzy-searchable popup with match highlighting, All/Local/Remote/Tags filters, ahead/behind and last-commit preview. Remote branches become tracking branches, and typing an unknown name offers *Create branch*. |

Also: fetch / pull / push in the background with a spinner (`f` `p` `P`, push sets the upstream
for new branches), open another repository (`O`), and helpful recoveries instead of raw git errors:

* switching with local changes in the way → offer to stash and switch
* deleting an unmerged branch → offer force delete
* pull on diverged branches → choose merge / rebase / fast-forward only
* push rejected after a rewrite → offer `--force-with-lease`
* a failing commit hook keeps your message for the next attempt

## Mouse and scrollbars

Everything can be used with the mouse as well as the keyboard (turn it off under *Settings →
Interface* if you prefer selecting text with the terminal; Shift+drag selects while it is on).

| | |
|---|---|
| **click** | select a row · switch tab · focus a pane · pick the hunk under the pointer in a diff |
| **double-click** | stage/unstage a file · zoom a commit · switch to a branch · open a conflicted file · edit a setting |
| **wheel** | scroll the list or diff under the pointer without moving the selection (Shift+wheel or Alt+wheel scrolls diffs sideways) |
| **scrollbar** | every list, diff, conflict document and long popup has one on its right edge: click to jump, drag to scroll. A diff with lines wider than the pane gets a second one on its bottom edge for scrolling sideways (with the keyboard: `←` `→` while the diff is focused) |
| **border between panes** | drag it to resize (the list and the diff, the history graph and the commit, the file list and its diff); double-click it to reset that pane |
| **diff header** | click `w unified` / `z folded` to change the global diff options (the same as pressing `w` / `z`) |
| **popups** | click an item in the branch switcher or a menu; click outside a list popup to dismiss it |

## Keys at a glance

Global: `1`-`7` / `H` `L` switch tab · `b` branch switcher · `f` fetch · `p` pull · `P` push ·
`w` unified ⇄ side-by-side diff · `z` fold unchanged lines ⇄ whole file ·
`<` `>` narrower / wider left pane · `[` `]` shorter / taller file list in History · `=` reset pane sizes · `r` refresh · `O` open repo · `?` help · `q` quit

| Changes | | History | |
|---|---|---|---|
| `j` `k` | select file | `j` `k` `g` `G` | move |
| `Space` | stage / unstage | `Tab` | graph → files → diff |
| `a` / `u` | stage all / unstage all files (in the diff: this whole file) | `Enter` | zoom detail panel |
| `Enter` | focus diff (`n` `N` hunk, `Space` stage hunk, `d` discard hunk, `e` edit at the hunk) | `/` `n` `N` | search / next / previous |
| `c` / `A` | commit / amend (`c` offers to stage everything if nothing is staged; `Ctrl+S` commits) | `a` | all branches ⇄ current |
| `d` / `D` | discard file / everything | `c` `B` `t` | checkout / new branch / tag |
| `s` | stash | `C` `v` `R` | cherry-pick / revert / reset |
| `e` | open in editor (in the diff: at the hunk) | `y` `Y` | copy the full hash / the parent's hash (OSC 52), in any pane |

| Branches | | Stashes | | Conflicts | |
|---|---|---|---|---|---|
| `Enter` | switch | `n` | new | `Enter` | open document |
| `n` | new from selection | `a` | apply | `o` `t` `b` `x` | current / incoming / both / neither |
| `d` | delete | `Enter` | pop | `u` | undo hunk |
| `m` / `R` | merge / rebase | `d` | drop | `s` | save and stage |
| `e` | rename | `B` | branch from stash | `O` `T` | take whole side |
| `/` | filter | | | `C` `A` `S` | continue / abort / skip |
| `y` | copy hash (OSC 52) | | | | |

In the History and Branches details you can also click the commit hash, or the `y copy hash` chip on the top border of the pane, to copy the full hash. In the History details each hash on the `Parents` line copies that parent's full hash when clicked; `Y` does the same from the keyboard (a merge commit asks which parent).

### Editing from a diff

In every diff viewer (Changes, History, Stashes and the diff of a pull request) `e` opens the file of
the selected hunk in `$VISUAL` / `$EDITOR` (`vim` when neither is set, or `vi` when vim is not
installed) with the cursor on the first changed line of that hunk. Pick the hunk with `n` `N`, by
scrolling, or by clicking it. When the editor exits, cGit refreshes.

* The line is passed the way the editor expects it: `+N` for vim, nvim, vi, nano, emacs, micro and
  kak, `-g file:N` for VS Code (`code`, `codium`, `cursor`), `file:N` for `hx`, `subl` and `zed`. Any
  other editor just opens the file. Extra arguments in `$VISUAL` (`vim -p`) are kept.
* The file is always the copy in your work tree. In *Changes* that is the file you are looking at; in
  History, Stashes and pull requests the diff is of something older, so the line can be off if the
  file has changed since, and a file that is not in the work tree (deleted, renamed, or only part of
  that commit) is reported in the status bar instead of opening an empty buffer.
* In the pull request diff `e` opens the file; editing the pull request itself (title, labels, …) is
  `e` on the list or the overview (`Tab` flips between overview and diff).

### Settings keys

| | |
|---|---|
| `j` `k` | move between settings |
| `Enter` | edit an identity value · toggle/cycle a diff option · fetch the selected remote |
| `h` `l` | previous / next choice for context lines, tab width and syntax theme |
| `e` | edit an identity value or a remote's URL |
| `x` | remove an identity value from that scope |
| `a` `R` `d` | add / rename / remove a remote |

### GitHub keys

| | |
|---|---|
| `,` `.` | previous / next section (pull requests, issues, actions) |
| `j` `k` `g` `G` | move · `Enter` `Tab` `l` focus the right pane · `Esc` `h` back |
| `s` `a` `/` | state filter · scope filter (everyone / mine / review requested …) · search |
| `Ctrl+R` `F5` | refresh pull requests, issues and actions at once (`r` does that too, and refreshes git as well) |
| `o` `y` | open in the browser · copy the link |
| **Pull requests** | `c` check out · `n` new (fill from the commits, as a draft, write title and description, or the browser) · `m` merge (asks how, then confirms) · `v` review · `C` comment · `e` edit · `x` close / reopen · `R` ready ⇄ draft · `u` update branch · `d` diff (`Tab` flips diff ⇄ overview, `n` `N` hunk, `e` open the file at the hunk) |
| **Issues** | `n` new · `C` comment · `x` close / reopen · `B` branch for the issue · `e` edit |
| **Actions** | `v` log · `R` re-run · `F` re-run failed jobs · `X` cancel · `W` start a workflow on this branch |

Lists load 100 entries at a time: a title like `Workflow runs (100+)` means there may be more, and
moving to the end of the list (or scrolling there) loads the next 100, up to 1000. Narrow it with
`s` `a` `/` beyond that. A page that fails to load leaves what you have in place; `r` tries again.

Text you write (comments, descriptions) opens in a multi-line box: `Enter` is a new line, `Ctrl+S`
or `Alt+Enter` sends it.

If a commit fails because git doesn't know who you are, cGit offers to jump straight to the
identity settings and keeps your commit message for when you are back.

## Design notes

* **The VS Code style is VS Code's algorithm, not a look-alike.** The side-by-side switches
  *Align lines* and *Word highlights* run a port (`src/vsdiff.rs`) of the diff VS Code's diff
  editor uses: a line diff, a character diff of every changed stretch, and the heuristics that
  turn character changes into whole words (a changed letter marks its word, short unchanged
  gaps between changes are bridged, changes slide to word boundaries), then the editor's rule for
  which old line shares a row with which new line. Words that only moved or were re-indented are
  not marked, exactly as there. To keep the port honest, `src/vsdiff_cases.rs` records what VS
  Code's own implementation (the `monaco-editor` package) answered for a few hundred texts; the
  tests require the same changes, to the column, and the same rows.
* **The commit graph is computed, not scraped.** `git log --graph` prints ASCII art that can
  only be mapped character by character (jagged `╱╲`, plus extra connector rows). cGit asks git
  for the commits in topological order and lays out the lanes itself (`src/graph.rs`: each open
  branch is a lane waiting for its next commit; merges bend into their node; extra parents
  open or join lanes). For every row the layout says which lanes run through, which end in the
  node and which new lines leave it, so every bend happens inside the commit's own row.
  `src/graphview.rs` turns that into rounded box characters: each cell records which of its
  four sides a line touches and a small table picks the glyph, so corners, T-junctions and
  crossings all come from one rule. The layout is tested by checking that every parent edge is
  connected across hundreds of random histories, and the glyphs by exact pictures.
* **Long operations show what they are doing.** Switching branches, merging, rebasing,
  stashing, committing and the rest run on a worker thread, together with the refresh that
  follows. The header and status bar show a spinner, the current step (`Switching to
  'feature/x'…`, then `Refreshing…`) and the elapsed time; after a quarter of a second a box in
  the middle explains why it is slow. Local operations pause input (a checkout is changing your
  files, so `q` will not abandon it; `Ctrl+C` always works). Fetch, pull and push do not: you can
  keep browsing while they run. Quick commands never flash the box.

* **Scrolling through history stays fast.** The log row already tells cGit the hash, author, date
  and subject, so that is shown at once. The message body, file list and diff are fetched on a
  background thread, but only after the selection has rested for 70 ms, so holding `j` starts no
  git processes at all. Loaded commits are cached (revisiting is instant), stale results are
  discarded, the next page of history is requested in the background, and only the rows that are
  on screen are built on each frame. On a 3,000-commit test repository holding `j` went from
  9.4 ms to 3.0 ms per step (the remainder is the redraw); on slower systems, where starting a
  process is expensive, the difference is larger.
* **Diff options are global, with shortcuts where you need them.** Layout and fold/full are one
  setting each, stored once and used by every diff in every tab. The chips in each diff header and
  the `w` / `z` keys are just shortcuts to those same settings.

* **Panes are resizable, and sizes are remembered.** Every tab with two panes next to each other
  has a border you can drag, and History also has one between the file list and the diff. Each
  frame a view registers its dividers (`src/panes.rs`: where the seam is, how big the first pane
  is, how far it may go), so the mouse and the keys (`<` `>` `[` `]` `=`) work from that and never
  need to know a tab's layout. Sizes are stored per tab as a share of the width or height
  (`split_changes = 36.5` in `settings.conf`, only for the ones you changed), so they scale with
  the terminal and the built-in sizes stay in force until you touch one. The panes never get
  narrower than 14 columns, and the one next to them keeps at least 20 (the diff below the file
  list keeps 4 rows). The seam covers both border columns, but a scrollbar that sits on it keeps its
  clicks. A double-click resets one border; two quick drags in a row do not count as one. The
  Settings tab shows whether any size is custom and resets them all.

* **Syntax colours come from real grammars.** Code in diffs is coloured with `syntect` using the
  grammars and themes that `bat` ships (via `two-face`, pure Rust, no C dependency), so TypeScript,
  TOML, Dockerfile, YAML and the rest work; the language comes from the file name, unknown files
  stay plain. A diff only shows fragments of a file, so every hunk gets two fresh highlighters, one
  fed the old side (context and removed lines) and one the new side (context and added lines):
  a `/* ... */` that opens in a removed line does not colour the added lines, and context shows
  the new side. In whole-file mode (`z`) the file is one hunk, so the colouring is exact.
  Highlighting never blocks the UI: it runs on a background thread per diff (the first screenful
  is coloured first on long diffs), is cancelled when you move on, is cached per diff and
  stops after two seconds on huge diffs, leaving the rest plain. The changed lines keep their
  green and red tint behind the colours. Pick a theme (or `off`) in Settings; `syntax_theme` in
  `settings.conf`.

* **Side-by-side diffs** pair each run of removed lines with the lines that replace them; extra
  lines leave the other side blank. They apply to the Changes, History and Stashes tabs, fall
  back to unified under 70 columns, and are never used for conflicted (combined) diffs.
* **Identity and remotes are plain `git config` / `git remote` calls**, so nothing is stored
  outside git. Display options live in their own small file:
  `$CGIT_CONFIG`, else `$XDG_CONFIG_HOME/cgit/settings.conf`, else `~/.config/cgit/settings.conf`;
  on Windows, where there is normally no `HOME`, `%APPDATA%\cgit\settings.conf` (a
  `~/.config/cgit/settings.conf` that already exists there, for example with Git Bash, is kept in
  use). The file survives updates: `cGit --update` only replaces the program.
* **Stage all / unstage all are conflict-safe.** They act on an explicit list of files rather than
  running `git add -A` / `git reset`. `git add -A` would mark conflicted files as resolved with the
  conflict markers still inside, and a plain `git reset` during a merge throws the merge state
  away. Conflicted files are left alone (and the message says so), staged renames are unstaged
  as a whole, and thousands of files, odd names like `a[1]*.txt` and repositories without a first
  commit all work.
* **Fold or whole file (`z`).** Folded (the default) shows each change with a few lines of
  context and a marker such as `⋯ 18 unchanged lines hidden` where lines were left out. *Show
  all* asks git for the entire file with the changes marked. Because git then returns one giant
  hunk, cGit splits it back into change blocks using the same rules git uses (verified against
  git's own output in the tests), so `n` / `N` and hunk staging keep working. Output is cut off
  at 40,000 lines; hunk operations are refused on a cut-off diff.
* While *Ignore whitespace* is on, staging or discarding single hunks is disabled, because a hunk
  produced with `-w` would not apply cleanly to the file.

* **Updating is the one thing cGit does over the network by itself.** Everything else goes
  through `git` and `gh`, so your credentials, proxies and configuration apply. Updating needs an
  HTTP client of its own: `git` cannot download a release file and `gh` is optional. It is confined
  to `src/update/` and to the `self-update` cargo feature (on by default). TLS is `rustls` with
  bundled root certificates and the `ring` provider, so there is no OpenSSL to find at run time
  (`ring` compiles a little C and assembly, so building needs a C compiler). The list of releases
  is cached next to `settings.conf` (`update-check.json`, or in your cache folder when there is no
  config folder), so most starts need no network at all.
  **Versions of pre-releases:** a push that does not change the version in `Cargo.toml` is a
  pre-release of the *next* version: after `v0.0.6` the next push is `v0.0.7-pre.N` (N is the
  workflow's run number). That sorts above `v0.0.6` and below `v0.0.7`, so plain version order is
  right, for the GitHub releases and for crates.io alike: `0.0.6 < 0.0.7-pre.20 < 0.0.7`. (Naming it `0.0.6-pre.N` would put newer code *below* the
  release it follows, and a comparison would call that release an update.)
  Tags made before this scheme (`v0.0.6-pre.19`, published after `v0.0.6`) are still around, so the
  pre-release channel is ordered by publish date, nothing published before the build you are
  running is ever offered, and a pre-release the cached list does not know yet is never offered the
  stable release of its own number. A pre-release is never "updated" to an older stable release.
* **Backend is the `git` CLI**, not libgit2. Everything behaves exactly like your terminal git
  (hooks, config, credential helpers) and there is no C library to build. Output is parsed from
  stable formats (`status --porcelain=v2 -z`, `for-each-ref`, `log --graph`).
* **Remote operations never prompt.** They run on a background thread with
  `GIT_TERMINAL_PROMPT=0` and, unless you configured your own, `ssh -o BatchMode=yes`, so a
  credential prompt can't corrupt the screen. Use an ssh-agent or a credential helper.
* Git is run with `LC_MESSAGES=C` so error recognition doesn't depend on your locale.
* Editors, hooks and merge messages never block the UI: `GIT_EDITOR=true` for internal calls,
  your real `$EDITOR` only when you press `e`.

* **GitHub goes through `gh`, never around it.** cGit does not read your token or speak to the
  GitHub API itself: it runs `gh` with `--json` (parsed with `serde_json`), so your login, host,
  proxy and enterprise settings apply. Commands run in the work tree with `-R OWNER/REPO` pinned
  (so a repository with several remotes never makes `gh` ask), and with `GH_PROMPT_DISABLED=1`,
  `NO_COLOR=1`, `GH_PAGER=cat` and `GH_EDITOR=true` so nothing can draw over the screen or open an
  editor. Set `CGIT_GH` to use a different program than `gh`.
* **GitHub data is kept apart from git data.** The git snapshot is polled every two seconds; GitHub
  answers are not, because every call is a network round trip against a rate limit. Lists are
  cached for a minute (five seconds while a run is going), details load a moment after the
  selection settles, and answers to questions that are no longer relevant are dropped. All of it
  happens on background threads, so the screen never waits for GitHub. Changing actions (merge,
  comment, re-run …) run in the background too, except those that touch your work tree
  (`pr checkout`, `issue develop`, `--delete-branch`), which block input and refresh git afterwards.
* **The workflow graph is the History graph.** A run's jobs and steps are laid out by the same
  code (`src/graph.rs`, `src/graphview.rs`) as commits, with a step's "parent" being what comes
  after it, so time runs from top to bottom. GitHub does not say which job `needs` which, so
  the hand-overs are worked out from the clock: a job that started after another one finished
  follows it. That matches the usual `needs:` chains and fan-outs and can only be wrong when a
  job waited for a free runner, which is why the view says it is worked out. Dots are coloured
  by how the job or step went. Every job and step is always drawn; when a wide matrix runs more
  jobs in parallel than there is room for lanes (it depends on the width of the pane), the
  hand-overs around the widest ones are left out, and the view says so.
* **Pushing stays git's job.** Creating a pull request on an unpushed branch runs
  `git push --set-upstream` first, then `gh pr create`, as two steps of one action.
* **A failing network does not take the tab away.** If `gh` stops answering the lists say so and
  `r` tries again; the tab only disappears when `gh` is gone or you are logged out.

## Layout

```
src/graph.rs   commit-graph lane layout; src/graphview.rs draws it with box characters
src/git/       git wrapper + parsers (status, log graph, branches, diff, conflict markers, config)
src/settings.rs  cGit's own display options and their file format
src/update/    update check (cached), install-source detection, `--update`; the HTTP client lives here
src/panes.rs   draggable pane borders: sizes, limits, mouse drag and resize keys
src/views/     one module per tab: state, key handling, drawing
src/gh/        the `gh` wrapper: running it, detecting what is possible, queries, serde models
src/views/github/  the GitHub tab: pull requests, issues, actions, the wrapping text pane, and
                   pipeline.rs (jobs and steps of a run drawn with the commit-graph engine)
src/popup.rs   input / confirm / menu / message / help / commit popups
src/switcher.rs  the branch switcher widget
src/diffview.rs  reusable scrollable diff widget: unified + side-by-side, hunk selection, colours
src/vsdiff.rs  a port of VS Code's diff: which lines share a row, which characters changed
src/vsdiff_cases.rs  test data: what VS Code's own diff answered, which the port must reproduce
src/syntax.rs  syntax highlighting of diff lines (syntect + bat's grammars and themes)
src/hits.rs    clickable regions registered while drawing; src/mouse.rs turns events into actions
src/listview.rs  virtualized list renderer + scrollbars; src/jobs.rs + src/cache.rs background loading
src/app.rs     application state, refresh logic, command execution, error recovery
```

## Development

```sh
cargo test        # unit tests plus end-to-end flows against throw-away repositories
                  # (real merges, stashes, bare remotes, hooks); no network needed. The update
                  # tests download from a throw-away server on 127.0.0.1.
cargo test --no-default-features   # the build without any network code
cargo test dump_screens -- --ignored --nocapture            # prints rendered screens
cargo test dump_settings_screens -- --ignored --nocapture   # settings + side-by-side diff
cargo test perf_history -- --ignored --nocapture            # history scrolling: inline vs background
cargo test real_gh -- --ignored --nocapture                 # every gh query against real GitHub (CGIT_SMOKE_REPO=owner/repo)
cargo test real_github_tab -- --ignored --nocapture         # the GitHub tab on this repository, real gh
```

## Not (yet) included

Interactive rebase editing, line-level staging, blame/file history, submodule and worktree
management. On the GitHub side: inline review comments on single diff lines, releases, labels
and workflow management beyond starting a run, and hints about GitHub inside the git tabs (the
pull request of a branch, offering a release for a new tag).

## License

Licensed under either of [Apache License, Version 2.0](LICENSE-APACHE) or [MIT license](LICENSE-MIT)
at your option. Unless you explicitly state otherwise, any contribution intentionally submitted for
inclusion in cGit by you, as defined in the Apache-2.0 license, shall be dual licensed as above,
without any additional terms or conditions.
