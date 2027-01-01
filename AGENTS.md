# Working on RunnerLanes

Read [the design](docs/architecture.md) and [the contributor guide](CONTRIBUTING.md) before changing placement behavior. Run the offline checks listed there. Report any checks you could not run.

Keep the planner pure and add small synthetic tests for routing decisions. Distinguish implemented behavior from proposed integrations in both README files. Changes to public CI must preserve hosted-only execution, minimal permissions and pinned third-party actions. Never put private operational details into fixtures, issues, pull requests or documentation.

## Sources of truth

| Question | Reference |
| --- | --- |
| Placement invariants, fallbacks and proposed integrations | [Architecture](docs/architecture.md) |
| Proposed service and platform boundaries | [Control plane](docs/control-plane.md) and [decisions](docs/decisions.md) |
| Task ownership, conflicts and integration order | [Parallel development](docs/parallel-development.md) |
| Offline commands and dependency changes | [Contributing](CONTRIBUTING.md) |
| Trust, public workflows and sensitive reports | [Security](SECURITY.md) |
| User-facing behavior | [English README](README.md) and [Japanese README](README.ja.md) |
| Where to place a guide or choose development tools | [Documentation index](docs/README.md) |
| Agent setup, review skill and validation | [Agent tooling](docs/agent-tooling.md) |

## Working boundaries

- Check `git status -sb` at the start, during progress checks and before reporting. Use a topic branch and preserve unrelated changes. Review the scope, affected files, risks and verification before substantial edits.
- Resolve questions against the request, issue, design and existing contracts. Ask before changing external behavior, schema, metrics or acceptance criteria when the answer is still unclear. Discuss new dependencies and integrations first.
- Use `review-runnerlanes-routing` for planner changes. Review input order, maximum local job count, exact OS and architecture, shared physical slots, and hosted fallback for unavailable or ambiguous inventory. Test with synthetic targets. A trusted inventory is supplied by the caller. The planner never authenticates callers or reserves capacity.
- Keep real runners, credentials, private names, logs and host paths out of public artifacts. Use GitHub-hosted CI only, with read-only contents and no persisted checkout credentials. Offline checks cannot prove host isolation or safe operation on hardware.
- Start parallel work in separate trusted Git worktrees. Follow the [worktree setup](docs/agent-tooling.md) before opening clients. Give each worker its own checkout, build output and Serena process. Never retarget another worker's language server. Pass the absolute worktree root as CodeGraph `projectPath`. Bind Context-Mode at launch and use session or worktree search scope.
- For large changes, trace callers and tests. Use CodeGraph only in an indexed checkout and verify the active project and languages before using Serena. Prefer the GitHub connector when available. Check actual files and test outcomes.

## Review and verification

- Run the three commands in [CONTRIBUTING.md](CONTRIBUTING.md) in order. The Codex actions **Clippy**, **Test** and **Run example** run them individually. Check Rust edits with `cargo fmt --all -- --check`.
- For documentation, follow [the editing rules](docs/AGENTS.md). Run the [local checks](docs/agent-tooling.md) when changing instructions, skills or documentation. Keep the project skill synchronized across both clients.
- When delegating, state the scope, write boundary and checks. Give `diff-auditor` the base revision, sanitized diff and new files. Use `quality-gate-runner` after edits stop. Avoid concurrent writers to the same build directory. The parent verifies findings and results.
- Treat [distributed files](.claude/VENDORED.md) as read-only. Follow [the update procedure](docs/agent-tooling.md) to refresh them. Keep project policy and client permissions outside the distribution.
- Run `cargo test --manifest-path tools/dependencies/Cargo.toml --locked --offline` after changing the separate development workspace. See [dependency preparation](docs/development-tools.ja.md) for a cold cache. Keep the planner dependency-free.
- Use `pre-pr-self-review`. Before reporting or publishing, review all changes since the merge base with the intended base (normally `origin/main`), including untracked files. Check for private data, artifacts, contract drift and missing tests. Fix regressions introduced by the change. Report unrelated findings, failures and skipped checks separately.

## Collaboration and publication

- Keep task status in the designated tracker. Do not expose private issue identifiers or run external actions on another agent’s behalf without authorization.
- Keep commit, push, PR, Ready, merge and release decisions separate. Never force push or push directly to `main`. Confirm the base repository and branch, head and existing PRs. New PRs target `dolquis/RunnerLanes` and start as drafts. Use `create-draft-pr` where available. Preserve an existing Ready state.
- Report the scope, documentation impact, verification and any required human checks. Never infer authorization for external delegation, runner registration or a real-device pilot from a local test.
