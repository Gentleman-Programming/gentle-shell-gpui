# Mouse pass-through and file hyperlinks in the terminal pane

The terminal pane (`crates/app/src/features/terminal/`, engine `rio-vt` 0.5.32) must send
standard mouse events to the program it runs, and must turn every file path it renders
into a link that opens that file.

## Specs

- **S1** Mouse events reach the program. While the program has mouse reporting on
  (`Mode::MOUSE_MODE`), a press, a drag and a release of the left, right and middle
  buttons are written to the PTY encoded by the active mode: SGR (`SGR_MOUSE`,
  `\x1b[<b;c;rM` / `m`), UTF-8 (`UTF8_MOUSE`), else normal X10 (`\x1b[M` with the
  32 offset). `MOUSE_MOTION` and `MOUSE_DRAG` decide whether a move with no button or
  with a button held is reported. Modifier bits follow the SGR/normal convention
  (Shift 4, Alt/Option 8, Ctrl 16). Columns and rows are 1-based screen positions.
  An SGR release keeps the button of its press (`\x1b[<0;c;rm`, as iTerm2 sends it);
  the older encodings, which have no letter for a release, use the button 3 up.
- **S2** "gentle shell tui needs standards the mouse events. scrolling, when clicking over
  a card is like pressiong ctrl-o, etc": the wheel is forwarded for every mouse-report
  mode, not only with SGR (`\x1b[<64;…` / `\x1b[<65;…`, or the normal encoding), and a
  click on a card is delivered to the TUI, which decides what it means.
- **S3** Selection and reporting coexist. While mouse reporting is on, a press with Shift
  held keeps the local text selection and sends nothing; a press without Shift goes to the
  program and starts no selection. With no mouse reporting, selection works as today.
- **S4** On the alternate screen with no mouse reporting, the wheel sends arrow keys
  whether or not the program set `?1007h` (`ALTERNATE_SCROLL`), honoring `APP_CURSOR`.
  With mouse reporting, S2 wins.
- **S5** "hyperlink for every file in rio terminal to open correctley each file … when
  showing in command shell or when showing in a tui like gentle shell tui", "including
  path as rendered": every existing file or folder path in the visible rows, taken as
  rendered (across the soft wrap of a line too), becomes a link. A candidate is cut from
  the line's text (separators: whitespace and the punctuation around it: quotes,
  brackets, braces, parentheses, commas, `·`, `|`, `>`, trailing `:`, `.`, `;`), then
  classified by `gentle_core::markdown::paths::resolve` with the pane's `shell_cwd()`
  and the home folder; a candidate that does not exist on disk is not a link. A path a
  TUI splits over rows by itself (a row ending in a path word, with other text such as a label
  to its right, and the next row starting with the rest at column 0) is one link: each word
  ending a row is tried joined with the first word of the row below, over any number of rows,
  and only a join that exists on disk becomes a link (L24).
- **S6** Opening a link: a press and release on the same link without dragging opens it.
  "for html file open system browser. for the rest open gentle shell editor or viewer":
  a file named `*.html` / `*.htm` opens in the system browser (`cx.open_url` with its
  `file://` URL, or the system-open path the session answers use); any other file opens
  in the app's own editor/viewer at its line (`path:42`, `path:42:7`), the way
  `session/view/paths.rs` `open_path` does (`SessionEvent::OpenFile`); a folder is
  revealed in the file manager (`cx.reveal_path`). With Cmd (or Ctrl) held, a click on a
  link opens it here even while the program has mouse reporting on, and nothing is
  sent to the program. Otherwise, while the program has mouse reporting on, the click
  goes to the program (S1). A drag over a link still selects
  text.
- **S7** Links are visible: a link is underlined, and under the pointer it uses the
  accent color. No new user-facing strings (no tooltip, no context menu, no locale keys).
