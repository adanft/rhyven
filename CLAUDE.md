# Wayface

@AGENTS.md

The guide above is this project's contract. It is imported rather than restated so
there is one copy of it: edit `AGENTS.md`, never this file's description of it.

## Before completing any Rust change

```sh
cargo fmt --check
cargo clippy --all-targets -- -D warnings
cargo test
cargo build
```

`-D warnings` is part of the command, not an option. Running clippy without it, or
reading its output only for the files a change touched, is a weaker check than this
project asks for and will pass work that the project's own command rejects.

## Skills

`.claude/skills/` holds this project's own guidance. Load the ones that match the
work before starting it, not after:

- `code-quality`, `design-principles`, `proportional-architecture` — how code here
  is expected to be shaped
- `performance-reliability` — bounded delivery, worker ownership, what may never
  block the event loop
- `rust-performance-profiling` — measurement design and budgets
- `rust-skills` — language-level rules and checks
- `testing-strategy` — what a test here is for
- `wayland-shell-engineering` — globals, outputs, surfaces, configure and frame
  rules, compositor compatibility

## Known deviations

These are in the tree today and are not licence to add more. Each is here so that
following the surrounding code does not quietly mean breaking the guide.

- `src/platform/log.rs` holds process-wide state, against "do not use mutable
  globals". It is reachable from worker threads and from rendering, where a lock
  is not allowed.
- `render_bar` and `render_wallpaper` call `.expect("renderer exists")` on a path
  reachable from `frame_done`, which is an `extern "C"` callback, against "never
  panic or use `expect` in an `extern \"C\"` callback".
- `cargo clippy --all-targets -- -D warnings` does not pass on a clean tree.
  Five findings predate this note, in `features/controlcenter/{model,prompt,scene}.rs`,
  `features/traymenu/scene.rs`, and `shared/ui/text/edit.rs`.
