# Architecture decisions

The [placement contract](architecture.md) describes the planner. The [control-plane specification](control-plane.md) describes proposed integrations. Decisions below limit how those integrations can be implemented.

## ADR-001. Keep placement independent of discovery and admission

A single snapshot can go stale while a workflow is queued. Two selectors can also observe the same free host. A scheduler that treats a label or a successful lookup as a reservation would let both jobs spend the same capacity.

Keep the planner deterministic and dependency-free. A trusted caller supplies eligible environments. The host service must serialize admission before advertising a slot. Guest and native execution use one owner. If ownership cannot be proved after restart, stop advertising and reconcile.

This preserves reproducible placement tests. It also means that failure after selection needs an explicit recovery path, even when a compatible hosted target exists.

## ADR-002. Separate management from execution

A job can run arbitrary build code. A shared desktop session, inherited environment or mounted home directory could give that job access to the registration authority.

Keep management credentials in a separate OS account. Use a narrowly authorized local control endpoint and an isolated execution account. The planned UI and CLI share commands and state. Closing either client leaves supervision with the service. Public workflows run exclusively on GitHub-hosted machines.

This requires [platform-specific identity and recovery tests](credential-separation.md#what-needs-a-real-machine). A successful IPC call, a VM boundary or a private repository alone cannot establish isolation.

## ADR-003. Keep development tooling outside the planner's dependency graph

An offline build from a cold checkout should not need a desktop SDK or HTTP client. The root Cargo workspace contains the planner, the guard library, the [selector library](selector.md) and the [supervisor library](host-supervisor.md). None has external dependencies. A [separate workspace](../tools/dependencies/Cargo.toml) owns integration experiments and its own lockfile. The [GitHub client](#adr-008-keep-the-github-client-in-its-own-workspace) is a third workspace.

This creates three dependency graphs to audit. Check all of them and prepare the dependencies before running offline tests. Moving a development dependency into a product target requires a separate review of the interface, supported platforms and cold-cache behavior.

## ADR-004. Put trust and secrecy checks in their own library

The host service will need to refuse untrusted requests, separate work areas, limit a worker's environment and redact output. Inside the planner, these rules would mix credentials with a pure calculation. Inside the development workspace, they would be test code that no product can use.

Keep them in [one crate](../crates/guard/src/lib.rs) of the root workspace, with a module for each concern and no external dependency or unsafe code. The crate does not depend on the planner. It has its own small types for operating system and architecture.

The standard offline checks cover every crate in the root workspace. The caller still has to supply verified facts, open the vault, create directories and enforce permissions. Two sets of platform types need a conversion where the service uses both.

## ADR-005. Trust everyone who can push to an allowed repository

A list of approved people would need upkeep and could disagree with GitHub's own access settings. Repository visibility and a branch in the same repository do not prove who wrote a change, but only an account with write access can push that branch.

Admit `push`, `pull_request` and `workflow_dispatch` from repositories that the policy lists by ID, if they are private and the head is in the same repository. Refuse public and internal repositories, forks and every bot. Apply this to the pull request author, the original actor and whoever started a rerun. Do not keep a list of people.

Write access to an allowed repository therefore grants the ability to run code on the local machines. Review that access before listing a repository and whenever its members, teams, deploy keys or apps change. A bot that acts through a person's account looks like that person.

## ADR-006. Let a saved record decide whether the slot is free

A lock shows that a supervisor runs. It disappears with a crash, while the worker can continue. GitHub's listing shows registrations of one repository, and it can be incomplete or unavailable. Neither proves that a machine is free.

Save a record before every action and free the slot only after the worker, the registration and the work area are confirmed gone. Use a small text format of our own with a version and a checksum. JSON would bring the first external dependency into the root workspace, and a database is too much for one record. Never recreate a missing, damaged or newer record automatically.

Register before a job is known, because the selector chooses only runners that are online. Compare the destination with the policy before the management credential is read, and make no exception for a cleanup. GitHub tells only with that credential whether the repository is private, so check this next, right before each registration and label. Check the job in the runner's hook. A refused job fails instead of moving to a hosted runner.

Recovery can therefore need a person. One damaged file, an unknown registration or a repository that was deleted from the policy too early closes the machine until someone finds out what still exists. A later change of the format needs a migration.

## ADR-007. Build the selector from source in a reusable workflow

The selector needs a credential that the jobs of the caller must not see. An action would run inside a job of the caller. A published binary would need signing, a release process and a second version to pin.

Offer a reusable workflow with its own job and rights. Each call builds the program from the revision of the workflow itself, so one commit SHA pins both. The program uses only the root workspace and the `curl` and `jq` of a fixed runner image.

Every call pays for a checkout and a build. Both stay outside the time limit of the selection. A call stops without a decision if the build breaks, and a caller in automatic mode then uses hosted runners. Review the runner image before changing it, because the tools come from there.

## ADR-008. Keep the GitHub client in its own workspace

The supervisor needs HTTPS and JSON to register a runner. Writing either one ourselves would put our own parser and encryption setup in front of the management credential. Adding packages to the root workspace would end its offline build from a cold checkout.

Put the client in [a workspace for product code](../services/github/Cargo.toml) with its own lockfile. Allow `reqwest` with its blocking client, JSON and the system's TLS library, and `serde` with `serde_json`. Leave every other feature off. The root workspace does not know this workspace. A new direct dependency needs another decision.

Identify a repository by its ID and take its name from the caller. GitHub also answers requests with the ID in the path, but does not document them. The price is one more request before a listing and a removal, and a rename that stops the slot until someone corrects the name.

The system's TLS library differs between platforms and follows the system's settings. On Linux, a build needs the OpenSSL headers. Real certificates are not covered by the synthetic tests.

## ADR-009. Compare the results inside the caller's required job

The selector cannot see whether the calling workflow has a job for each check. A script copied into each repository would drift. A second reusable workflow would change the name of the required check, because GitHub adds the name of the calling job.

Offer an action that runs as a step of the caller's own required job. [ADR-007](#adr-007-build-the-selector-from-source-in-a-reusable-workflow) rejected an action for the selector because of its credential. This one has none and needs no build. Take the expected checks from the configuration and not from the routes, which are missing if the selection stopped. Count a part of a split only if the part itself reported its check.

Give no tool the right to cancel or rerun a workflow. A person does both, after the [recovery guide](recovery.md) has ruled out a started job, a cancellation and a newer commit.

A check that does not start can therefore wait until somebody looks. A wrong entry in the list of unneeded checks hides a missing one. Callers have to update the pinned commit to get a corrected rule.
