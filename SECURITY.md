# Security

The current prototype consists of offline libraries for placement, for trust and secrecy checks and for route selection. They need no tokens and open no credential store. The public CI runs on GitHub-hosted runners with read-only repository contents and no persisted checkout credentials.

Keep public and untrusted workflows off personal machines. Restrict any future local pilot to trusted workflows in a dedicated private repository. Everyone who can push a branch there is trusted to run code on the local machines, so grant write access only to people you would give that ability. Requests from forks and bots must never reach them. Repository visibility alone does not establish trust. Never run pull request code in a privileged selector or expose management credentials to build steps.

## Reporting a problem

Please do not post sensitive details, credentials or exploitable examples in public issues. If **Report a vulnerability** is available under the repository's Security tab, use it. Otherwise, request a private contact channel in an issue without describing the vulnerability. Revoke any exposed credentials at their source. The [proposed recovery order](docs/credential-separation.md#revoke-and-recover) covers registrations that depended on them.
