# Contributing

English and Japanese reports are welcome. A small synthetic example with the jobs, available hosts, expected routes and actual routes makes a useful routing report. Keep private repository names, runner IDs, logs, credentials and local paths out of submissions.

Use stable Rust and Clippy. From the repository root run

```sh
cargo clippy --workspace --all-targets --locked --offline -- -D warnings
cargo test --workspace --all-targets --locked --offline
cargo run --locked --offline --example one_pr
```

Add a regression test for changes to routing. Describe what happens with no eligible hosts and with native and guest runners on the same physical machine. Keep the planner deterministic and independent of network or OS APIs.

Please discuss new dependencies and integrations first. Keep examples synthetic, CI hosted-only and both README files consistent. See [security](SECURITY.md) for sensitive reports.
