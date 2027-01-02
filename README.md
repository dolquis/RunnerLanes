# RunnerLanes

[日本語](README.ja.md) · [Design](docs/architecture.md) · [Contributing](CONTRIBUTING.md) · [Development tools (日本語)](docs/development-tools.ja.md) · [Hosted checks](https://github.com/dolquis/RunnerLanes/actions/workflows/ci.yml)

**Run independent checks from one pull request across your spare computers.** RunnerLanes is an early experiment in planning GitHub Actions jobs across Windows, macOS and Linux guests, with GitHub-hosted capacity for the jobs that do not fit.

**Available today** — dependency-free Rust libraries for placement, for offline trust and secrecy checks, for [choosing routes from a runner listing](docs/selector.md) and for [owning a machine's single slot](docs/host-supervisor.md), an offline example with invented hosts, and a [reusable workflow](docs/selector.md#set-up-a-repository) that chooses a route for each check. The libraries and the example need no credentials and do not contact GitHub. The workflow reads the runner list with a token that the calling repository supplies. An [action](docs/selector.md#require-every-check) for the calling workflow fails if a required check did not run. Both are tested with synthetic data only. If a check does not start, [a person reruns it on hosted runners](docs/recovery.md). A separate [GitHub client](docs/host-supervisor.md#talk-to-github) for the slot library can register and remove runners. It is tested with synthetic data only, and no program uses it. The slot library has no operating system adapter or service yet. No program here registers runners, dispatches jobs or changes workflows.

## Try one pull request

From the repository root with a current stable Rust toolchain and Cargo installed, run

```sh
cargo run --locked --offline --example one_pr
cargo test --locked --offline --workspace --all-targets
```

| Check | Planned route | Reason |
| --- | --- | --- |
| macOS arm64 | `mini-macos` | `Assigned`. Leaves the one VM-capable Mac free |
| Linux arm64 | `laptop-linux-vm` | `Assigned`. Only this machine offers the matching guest |
| Windows x64 | `tower-windows` | `Assigned`. Uses the tower's one physical slot |
| Linux x64 | `hosted-linux` | `SlotTaken`. WSL2 would need the same slot as Windows |

Try removing the mini from `MACHINES` in [the example](crates/planner/examples/one_pr.rs) and run it again. Restore the file before running the tests. They check the original example and fail while it is changed. A versioned policy names each check, its allowed candidates, its hosted fallback and its priority. The library rejects an invalid policy before placement. It always places as many checks locally as the machines allow, moving earlier placements if needed. When slots run short, higher priorities go first and ties follow input order. Every check gets a route and [a reason](docs/architecture.md#checks-with-a-policy). There are no duration estimates or live reservations.

[Synthetic tests](tools/dependencies/tests/simulation.rs) model API failures and competing requests for one slot. See [parallel development](docs/parallel-development.md) to rehearse concurrent builds.

## Direction

1. Give each independent job a compatible target and a preconfigured hosted alternative. Select the route before dispatch and preserve required check results.
2. Manage one shared capacity budget per machine across native runners, WSL2 and Linux VMs. Start with Windows x64 and Apple silicon.
3. Provide the same status, pause and drain controls in a CLI, Windows tray and macOS menu bar. Measure time to the last required check.

The reusable workflow and the action are the first parts of step 1. The rest is planned. GitHub Actions schedules jobs. A workflow author must expose independent jobs or test shards to get parallel execution. A running job cannot be moved by this planner.

## Safety and license

This repository's CI uses GitHub-hosted runners only. Keep personal machines away from public PRs. See [security](SECURITY.md) for the trust boundary. Licensed under [Apache-2.0](LICENSE).
