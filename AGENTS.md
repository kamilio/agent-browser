# Agent browser development

- This is a standalone Rust browser repository, not an automations package.
  Preserve the historical TypeScript implementation as the behavior reference.
- Keep the native engine independent of Chromium, Firefox and remote browsers.
- The target page runtime is QuickJS embedded in Rust through rquickjs
  (QuickJS-NG). SafeJS remains a reference for existing tests and bug reports.
  Keep dependencies focused; use Cargo, rustfmt and Clippy for Rust, and the
  existing compiler, test runner and formatter for TypeScript.
- Research before asking; test before claiming success. Keep limitations explicit.
- All prompts belong in Markdown files.
- Make focused atomic commits for completed new changes. Do not push unless asked.
- Preserve pre-existing uncommitted work; do not bundle it into unrelated commits.
- Run `cargo test --workspace --locked` for the current Rust workspace. The
  TypeScript package, `native-tests.json` and SafeJS tests belong to historical
  commit `8de14cc`, not this checkout. Inspect them with `git show 8de14cc:<path>`;
  when testing that version, use its manifest and development instructions.
  Live website, socket, real TTY/PTY
  and SafeJS probes require their own authorization; an offline test pass is not
  evidence for those acceptance gates.
- The user has authorized ongoing automated audio/video tests with multiple
  participants in `https://quora.zoom.us/j/7982110526`; do not ask again for
  permission to use this existing test room. Other live-probe authorization
  requirements still apply.
- Keep validation artifacts ephemeral. Reuse working builds and remove temporary
  logs, reports and redundant snapshots after validation; do not accumulate them.
- Do not create run diaries, research inventories or standalone findings documents
  unless explicitly requested. Keep current status concise in `TASKS.md`.
- Keep the overall browser goal and outstanding gates in `TASKS.md`.
