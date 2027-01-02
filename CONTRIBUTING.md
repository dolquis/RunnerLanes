# Contributing

English and Japanese reports are welcome. A small synthetic example with the jobs, available hosts, expected routes and actual routes makes a useful routing report. Keep private repository names, runner IDs, logs, credentials and local paths out of submissions.

Use stable Rust and Clippy. From the repository root run

```sh
cargo clippy --workspace --all-targets --locked --offline -- -D warnings
cargo test --workspace --all-targets --locked --offline
cargo run --locked --offline --example one_pr
```

Add a regression test for changes to routing. Describe what happens with no eligible hosts and with native and guest runners on the same physical machine. Keep the planner deterministic and independent of network or OS APIs.

Changes to the [guard library](docs/credential-separation.md#implemented-checks) need a refused case as well as an accepted one. Use repeated characters as synthetic secrets, and never print a value when a test fails.

Changes to the [selector library](docs/selector.md) need a synthetic listing and the expected reason. Cover automatic and local-only mode, and keep the time limits under test.

Changes to the [selector workflow](docs/selector.md#how-the-token-is-protected) or its program also need the synthetic API. Changes to the [action](docs/selector.md#require-every-check) that compares the results need a case that must fail. On Linux with `curl`, `jq`, `openssl` and `python3`, run `cargo test --locked --offline -p runnerlanes-selector --bin runnerlanes-select --test require -- --include-ignored`. It covers both. Never send a test request to the real service.

Changes to the [supervisor library](docs/host-supervisor.md) need a synthetic case for the normal path and for a crash. The crash tests stop the supervisor before and after every action. Never let a test touch a real runner, its directory or its processes.

Changes to the [GitHub client](docs/host-supervisor.md#talk-to-github) need a synthetic answer for the success and for each new failure. The client has its own workspace. After [preparing its dependencies](docs/development-tools.ja.md), run the following. Run it as well after changing a public type of the guard or supervisor library, because the root checks do not build the client. Never send a test request to the real service.

- `cargo fmt --all --manifest-path services/github/Cargo.toml -- --check`
- `cargo clippy --manifest-path services/github/Cargo.toml --all-targets --locked --offline -- -D warnings`
- `cargo test --manifest-path services/github/Cargo.toml --locked --offline`

The [placement tests](crates/planner/tests/placement_oracle.rs) compare the planner with exhaustive search. The [simulation tests](tools/dependencies/tests/simulation.rs) exercise a test-only runner model and mock API in a separate workspace. See [dependency preparation](docs/development-tools.ja.md) before running those tests offline.

For concurrent changes, agree on [path ownership and integration order](docs/parallel-development.md). Review [proposed interfaces](docs/control-plane.md) before starting an adapter.

Please discuss new dependencies and integrations first. Keep examples synthetic, CI hosted-only and both README files consistent. See [security](SECURITY.md) for sensitive reports.
