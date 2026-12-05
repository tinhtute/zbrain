# CLAUDE.md

zbrain is a Rust CLI for OKF trusted memory, in `crates/zbrain`. Read AGENTS.md (included below) for commands, layout, runtime gotchas and trust rules.

- `ZBRAIN_HOME` overrides `~/.zbrain` for every command. Tests and smoke runs must use a temp dir (`mktemp -d`), never the real runtime.
- Use `trash`, never `rm`, for deletions.
- `assets/` is the embedded runtime source of truth; rebuild and re-run tests and smoke after editing it.
- Do not reintroduce Bun, Node, or TypeScript.

@AGENTS.md