- **S8** No behavior the request did not name changes: keys, paste, images, the pasted
  path hover card, the interrupt close hint and remote terminals behave as before.
  Hyperlink detection is local terminals only (remote terminals keep today's behavior).
- **S9** "when hovering over a hyperlink show a tooltip saying that with pressing cmd or
  ctrl and click will open it": while the pointer rests on a link, the pane shows a tooltip
  near the pointer with a catalog text that says Cmd-click (macOS) or Ctrl-click (others)
  opens it. It leaves when the pointer leaves the link, and does not appear while a
  selection drag is in progress. The key is added to every file in `crates/core/locales/`
  (English source of truth, neutral Spanish with tú forms), and `node scripts/check-locales.mjs`
  passes.
- **S10** "test if a hyperlink of a file outside the project folder can open that file.
  ( full path )", "for mac -> cmd+click", "for linix and win -> ctrl+click": a link whose
  text is an absolute path to an existing file outside the pane's folder and outside
  the project (the test uses a temporary directory, as the other link tests do) is a
  link and opens that file at its line. The tooltip and the open rule name Cmd on macOS
  and Ctrl on Linux and Windows.

## Tasks

- **T1** (S1–S4) Mouse reports: `crates/app/src/features/terminal/mouse.rs` (new, the
  encoding) and `mod.rs` handlers; view-level tests asserting the bytes reaching the
  PTY per mode and button, the Shift rule and the alternate-screen arrows. Route:
  `gentle-ai-worker`. Commit: `feat(terminal): report mouse clicks, drags and wheel to the program`.
- **T2** (S5–S7) File links: `crates/app/src/features/terminal/links.rs` (new, candidate
  cutting and lookup), `card.rs`/frame painting, `mod.rs` click handling, a public seam
  to the session's `open_path` logic; tests in the terminal feature (cutting, wrap,
  non-existent paths, open routing). Route: `gentle-ai-worker`, after T1 is committed
  (both touch `mod.rs`). Commit: `feat(terminal): link every file path the pane shows and open it on click`.
- **T3** (S8) `cargo fmt`, `cargo clippy --workspace --all-targets --locked -- -D warnings`,
  `cargo test`, run from the repo root as `AGENTS.md` documents. Route: inline.
- **T4** (S9) Link tooltip: a locale key in every `crates/core/locales/*.json`, the
  tooltip shown and cleared from the pane's hover tracking in `mod.rs`, a view-level test
  that the tooltip state follows the pointer on and off a link. Route: `gentle-ai-worker`.
- **T5** (S5, L21) A path a TUI wraps itself: the row-continuation rule in `links.rs` cutting, with
  a unit test reproducing the screenshot's two rows and a pane test that the wrapped path is a
  link spanning both rows. Route: `gentle-ai-worker`.
- **T9** (S11) The regex detector in `links.rs` in place of `cut`: root, body, line suffix, bare
  name, trimming, scheme guard, quick exit; the row joins fed by its matches; tests with the reported
  rows as fixtures. Route: `gentle-ai-worker`.
- **T10** (S12) The link menu: hover shows a three-entry menu (arrows + Enter, or click), platform
  names, wired to the viewer, the system opener and the file manager; tooltip and modifier click
  removed; locale keys removed from every language file. Route: `gentle-ai-worker`, after T9.
- **T6** (S5, L23) A path a TUI wraps itself with a label to its right: the join at a word end in
  `links.rs` (a word ending at a space, a row directly below starting without one, chained over rows),
  with the unit tests and the pane test rebuilt as the screenshot's rows. Route: `gentle-ai-worker`.

- **T11** (S13) The link menu in the Windows menu style: `terminal/link_menu.rs`'s own `Menu`
  (rounded `island` surface at the theme's radius, a 1 px border, roomy rows led by their label,
  no icons) in place of the kit's `PopupMenu`, the current entry in `ui::petal()` with `on_accent`
  text; `mod.rs` wires it with the S12 placement and close rule. Route: `gentle-ai-worker`, after T10.
## Log

- **L1** "investigate how to create a hyperlink for every file in rio terminal to open correctley each file"
- **L2** "when showing in command shell or when showing in a tui like gentle shell tui"
- **L3** "also mouse is not working in rio-vt, like scrolling and clicking"
- **L4** "gentle shell tui needs standards the mouse events. scrolling, when clicking over a card is like pressiong ctrl-o, etc"
- **L5** Approval of the mouse plan, verbatim: "create branch feat/mouse-hyperlinks and continue with mouse support and hyperlinlks for files including path as rendered". Branch created.
- **L6** Assumptions recorded (no answer asked): plain click, no modifier, opens a link
  (S6); link opens in the app viewer; remote terminals out of scope (S8).
- **L7** Investigation evidence: clicks never reach the PTY (only `mod.rs` wheel branch
  with SGR); rio-vt and teletypewriter ship no mouse report builder; the app reads
  `Crosswords::mode()`; `card.rs` `path_spans` builds logical lines with their cells.
