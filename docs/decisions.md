# Architecture decisions

The [placement contract](architecture.md) describes the running library. The [control-plane specification](control-plane.md) describes proposed integrations. Decisions below limit how those integrations can be implemented.

## ADR-001. Keep placement independent of discovery and admission

A single snapshot can go stale while a workflow is queued. Two selectors can also observe the same free host. A scheduler that treats a label or a successful lookup as a reservation would let both jobs spend the same capacity.

Keep the planner deterministic and dependency-free. A trusted caller supplies eligible environments. The host service must serialize admission before advertising a slot. Guest and native execution use one owner. If ownership cannot be proved after restart, stop advertising and reconcile.

This preserves reproducible placement tests. It also means that failure after selection needs an explicit recovery path, even when a compatible hosted target exists.

## ADR-002. Separate management from execution

A job can run arbitrary build code. A shared desktop session, inherited environment or mounted home directory could give that job access to the registration authority.

Keep management credentials in a separate OS account. Use a narrowly authorized local control endpoint and an isolated execution account. The planned UI and CLI share commands and state. Closing either client leaves supervision with the service. Public workflows run exclusively on GitHub-hosted machines.

This requires [platform-specific identity and recovery tests](credential-separation.md#what-needs-a-real-machine). A successful IPC call, a VM boundary or a private repository alone cannot establish isolation.

## ADR-003. Keep development tooling outside the planner's dependency graph

An offline build from a cold checkout should not need a desktop SDK or HTTP client. The root Cargo workspace contains the planner. A [separate workspace](../tools/dependencies/Cargo.toml) owns integration experiments and its own lockfile.

This creates two dependency graphs to audit. Check both and prepare the development dependencies before running offline tests. Moving a development dependency into a product target requires a separate review of the interface, supported platforms and cold-cache behavior.
