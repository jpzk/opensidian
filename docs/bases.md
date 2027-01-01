# Bases core plugin

Bases shows the notes of a vault as a database view (table, cards, list or kanban). A view is
defined by a `.base` file (YAML: `filters`, `formulas`, `properties`, `summaries`, `views`). The
file format and expression language are compatible with Obsidian Bases (target 1.15.0). Our code is
a clean-room implementation. Parsing, evaluation and every query run in Rust
(`src-tauri/src/bases*`). The page renders only the cell models that Rust sends it
(`ui/plugins/bases*.js`).

## On / off

- Settings > Core plugins > **Bases**. It is **on by default** and set per vault through
  `<vault>/.obsidian/core-plugins.json`: no `"os-bases"` key = on, `"os-bases": false` = off (the
  switch writes that key). A stock vault's own `"bases"` key is not read.
- While it is off, the plugin registers no view type and no `.base` extension. `.base` files are
  then plain files, and `base` code blocks render as code.

## What it does

- Opening a `.base` file shows its views. The toolbar has Views, Results (limit), Sort,
  Group by, Filter, Properties (columns, formulas), Search and New, plus Export (CSV) and Copy (TSV).
- A note's `base` code block and the embeds `![[file.base]]` and `![[file.base#View]]` render the view
  inline in reading mode and in live preview. Live preview inside a callout or a table cell is not
  supported yet.
- Table cells can be edited in place (text, number, date, checkbox, list, link), and kanban cards can be
  dragged between columns. A change is written to the note's frontmatter.
- Views update live: in-app and external edits, creates, renames, deletes and folder moves trigger a
  re-query that keeps the view and its scroll position.

## Where we deliberately differ from Obsidian (SPEC §3)

- **D-1 Remote content is blocked by default.** An `image()` cell or a card cover that points to the
  web shows a placeholder, and nothing is requested. Settings > Bases > "Allow remote content" turns
  this on per vault, after a confirm. Paths outside the vault and other schemes never load. The grant is
  stored by the app, never in a vault file. While Settings > Security > "Load external resources" is
  off, remote images stay blocked even with the grant.
- **D-2 `html()` is sanitised** by an allow-list: no script, no event handlers, no iframes and no
  `javascript:` URLs.
- **D-3 Edits made in the UI preserve the `.base` file:** comments, unknown keys and key order are kept.
- **D-4 A cell edit changes only the edited frontmatter entry.** The rest of the frontmatter keeps
  its bytes.
- **D-5 An external edit of an open `.base` is re-applied.** A pending UI write is rebased onto the
  new file and does not overwrite it.
- **D-6 New does not create a file until you confirm.** It opens a name/folder popover, and Escape
  creates nothing.
- **D-7 `reverse()` keeps Unicode code points intact.**
- D-8/D-9: stock parser accidents are not reproduced. Regexes use a linear-time engine, and JS-only
  regex syntax is a cell error.

## Tests

- Rust: `cargo test` runs the golden corpus `src-tauri/tests/bases_corpus` (381 cases pass, 5 ignored
  with a reason), `bases_must.rs`, `bases_write.rs`, `basesui.rs` and the evaluator/parser unit tests.
- CI: `packaging/ci/bases-dchecks.sh` (Linux test stage) fails unless the named D-1..D-7 tests all ran
  and passed.
- The private harness runs the `bases-*` phases (UI, live, security, performance, theme) against the stock screenshots.
