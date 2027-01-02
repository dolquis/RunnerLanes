# Proposed selector and host service

This is a design for implementation and testing. The repository currently ships an [offline planner](architecture.md), a [guard library](credential-separation.md#implemented-checks) with trust and secrecy checks, a [selector library and workflow](selector.md) that turn a runner listing into routes, an [action](selector.md#require-every-check) that compares the results and a [supervisor library](host-supervisor.md) that owns one machine's slot. A [GitHub client](host-supervisor.md#talk-to-github) registers and removes runners for that library. The workflow, the action and the client are tested with synthetic data only. The supervisor has no operating system adapter or service. The commands, wire examples and host operations below have no production endpoint. Field names illustrate the contract and need compatibility review before release.

## Select a route

The trusted workflow owns a versioned mapping from check ID to target OS, architecture, capabilities, allowed candidates, hosted fallback and priority. A pull request may supply changes to test. It cannot choose the policy, runner labels, credentials or control endpoint.

1. Validate the policy before dispatch. Reject unknown versions, duplicate check IDs, undefined candidates and incompatible fallbacks. Preserve the input order and return one route and reason per check. Keep this validation separate from the planner's behavior on ambiguous host IDs.
2. Restrict requests from public or internal repositories, forks, bots, unlisted events and unverified sources to hosted execution before resolving any management credentials. [ADR-005](decisions.md#adr-005-trust-everyone-who-can-push-to-an-allowed-repository) lists the accepted requests. Hosted-only mode skips inventory entirely. Unknown modes fail closed.
3. In automatic mode, read a complete paginated snapshot under one deadline per batch. Filter by repository, purpose, target, eligibility, freshness, availability and acceptance state. Treat missing pages, conflicting identities, timeouts, access failures and rate limits as incomplete evidence. Do not combine a partial response with stale pages.
4. Prefer a compatible alternative if capacity disappears before dispatch. Otherwise use the configured hosted fallback in automatic mode. A trusted local-only request must observe its bounded wait or fail visibly. It cannot override the trust policy.
5. Expand independent checks without serial dependencies. [Compare their final IDs](selector.md#require-every-check) with the expected set for the same run and commit. If only some jobs are rerun, a success from an earlier attempt of that run counts. Reject omissions, duplicate results, empty shards, unexpected skips and failures. Honor explicit cancellation. A selector failure cannot turn a required check into a success.

Only allowlisted IDs and bounded reason codes cross the workflow output boundary. Keep provider payloads, private names and job logs out of user-facing errors.

## Authorize local control

| Principal | Allowed operations | Kept out of reach |
| --- | --- | --- |
| Hosted selector in a trusted workflow | Read allowed inventory under a deadline | Host administration, registration, arbitrary workflow writes |
| Host supervisor | Own one physical slot, register one worker, drain and reconcile | Execution of repository build scripts in its management identity |
| Worker or guest | Execute one assigned job with scoped, short-lived material | Management credentials, user profile, other workspaces, control socket |
| Local observer | Read sanitized status and diagnostics | Mutation, raw environment, vault contents |
| Authorized operator | Change acceptance, select a validated profile, request repair | Arbitrary shell commands or caller-selected destinations |

For a future private pilot, check the [runner API permissions](https://docs.github.com/en/rest/actions/self-hosted-runners) for the exact endpoint and follow GitHub's [secure use guidance](https://docs.github.com/en/actions/reference/security/secure-use). Keep policy evaluation outside untrusted checkouts. Everyone who can push to an allowed private repository is trusted, so [manage its write access](decisions.md#adr-005-trust-everyone-who-can-push-to-an-allowed-repository) as part of the boundary. Separate registration and job execution identities and allowlist child environment keys. Scope caches and work directories by trust domain. Keep secrets out of command lines, IPC, logs and crash reports. Stop new admission and revoke the affected credential without making either wait for the other. Then verify ownership before replacing a stale registration. [Account separation](credential-separation.md) lists the readable data and checks for each principal, the Windows, macOS and guest arrangements, and the recovery order.

## CLI and desktop protocol

Use a machine-local channel with OS peer identity checks on each request. Bind a Windows named pipe or a macOS Unix socket to the intended principals. Derive permissions from the authenticated peer. Reject unsupported versions, malformed messages and unauthorized operations without side effects. Never expose a generic command, a caller-provided URL or an executable path.

An illustrative request and reply for a local operator follow.

```json
{"version":1,"request_id":"demo-7","operation":"pause","drain":true}
```

```json
{"version":1,"request_id":"demo-7","state":"draining","accepting":false,"occupied":true,"reason":"operator_pause"}
```

| Proposed command | Behavior |
| --- | --- |
| `status` | Return service state, current use, acceptance, freshness and a bounded reason. Distinguish a disconnected service from stale data and an idle host. |
| `doctor` | Check policy, permissions, tools, capacity and guest readiness without modifying registrations. |
| `start` or `resume` | Reconcile prior ownership and validate the active profile before advertising capacity. Repeated requests cannot create a second worker. |
| `pause --drain` | Close admission first. Report draining while occupied and paused after confirmed completion. |
| `profile` | Validate a proposed profile separately. Defer activation until the old worker has exited and its registration is accounted for. |
| `repair` | Report inconsistent ownership. Require explicit authority before changing known resources. Leave unrecognized workers and registrations intact. |

Bind a mutation's request ID to the peer, operation and arguments. A matching retry returns the previous outcome. Reject reuse with different arguments. After a lost reply or restart, query current state before repeating any uncertain operation. The tray and menu bar use the same state and permissions as the CLI. Closing a window does not stop a running job.

## Admission and recovery

The [supervisor library](host-supervisor.md) implements the slot, drain and recovery rules. Apart from the GitHub client, its adapters are synthetic. After its own restart, it keeps a runner that is still alive and does not remove the acceptance label while it checks. The reaction to a wake and the power and capacity checks are left to the platform adapters. The guide also lists [which races it closes for the selector](host-supervisor.md#what-this-closes-for-the-selector).

| Event | Service behavior | Evidence before reopening |
| --- | --- | --- |
| Startup or wake | Stop advertising and reconcile the worker, registration and physical slot | Valid policy, power and capacity plus confirmed ownership |
| Start native or guest execution | Acquire exclusive host ownership before enabling one worker | No live conflicting worker or registration |
| Drain while busy | Stop new acceptance and wait for the current worker | Worker exit and matching registration cleanup |
| Registration error | Stay unavailable and retry within a bounded budget | One verified registration for the selected environment |
| Unknown ownership, crash or lost contact | Suppress new admission and report the inconsistency | Reconciled state or explicit operator recovery |

An unstarted job may already be queued. Recheck the same run, attempt, job and revision before notifying once. A timeout alone never authorizes a second copy. For a hosted rerun, verify the earlier attempt stopped, check side effects and confirm the intended revision. Respect cancellation, superseding revisions and test failures. Require an explicit rerun with the hosted profile. The [recovery guide](recovery.md) has the comparison and the manual steps.

## Platform responsibilities

| Environment | Eligibility checks | Stop and recovery checks |
| --- | --- | --- |
| Windows x64 | Dedicated execution identity, workspace ACLs, disk, tools and interactive session when required | Drain through logoff or restart and reconcile old workers before enabling new ones |
| macOS arm64 | Native architecture, isolated service account, toolchain, capacity and power profile | Recheck on wake or power change and release temporary sleep inhibition on completion |
| WSL2 Linux x64 | Dedicated distribution and Linux disk, clock, connectivity and available memory. No automatic host drive, PATH or interop inheritance | Stop only the managed environment after release and return its slot to Windows |
| Linux arm64 VM | Pinned guest image, architecture, CPU and memory limits, guest storage, readiness and absence of host mounts or agent sockets | Test cold boot, reuse, memory pressure, drain and host wake before returning the slot |

## Evidence

The [synthetic scenarios](../tools/dependencies/tests/simulation.rs) exercise selected failure paths using a test-only inventory and admission model. They do not establish OS isolation, hosted scheduling, credential revocation or delivery of a real notification. Validate those separately with explicitly authorized disposable resources. Record only sanitized outcomes in public reports.
