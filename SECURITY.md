# Security

The current prototype consists of offline libraries for placement, for trust and secrecy checks, for route selection and for [owning a machine's single slot](docs/host-supervisor.md). They need no tokens and open no credential store.

A separate [GitHub client](docs/host-supervisor.md#talk-to-github) can register and remove runners for the slot library with a credential that its caller supplies. It is tested with synthetic data only. No program uses it, and there is no operating system adapter. Do not connect it to a real runner before the [job check](docs/host-supervisor.md#check-the-assigned-job) is installed.

The prototype also has a [reusable workflow](docs/selector.md#how-the-token-is-protected) for private repositories. It is tested with synthetic data only. It uses two tokens. The job's own token looks up the run and the repository. The caller supplies a second, read-only token for the runner list, and the workflow uses it only after it has admitted the request. The [action](docs/selector.md#require-every-check) that compares the results has no token. No part of the prototype can cancel or rerun a workflow.

The public CI runs on GitHub-hosted runners with read-only repository contents and no persisted checkout credentials.

Keep public and untrusted workflows off personal machines. Restrict any future local pilot to trusted workflows in a dedicated private repository. Everyone who can push a branch there is trusted to run code on the local machines, so grant write access only to people you would give that ability. Requests from forks and bots must never reach them. Repository visibility alone does not establish trust. Never run pull request code in a privileged selector or expose management credentials to build steps.

## Reporting a problem

Please do not post sensitive details, credentials or exploitable examples in public issues. If **Report a vulnerability** is available under the repository's Security tab, use it. Otherwise, request a private contact channel in an issue without describing the vulnerability. Revoke any exposed credentials at their source. The [proposed recovery order](docs/credential-separation.md#revoke-and-recover) covers registrations that depended on them.
