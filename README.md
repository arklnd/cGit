# cGit

A terminal Git client in the spirit of GitHub Desktop and Sourcetree, built with
[Ratatui](https://ratatui.rs). Point it at any repository and get a tree-style history,
a fuzzy branch switcher, a diff viewer with hunk staging, stash management and an
interactive conflict resolver, all from the keyboard.

```sh
cargo run --release -- /path/to/any/repo    # or just: cargo run --release   (current directory)
cargo install --path .                      # installs the `cGit` binary
```

Requires `git` on your `PATH`. Press `?` inside the app for the key reference.

## Features

| Tab | What it does |
|---|---|
| **1 Changes** | Staged / unstaged / conflicted files with a live diff. Stage or unstage files, **single hunks, or everything at once**; discard, stash, commit (with amend), open a file in `$VISUAL`/`$EDITOR`. Refreshes by itself when files change on disk. |
| **2 History** | Commit graph drawn with rounded box characters (`●` commit, `○` merge, `◉` HEAD, `│ ╭ ╮ ╰ ╯ ├ ┤ ┬ ┴ ┼ ─` for lanes, forks, merges and crossings), one row per commit, one color per branch, plus branch/tag/remote badges. Commit details, per-file diffs with `+/−` counts, zoom mode, search, all-branches vs current-branch scope, older commits are paged in on demand, and details load in the background so scrolling stays smooth. Checkout, branch here, tag, cherry-pick, revert, reset (soft/mixed/hard), copy hash. |
| **3 Branches** | Local, remote and tag lists with ahead/behind, what is unique to each side, switch, create, rename, delete (local, remote, tag), merge (ff / no-ff / squash), rebase. |
| **4 Stashes** | List, preview the diff, new stash (includes untracked files), apply, pop, drop, branch from stash. |
| **6 Settings** | **Git identity**: view and edit `user.name` / `user.email` for *this repository* and *globally*, see which one wins, remove a value. **Diff options**: unified or **side-by-side** layout, four independent **side-by-side** switches (**align lines**, so matching lines share a row even when a block was re-indented; **hatched gaps** where a side has no line; **word highlights** inside changed lines, worked out like VS Code does; **`+`/`-` markers** next to the line numbers: all off is the classic look, all on is the way VS Code shows a diff), **fold unchanged areas or show the whole file**, ignore whitespace, context lines, tab width and the **syntax colour theme** with a live preview (all global: they apply to every diff in every tab). **Interface**: turn mouse support on or off. **Remotes**: list, add, change URL, rename, remove, and fetch a single remote. |
| **5 Conflicts** | Resolve each hunk with *current / incoming / both / neither*, undo, save and stage; take a whole side; keep/remove files for delete conflicts; continue, abort or skip the running merge, rebase, cherry-pick or revert. Conflicts found after any operation take you here automatically. |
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

Global: `1`-`6` / `H` `L` switch tab · `b` branch switcher · `f` fetch · `p` pull · `P` push ·
`w` unified ⇄ side-by-side diff · `z` fold unchanged lines ⇄ whole file ·
`<` `>` narrower / wider left pane · `[` `]` shorter / taller file list in History · `=` reset pane sizes · `r` refresh · `O` open repo · `?` help · `q` quit

| Changes | | History | |
|---|---|---|---|
| `j` `k` | select file | `j` `k` `g` `G` | move |
| `Space` | stage / unstage | `Tab` | graph → files → diff |
| `a` / `u` | stage all / unstage all files (in the diff: this whole file) | `Enter` | zoom detail panel |
| `Enter` | focus diff (`n` `N` hunk, `Space` stage hunk, `d` discard hunk) | `/` `n` `N` | search / next / previous |
| `c` / `A` | commit / amend (`c` offers to stage everything if nothing is staged; `Ctrl+S` commits) | `a` | all branches ⇄ current |
| `d` / `D` | discard file / everything | `c` `B` `t` | checkout / new branch / tag |
| `s` | stash | `C` `v` `R` | cherry-pick / revert / reset |
| `e` | open in editor | `y` | copy hash (OSC 52) |

| Branches | | Stashes | | Conflicts | |
|---|---|---|---|---|---|
| `Enter` | switch | `n` | new | `Enter` | open document |
| `n` | new from selection | `a` | apply | `o` `t` `b` `x` | current / incoming / both / neither |
| `d` | delete | `Enter` | pop | `u` | undo hunk |
| `m` / `R` | merge / rebase | `d` | drop | `s` | save and stage |
| `e` | rename | `B` | branch from stash | `O` `T` | take whole side |
| `/` | filter | | | `C` `A` `S` | continue / abort / skip |

### Settings keys

| | |
|---|---|
| `j` `k` | move between settings |
| `Enter` | edit an identity value · toggle/cycle a diff option · fetch the selected remote |
| `h` `l` | previous / next choice for context lines, tab width and syntax theme |
| `e` | edit an identity value or a remote's URL |
| `x` | remove an identity value from that scope |
| `a` `R` `d` | add / rename / remove a remote |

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
  `$CGIT_CONFIG`, else `$XDG_CONFIG_HOME/cgit/settings.conf`, else `~/.config/cgit/settings.conf`.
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

* **Backend is the `git` CLI**, not libgit2. Everything behaves exactly like your terminal git
  (hooks, config, credential helpers) and there is no C library to build. Output is parsed from
  stable formats (`status --porcelain=v2 -z`, `for-each-ref`, `log --graph`).
* **Remote operations never prompt.** They run on a background thread with
  `GIT_TERMINAL_PROMPT=0` and, unless you configured your own, `ssh -o BatchMode=yes`, so a
  credential prompt can't corrupt the screen. Use an ssh-agent or a credential helper.
* Git is run with `LC_MESSAGES=C` so error recognition doesn't depend on your locale.
* Editors, hooks and merge messages never block the UI: `GIT_EDITOR=true` for internal calls,
  your real `$EDITOR` only when you press `e`.

## Layout

```
src/graph.rs   commit-graph lane layout; src/graphview.rs draws it with box characters
src/git/       git wrapper + parsers (status, log graph, branches, diff, conflict markers, config)
src/settings.rs  cGit's own display options and their file format
src/panes.rs   draggable pane borders: sizes, limits, mouse drag and resize keys
src/views/     one module per tab: state, key handling, drawing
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
                  # (real merges, stashes, bare remotes, hooks); no network needed
cargo test dump_screens -- --ignored --nocapture            # prints rendered screens
cargo test dump_settings_screens -- --ignored --nocapture   # settings + side-by-side diff
cargo test perf_history -- --ignored --nocapture            # history scrolling: inline vs background
```

## Not (yet) included

Interactive rebase editing, line-level staging, blame/file history, submodule and worktree
management.