- **L9** T1 (S1–S4) implemented, uncommitted: `terminal/mouse.rs` encodes SGR > UTF-8 > normal
  (no release under X10); `mod.rs` wires left/middle/right press, drag, motion and release,
  wheel in every mouse mode, arrows on the alternate screen without `?1007h`; a Shift press
  never reports and its release follows only a reported press (`reported_button`). 9 pane
  tests + 5 unit tests green.
- **L10** Parent: added the per-cell drag dedupe (`reported_move`), test
  `a_drag_is_reported_once_per_cell` RED then GREEN; `cargo test -p gentle-shell-gpui terminal::`
  144 passed, 1 failed: the pre-existing `paste::tests::a_control_character_in_a_posix_pasted_path_is_ansi_c_quoted`,
  which fails on the uncommitted `crates/core/src/paths.rs` change already in the tree (U+0085
  now `\u0085`), outside this feature.
- **L8** "for html file open system browser. for the rest open gentle shell editor or viewer"
  (rewrites S6; T2 not yet started, nothing reopened).
- **L11** T2 (S5–S7) implemented, uncommitted: `terminal/links.rs` cuts each logical line's
  candidates (whitespace, quotes, brackets, braces, parentheses, commas, `·`, `|`, `>`;
  trailing `:`/`.`/`;` off), keeps those `gentle_core::markdown::paths::resolve` classifies under
  `shell_cwd()` (the pane's folder until the shell's is read) that exist on disk, with a 5 s
  per-candidate cache; `card.rs` exposes the logical lines (`logical_lines`, `runs`) it
  already built; `build_frame` underlines a link's cells and paints the one under the pointer
  in `ui::accent()`; a plain press released on the same link without leaving its cell emits
  `TerminalEvent::OpenPath { path, line }` (handled by `open_file_at` in the workspace's three
  terminal subscriptions), `*.html`/`*.htm` go to `cx.open_with_system`, a folder to
  `cx.reveal_path`; a drag still selects, a report-mode click is the program's; remote panes
  link nothing. 7 unit tests + 4 pane tests. The HTML and folder routes are checked at
  `LinkSpan::target()` level only: the test platform's `open_with_system`/`reveal_path` are
  `unimplemented!()`.
- **L12** T2 committed as 7a7b1d9.
- **L13** "mouse down is not working in pi tui running inside rio-vt", "fails. continue
  with #3", "click works in iterm2". A live trace (temporary, removed) showed the pane
  writing `\x1b[<0;38;18M` then `\x1b[<3;38;18m`; a mouse-echo script confirmed the cell
  under the pointer. Pi builds its click from the release and decodes button 3 as no
  button (`pi-tui/dist/tui-alt-screen.js:626-636`, `:742`), so it saw no left click;
  iTerm2 sends the release with the press's button. Rewrote S1's release rule; the
  UTF-8 and normal encodings keep button 3 up.
- **L14** "now click works. clicking over a hyperlink pressing cmd or ctrl does not work",
  "hover works": S6 rewritten; a Cmd/Ctrl press on a link is the pane's, not the
  program's. Test `a_cmd_or_ctrl_click_on_a_link_opens_it_with_mouse_reporting_on`.
- **L15** "hyperlinks must have the full path to be able to open them" (pending: the failing
  case is not known yet; links already open by absolute path).
- **L16** "when hovering over a hyperlink show a tooltip saying that with pressing cmd or ctrl
  and click will open it" (adds S9 and T4).
- **L17** "- for mac -> cmd+click", "- for linix and win -> ctrl+click", "- test if a hyperlink
  of a file outside the project folder can open that file. ( full path )" (adds S10; its
  test joins T4's run because both edit mod.rs).
- **L18** T4 (S9, S10) implemented, uncommitted: `terminal.link_tip.mac` ("⌘ Cmd-click to open")
  and `terminal.link_tip.other` ("Ctrl-click to open") in `en.json` and `es.json`, chosen by
  `TerminalView::link_tip_key()` as `ui.close_hint` does; the pane keeps `link_tip` (the text while
  shown) in `set_link_tip`, set from the hover tracking in `on_mouse_move`, the frame's
  prepaint and `on_hover`, cleared when a selection drag starts; the canvas prepaint requests it with
  `window.set_tooltip` and `ui::tooltip`, at the pointer. Tests
  `a_link_under_the_pointer_shows_the_open_tooltip` (on, off, through a drag, out of the pane;
  Cmd on macOS, Ctrl elsewhere) and `a_full_path_to_a_file_outside_the_project_is_a_link_that_opens_it`.
