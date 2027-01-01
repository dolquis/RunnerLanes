# RunnerLanes

[日本語](README.ja.md) · [Design](docs/architecture.md) · [Contributing](CONTRIBUTING.md) · [Development tools (日本語)](docs/development-tools.ja.md) · [Hosted checks](https://github.com/dolquis/RunnerLanes/actions/workflows/ci.yml)

**Run independent checks from one pull request across your spare computers.** RunnerLanes is an early experiment in planning GitHub Actions jobs across Windows, macOS and Linux guests, with GitHub-hosted capacity for the jobs that do not fit.

**Available today** — a dependency-free Rust library and an offline example. The example uses invented hosts. It needs no credentials and does not register runners, contact GitHub, dispatch jobs or change workflows.

## Try one pull request

From the repository root with a current stable Rust toolchain and Cargo installed, run

```sh
cargo run --locked --offline --example one_pr
cargo test --locked --offline --workspace --all-targets
```

| Requested target | Planned route | Reason |
| --- | --- | --- |
| macOS arm64 | mini | Leaves the one VM-capable Mac free |
| Linux arm64 | laptop | Only this machine advertises the matching guest |
| Windows x64 | tower | Uses the tower's one physical slot |
| Linux x64 | Hosted | WSL2 would need the same slot as Windows |

Try removing the mini from [the example](crates/planner/examples/one_pr.rs). The library considers jobs in input order and can move earlier placements to fit more jobs. It maximizes the number placed locally for this batch. It has no duration estimates or live reservations.

[Synthetic tests](tools/dependencies/tests/simulation.rs) model API failures and competing requests for one slot. See [parallel development](docs/parallel-development.md) to rehearse concurrent builds.

## Direction

1. Give each independent job a compatible target and a preconfigured hosted alternative. Select the route before dispatch and preserve required check results.
2. Manage one shared capacity budget per machine across native runners, WSL2 and Linux VMs. Start with Windows x64 and Apple silicon.
3. Provide the same status, pause and drain controls in a CLI, Windows tray and macOS menu bar. Measure time to the last required check.

These are planned features. GitHub Actions schedules jobs. A workflow author must expose independent jobs or test shards to get parallel execution. A running job cannot be moved by this planner.

## Safety and license

This repository's CI uses GitHub-hosted runners only. Keep personal machines away from public PRs. See [security](SECURITY.md) for the trust boundary. Licensed under [Apache-2.0](LICENSE).