- **L19** T4 committed as cd4d5ca.
- **L20** Final check. `gentle-core` 927 passed, 1 failed (`terminal_drop::tests::a_posix_name_with_control_characters_is_ansi_c_quoted`,
  the uncommitted `crates/core/src/paths.rs` change); the other crates pass; `cargo test -p gentle-shell-gpui`
  with the `terminal::` filter 197 passed, 1 failed (`paste::tests::a_control_character_in_a_posix_pasted_path_is_ansi_c_quoted`,
  same cause); 4 `features::git::*` tests fail (`fatal: no tag message?`, the user's global `tag.gpgsign`).
  The whole app binary aborts on `terminal::tests::a_working_directory_that_is_not_utf8_titles_lossily`:
  pre-existing, not of this branch (the base 45a59ba^ aborts the same way with `--test-threads=1`,
  tmp/t3-base-2-threads1.txt; tmp/t3-base-1.txt). The gpui test harness leaks the `App`, so the pane's
  `Drop` never runs, its `sleep 30` shell exits at T+30 s and wakes a finished test scheduler. That test
  is the module's only live-shell test without `cx.executor().allow_parking()`. Reported to the user,
  not fixed here (outside the request). Evidence: tmp/t3-app-test.txt:1909-1957.
- **L21** "path word wrapped are not identified as paths for hyperlinks" with a screenshot: in a TUI
  (`read  ~/Dev/github/gentle-shell-gpui/crates/app/src/features/termin` then `al/mod.rs:668-697` on
  the next row) the path is not a link. A TUI wraps by itself, so the row carries no wrap flag and
  the two rows are cut as separate lines. S5 clarified: a row that ends on the last column, whose
  first cell is not a space and whose next row starts without a space, continues onto that row for
  cutting (the existence check keeps a false join from becoming a link). Reopens T2 as T5.
- **L22** T5 (S5) implemented, uncommitted: `links.rs` cuts, besides each logical line, the lines
  `self_wrapped` joins (a row full to its last column, ending without a space, followed by a row
  starting without one), keeping only a candidate that crosses where the rows meet; `path_spans`
  and the pasted path card are untouched. Tests `a_path_a_tui_wrapped_itself_is_one_link_over_both_rows`,
  `two_full_rows_that_make_no_path_are_not_a_link` and the pane test
  `a_path_the_program_wrapped_itself_is_a_link_over_both_rows` (tooltip and `OpenPath` from the
  second row).
- **L23** "this was not fixed: path word wrapped or in two lines are not identified as paths for
  hyperlinks". The screenshot's first row is not full: it ends at `termin` well before the last
  column, because a label (`ctrl+o to expand`) sits on the right of the same row, so T5's full-row
  condition never held. S5 rewritten: a row whose text ends without a space, followed by a row that
  starts without one, continues onto that row for cutting whatever column it ends at; only a
  candidate that crosses where the rows meet and exists on disk becomes a link. Reopens T2 as T6.
- **L24** T6 (S5) implemented, uncommitted: the literal "last non-space cell" rule cannot cover the
  screenshot (the label is to the right of the path, so that cell is the label's `d`; joined rows gave
  `expandal/mod.rs:668-697`). `links.rs` now cuts each line once and, for every row directly above a
  row that starts without a space, tries each of its words that ends at a space or the row's end
  joined with that row's first word (chained over further rows, `heads`); only a join that exists on
  disk is a link. Empty trailing cells come from `logical_lines` as spaces, so the gap between the
  word and the label is a separator and never enters the candidate. `spans` lost its unused `columns`
  argument; joined links follow the per-row ones in the list (the pane test checks the hovered
  span's path, not its index). Tests `a_path_a_tui_wrapped_itself_is_one_link_over_both_rows`
  (row ends at `termin`, two spaces, `ctrl+o to expand`), `a_path_over_three_rows_that_touch_is_one_link`,
  `two_full_rows_that_make_no_path_are_not_a_link` and the pane test
  `a_path_the_program_wrapped_itself_is_a_link_over_both_rows` (label to the right, no wrap flag,
  hover, tooltip and `OpenPath` from the second row).
- **L25** "this was not detected as a path for hyperlink:" followed by
  ` edit … ctrl+o to expand` / ` ▎ ~/Dev/github/gentle-shell-gpui/crates/app/src/features/termin` /
  ` ▎ al/mod.rs`. Each row starts with a gutter (`▎ `), so the row below does not start with the
  rest of the path but with the gutter, and T6's head was `▎`. S5 completed: when two rows that
  touch start with the same leading word (a gutter such as `▎`), the head of the lower row is its
  first word after that shared gutter, and the link covers the path's parts on both rows, not the
  gutter. Reopens T2 as T7.
- **L26** "the card can also be changed to neon theme" (a bordered card whose header row holds the
  path between spaces) and "do not base the detection if it is card or not. check if file name and
  path are in 1 or ore lines. some paths ends with a collon ( : ) and numbers indicating lines":
  detection stays generic; the pasted rows are fixtures only. T7 implemented: a leading word of one
  non-alphanumeric character and a space is a gutter when the row above carries the same one; the
  lower row's head is its first word after it. Tests: the two-row and three-row paths behind `▎ `
  (with `:668-697` and `:6356-6403`), different gutters on the two rows, and the bordered-card
  header row (passed unmodified: preservation).
- **L30** T8 committed as 9da8469.
- **L31** "- or maybe a regex that detects files and files with path": the Orca exploration (L28) was
  presented; the user chose "Continue (Recommended)": commit the pending fix, then replace the cutter
  with a regex detector modeled on Orca's, a bare name needing a dot.
- **L27** Trace of the real rows (tmp/link-trace.log, temporary, always on in the debug build
  until removed): each row starts with a space before the gutter (` ▎ ~/…termin`, ` ▎ al/mod.rs:6118-6139`),
  so no row offered a head. T8 (parent, uncommitted): the row's first non-space character is where
  it starts, for the gutter and the word; a colon the cut leaves off is kept for a join (`links.rs:`
  + `176-310`) and the joined link replaces its upper part's link. Fixtures carry the leading space.
- **L28** "investigate how in this project are detected path to convert them in hyperlinks:
  /Users/admin/Dev/github/orca": read-only exploration of that project, for comparison.
- **L29** Requirements for detection: "- must check for / in mac and linux and for \\ in windows",
  "- must detect partials in the samen command like \"> tmp/readme.txt\"", "- also must check for
  extensions". Drafted as S11; the extension rule waits for the user's answer.
- **L32** T9 (S11) implemented, uncommitted: `links.rs` `cut` is now the regex detector (a `LazyLock` port of
  Orca's roots and body: `~`, a separator, `.`/`..`, a drive letter with the word guard in code, or a word,
  then a separator; path characters; `:line` and `:column`), both separators on every system, with the
  trimming, the scheme guard and the quick exit; a bare name is a candidate with a dot and 2 to 100
  characters. The row joins keep their own word cutter (`words`, the former `cut`), so the fixtures with
  the gutter, the leading space, the colon join and the three-row chain pass unchanged. The two cutter
  tests now expect no plain word (`see`, `x`, `tail`): S11 makes a bare name a candidate only with a dot.
  Tests `a_path_is_detected_from_its_root_on_both_separators`,
  `a_match_inside_a_url_scheme_is_no_path_and_wrappers_are_trimmed`, `a_bare_name_needs_a_dot`,
  `a_bare_name_that_exists_is_a_link_on_a_row_without_a_separator`. `card.rs` untouched.
- **L33** T10 (S12) implemented, uncommitted: the tooltip (`link_tip`, `link_tip_key`, `set_link_tip`, the
  canvas's `window.set_tooltip`) and the Cmd/Ctrl-click rule are gone with their tests and the two
  `terminal.link_tip.*` keys; with mouse reporting on a Cmd or Ctrl press on a link is the program's.
  Hovering a link opens `gpui_component`'s `PopupMenu` (as the session's link menu and `menu_for` do),
  built from `terminal/link_menu.rs` (`System`, `Choice`, `choices`, `labels`: a file's three entries,
  a folder's two, the reveal key by system), focused, drawn `deferred(anchored().position(...))` under
  the link, over the canvas; arrows/Enter/Escape are the menu's and a key it leaves ends in the menu's
  frame, so nothing reaches the PTY. It closes when the pointer is off the link and more than a row
  from the menu (the pane's hover end, the menu's hover end, or a move), on Escape, or on a press
  outside it; the menu covers the pane for hit-testing (`.occlude()`), which also ends the pane's hover
  on any key, so the close rule is by pointer position, not by hover. Keys `terminal.link_menu.open`
  ("Open file" / "Abrir archivo") and `terminal.link_menu.open_with` ("Open with default app" / "Abrir
  con la app predeterminada"). The system opener and reveal choices are asserted at the entries'
  level: the test platform's `open_with_system`/`reveal_path` are `unimplemented!()`.
- **L34** T11 (S13) implemented, uncommitted: `link_menu.rs` now holds its own `Menu` (a `Focusable` view
  with `MenuEvent::{Choose, Dismiss}`) in place of the kit's `PopupMenu`: the `ui::island(cx)` surface
  (opaque `popover_bg`, 1 px `border_strong().opacity(0.8)`, its shadow) at `cx.theme().radius` (8 px at
  100 %), rows 1.625 rem tall, `px_2`, `text_sm`, label only, no icons; the current entry (arrows or
  pointer) is filled with `ui::petal()` and its text is `palette(|p| p.on_accent)` (`entry_background`,
  `entry_foreground`). The menu root `.occlude()`s the pane as the kit's menu did, so the close rule
  stays by pointer position; `mod.rs` builds the entries in `cx.new` and routes `Choose` to
  `choose_link` + close and `Dismiss` to `close_link_menu`. The S12 pane tests pass unchanged except the
  keys test, which now checks that nothing is highlighted before a key and that the arrow's highlight is
  drawn in `ui::petal()`; unit tests `a_highlighted_entry_takes_the_brand_rose` and
  `the_text_of_the_highlighted_entry_reads_on_the_rose_in_every_theme` (AA in every catalog theme).
  `ui.rs` untouched. Not run: the app (no window opened).

## Specs (continued)

- **S11** What counts as a path candidate, detected as Orca does (L28, L29, L31; a regex, not a
  hand-written cutter): a path starts at `~` followed by a separator, at a separator (`/` everywhere,
  `\\` too on Windows), at `.` or `..` followed by one, at a drive letter and one, or at a word of
  letters, digits, `_ . -` followed by one (`> tmp/readme.txt` yields `tmp/readme.txt`); it continues
  through path characters (letters, digits, `_ . ~ - / % + @ ( ) [ ]` and `\\`) and may end with
  `:line` and `:column`. A bare name (`readme.txt`) is a candidate only with a dot and 2 to 100
  characters of `[A-Za-z0-9._+-]`. Leading `( [ { " '`, trailing `) ] } " ' , ; . :` are trimmed, a
  match inside a URL scheme (`psql:/a.sql`) is not a path, and a row with no separator is not
  scanned for paths with one. In every case a candidate is a link only if it exists on disk. The
  row joins of T5 to T8 stay and are fed by the regex's matches.
- **S12** "remove cmd+click and ctrl+click also whenwhen hover over a hyperlink", "insted add a window
  with 3 options to select using arrows and enter or mouse click", entries "Open file", "Open with
  default app", "Reveal in Finder", "wire them and consider is crossplatfrom so adapt it to each
  OS": hovering a link no longer shows a tooltip and Cmd/Ctrl-click no longer opens it. Hovering a
  link shows a small menu of three entries, chosen with the arrow keys and Enter or with a click:
  - "Open file": in the app's viewer at its line (a folder: no entry or reveals);
  - "Open with default app": the system's own opener for that file;
  - "Reveal in Finder" on macOS, "Reveal in File Explorer" on Windows, "Reveal in File Manager"
    on Linux: the system's file manager with the file selected.
  The menu follows the repo's existing menu component and design tokens, closes when the pointer
  leaves both the link and the menu or on Escape, and sends nothing to the program. A plain click
  on a link with no mouse reporting still opens the file as before (S6); with mouse reporting on,
  a click is the program's (S1). The tooltip keys `terminal.link_tip.*` go, with their locale
  entries. A folder's menu offers the reveal entry and "Open with default app".
- **S13** "for popup menu use default windows style" (screenshot: a dark rounded surface with a
  rose accent) "also change color of current selection to rose": the link menu takes the Windows
  menu look (rounded corners, the theme's menu surface and border, generous row padding, no icons
  unless the style has them), using the design tokens and the theme's menu styles rather than
  one-off values (AGENTS.md), and the highlighted entry uses the brand rose (`ui::petal()`), for
  the keyboard highlight and the pointer hover alike. Light themes keep a readable contrast.
- **S14** "lot a bash tool call, some path as a param of a command" (approved, "Continue
  (Recommended)"): a relative path in a link resolves against the folder of the program that owns
  the terminal (its foreground process), and, when it is not found there, against the pane's
  starting folder, before it is no link. With only the shell running, the shell's folder comes
  first, as today. The disk's answers are kept per folder. On Windows, where the foreground
  process cannot be asked, the order is the shell's folder, then the pane's starting folder.
