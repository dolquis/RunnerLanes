# Account separation and credential recovery

This guide is for adapter authors. The [guard library](#implemented-checks) implements the offline checks. The accounts, vaults, guest arrangements and recovery steps are proposals. Nothing in the repository creates accounts or stores credentials. The [GitHub client](host-supervisor.md#talk-to-github) can register runners, but no program uses it. The [control plane](control-plane.md) defines the principals, local protocol and admission rules. This guide adds what each principal can read on each operating system, how to check it, and how to recover after a credential is revoked.

Account names such as `rl-manage` are synthetic. An administrator or root user on the machine can defeat every boundary below, so no job may run with those rights.

## Permissions by principal

| Principal | May do | May read | Must be refused | How to check |
| --- | --- | --- | --- | --- |
| Hosted selector | List runners for allowed repositories | Its own read-only credential, held by GitHub for the trusted workflow, and sanitized inventory | Registration, removal, any credential stored on a host | Compare the token's granted permissions with the endpoint list. Send a registration request to a mock API and expect a refusal |
| Host supervisor, `rl-manage` | Create one just-in-time registration, remove a registration it owns, drain and reconcile | The management credential in its own vault, ownership records, job metadata needed for reconciliation | Running repository code, reading job workspaces as input, passing its credential to a child | Inspect the child's account, environment, arguments and open handles with a synthetic credential loaded |
| Execution user, `rl-exec` | Run one assigned job in its own work area | The job's inputs and the registration material for its own runner | The vault, control endpoint, ownership records, personal profiles and other work areas | Attempt each read from a synthetic job and record the refusal |
| Guest user | Run one assigned job inside the guest | The same as the execution user, limited to the guest | Host drives, host processes, agent sockets and every management credential | List mounts, environment and sockets inside the guest, then attempt host access |
| Local operator | Pause, resume, select a validated profile, request repair | Sanitized state and reason codes | Credential values, arbitrary commands, caller-selected destinations | Call each operation from an authorized and an unauthorized account |

GitHub separates these rights. Listing repository runners needs the `Administration` permission at read level. Creating a just-in-time configuration, creating a registration or removal token, and deleting a runner need write level ([permission table](https://docs.github.com/en/rest/authentication/permissions-required-for-fine-grained-personal-access-tokens)). Use two credentials. Read level still covers other administrative settings, so limit the selector's credential to the repositories it serves.

GitHub [withholds Actions secrets](https://docs.github.com/en/actions/reference/workflows-and-actions/events-that-trigger-workflows) from fork pull requests and treats Dependabot pull requests the same way. [Dependabot secrets](https://docs.github.com/en/code-security/dependabot/working-with-dependabot/automating-dependabot-with-github-actions) are a separate store. Never put a RunnerLanes credential there. These defaults do not replace the [trust checks](#implemented-checks). The selector checks the whole request before it reads its inventory credential. Until then, it looks up facts with the job's own token only. The supervisor has no request yet. It compares the destination with the policy, reads its credential and then checks that the repository is private.

## What a job can always read

The official runner and the job's steps share one account. The runner writes `.runner`, `.credentials` and `.credentials_rsaparams` under [its own root directory](https://github.com/actions/runner/blob/main/src/Runner.Common/HostContext.cs). Treat this material as readable by the job. Separation limits what is there to read.

- Give a worker a just-in-time configuration. A registration token can register further runners [for one hour](https://docs.github.com/en/rest/actions/self-hosted-runners), so it stays with the supervisor.
- A just-in-time runner [performs at most one job](https://docs.github.com/en/actions/reference/security/secure-use) before GitHub removes it. Reusing the machine can still expose what an earlier job left behind. Clean the work area and check for surviving processes before the next registration.
- Hand the configuration over on standard input to a small launcher in the worker's account. The runner accepts its options through [`ACTIONS_RUNNER_INPUT_` variables](https://github.com/actions/runner/blob/main/src/Runner.Listener/CommandSettings.cs), which keeps the value out of the argument list. Set the variable only on the runner process.

## Implemented checks

The [guard library](../crates/guard/src/lib.rs) works on values that its caller supplies. The [selector library](selector.md) calls its trust module, and the program of the selector workflow does so before it reads the inventory token. The [supervisor library](host-supervisor.md) compares every destination with the policy, checks the repository before each registration and hands over the configuration. The [GitHub client](host-supervisor.md#talk-to-github) opens the supervisor's vault for each operation. The workflow and the client are tested with synthetic data only, and no running service uses the supervisor library yet.

| Module | What it decides | What the caller must do |
| --- | --- | --- |
| [`trust`](../crates/guard/src/trust.rs) | Whether a request may reach the vault. Reading the vault needs the result of an accepted request, so evaluate each request again. Local-only mode passes the same checks. Hosted-only and unknown modes are refused. Three more checks cover a runner that is registered before its job is known. The first compares the API and the repository with the policy and opens the supervisor's credential. The second needs the repository's visibility, which GitHub tells only with that credential, and allows a registration. The third takes the assigned job | Take the facts from GitHub. Treat a refusal as no local capacity and leave the hosted route to the selector. Call the job check [from the runner's hook](host-supervisor.md#check-the-assigned-job) |
| [`workspace`](../crates/guard/src/workspace.rs) | Relative cache and work paths from the repository ID, trust domain, slot, native or guest worker, OS, architecture and toolchain. A work path also ends in a number for that worker | Choose a number that was never used on the host. Create the work directory and fail if it exists. Set ACLs and refuse links |
| [`environment`](../crates/guard/src/environment.rs) | The worker's complete environment from named rules. Common path and account names need fixed values. A guest inherits nothing. Names that suggest a credential and values that contain a registered secret are refused | Choose the rules for each platform, check that no other inherited value points at the management account and supply the execution account's paths |
| [`handoff`](../crates/guard/src/handoff.rs) | Delivery of one just-in-time configuration over standard input, and the start of the runner process with it. Text that does not start like an encoded JSON object is refused, which excludes registration tokens. A separate entry also sets the job-started hook, because the environment rules refuse its variable | Run a launcher in the worker's account and close the stream |
| [`secrecy`](../crates/guard/src/secrecy.rs) | Replacement of registered secrets in text and streams, and a scan that reports only the output's name and position | Register every secret, give each stream its own writer and call `finish` when that stream ends |

A request is admitted only for `push`, `pull_request` or `workflow_dispatch` in a listed private repository, with its head in the same repository. A bot as author, actor or rerun initiator refuses it, and so does any missing fact. There is no list of people. [Everyone who can push](decisions.md#adr-005-trust-everyone-who-can-push-to-an-allowed-repository) to that repository can run code under `rl-exec`. Write access to the repository is part of this boundary.

The work number is not GitHub's runner ID. The call that [creates a just-in-time configuration](https://docs.github.com/en/rest/actions/self-hosted-runners) takes the work folder and returns the runner ID, so the folder must be named first. Save both numbers in the ownership record. Ownership checks use the runner ID.

Keep the root of the work area short on Windows. A path has [at most 260 characters](https://learn.microsoft.com/en-us/windows/win32/fileio/maximum-file-path-limitation), including the final null, unless the system and the program both enable long paths. Labels can have 40 characters each, and the longest relative work path has 193. That leaves 66 for the root, the separators and the files of the job, which is too little for most builds. With three labels of 10 characters and a root of 20, the full work path has at most 124 characters, and 135 remain for a separator and the files.

Checks on variable names have limits too. They refuse whole words such as `TOKEN` or `KEY` between underscores. Names such as `GH_PAT`, `NPM_AUTH` and `APIKEY` pass. A value under such a name is refused only if it contains a registered secret.

Redaction has limits. It finds the exact value and its base64 form, with any character percent-encoded or JSON-escaped. It misses hexadecimal, UTF-16, line-wrapped base64, text escaped twice, compressed, encrypted or hashed forms and most fragments. It also misses the decoded content of a just-in-time configuration, which includes the runner's own credentials. Never decode one for a log or diagnosis. It cannot clean a memory dump. Keep free text out of replies and diagnostics, and treat redaction as a second check.

The tests start real child processes with synthetic values and use buffers for IPC, logs, diagnostics and crash records. They do not cover a real pipe, service log, crash handler or vault.

## Windows

| Boundary | Proposed arrangement | Reason |
| --- | --- | --- |
| Management account | A service under a dedicated [virtual account](https://learn.microsoft.com/en-us/windows-server/identity/ad-ds/manage/understand-service-accounts). Avoid [LocalSystem](https://learn.microsoft.com/en-us/windows/win32/services/localsystem-account) | A virtual account needs no managed password. LocalSystem carries administrator membership and debug rights |
| Vault | Credential Manager or user-scoped DPAPI in the management account | `CredRead` uses the [current token's logon session](https://learn.microsoft.com/en-us/windows/win32/api/wincred/nf-wincred-credreadw). Never set [`CRYPTPROTECT_LOCAL_MACHINE`](https://learn.microsoft.com/en-us/windows/win32/api/dpapi/nf-dpapi-cryptprotectdata), which lets any user on the computer decrypt |
| Execution account | A separate standard local user with its own profile and work area | Different accounts have different vaults and can be denied by file ACLs |
| Starting the worker | Pass an explicit environment block. Inherit only a [listed set of handles](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-updateprocthreadattribute) | With a null block, [the child receives the service's environment](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-createprocessasuserw) |
| Worker lifetime | Put the worker in a job object without breakaway | Children [join the job by default](https://learn.microsoft.com/en-us/windows/win32/procthread/job-objects), so worker exit can be confirmed. Closing the last handle must not kill a busy worker during an ordinary stop |
| Control pipe | Explicit security descriptor, `PIPE_REJECT_REMOTE_CLIENTS` and [`FILE_FLAG_FIRST_PIPE_INSTANCE`](https://learn.microsoft.com/en-us/windows/win32/api/namedpipeapi/nf-namedpipeapi-createnamedpipew) | The [default descriptor](https://learn.microsoft.com/en-us/windows/win32/ipc/named-pipe-security-and-access-rights) grants read access to Everyone and the anonymous account |
| Peer identity | Impersonate the client, check the result, read its identity, then revert before any other work | If impersonation fails, later calls [run as the service](https://learn.microsoft.com/en-us/windows/win32/api/namedpipeapi/nf-namedpipeapi-impersonatenamedpipeclient). Refuse the request |
| Desktop | The tray client runs in the user's session and talks to the pipe | Services [cannot interact with the desktop](https://learn.microsoft.com/en-us/windows/win32/services/interactive-services). Jobs that need one require a separate logon design |
| Crash records | Leave local dumps disabled for the service, or restrict the folder to the management account | [Local dumps](https://learn.microsoft.com/en-us/windows/win32/wer/collecting-user-mode-dumps) are off by default. A dump holds process memory, which text redaction cannot clean |

## macOS

| Boundary | Proposed arrangement | Reason |
| --- | --- | --- |
| Management account | A LaunchDaemon whose `UserName` is the management user | `launchd` [runs as root](https://developer.apple.com/library/archive/technotes/tn2083/_index.html) when the key is absent |
| Vault | A file-based keychain reserved for the management user | A daemon [cannot use the data protection keychain](https://developer.apple.com/documentation/technotes/tn3137-on-mac-keychains), which exists only in a user login context |
| Execution account | A second LaunchDaemon with its own `UserName`, home and work area | Child processes [inherit the parent's bootstrap reference](https://developer.apple.com/library/archive/technotes/tn2083/_index.html). A separate job avoids deriving the worker from the management process |
| Environment | Set only approved values. Keep secrets out of the property list | `EnvironmentVariables` adds to the job's environment and is stored as text ([manual page mirror](https://keith.github.io/xcode-man-pages/launchd.plist.5.html)) |
| Worker lifetime | Track the process group and confirm that it is empty | `launchd` kills the remaining group when a job dies unless `AbandonProcessGroup` is set. A process that changed groups needs its own check |
| Control socket | A Unix socket in a directory owned by the management user, with a restrictive mode set at creation | The path and mode control who can connect |
| Peer identity | Read the effective user with `getpeereid` for every connection | The kernel reports the identity [captured at connect time](https://github.com/apple-oss-distributions/xnu/blob/main/bsd/man/man4/unix.4). Close the connection when the request ends |
| Property lists | Root-owned and not writable by either service account | A writable definition would let a worker replace the management program |

## Guests

A guest gets the just-in-time configuration for its own runner and nothing else from management. The supervisor creates the configuration on the host and writes it to the launcher's standard input through the guest's command channel. The guest never calls the registration API.

| Guest | Boundary to set | Why the default is insufficient |
| --- | --- | --- |
| WSL2 | Register the distribution under a guest owner account. Keep it apart from the management, native execution and personal accounts | A distribution [belongs to one Windows user](https://learn.microsoft.com/en-us/windows/wsl/setup/environment), who can open it as root. File access from Linux [uses that user's Windows permissions](https://learn.microsoft.com/en-us/windows/wsl/enterprise) |
| WSL2 | Disable `automount`, `interop` and `appendWindowsPath` in the dedicated distribution | All three are [enabled by default](https://learn.microsoft.com/en-us/windows/wsl/wsl-config) |
| Lima VM | Run it from a guest owner account in [plain mode](https://lima-vm.io/docs/config/plain/), created that way. Confirm that no host mount is present | The [default template](https://github.com/lima-vm/lima/blob/master/templates/default.yaml) mounts the home directory read-only. Plain mode cannot be enabled on an existing instance |
| Lima VM | Keep SSH agent forwarding off and forward no development sockets | Forwarding is off by default, but a shared template can turn it on |

## Revoke and recover

Follow this order for a suspected leak, a lost host or a registration that no longer matches its worker. Start steps 1 and 2 together. Neither waits for the other, and revocation does not wait for a drain. From step 3 on, each step needs the evidence from the ones before it.

1. **Close admission.** Stop advertising every slot the credential could reach. An ordinary drain lets the current job finish. If the job itself is suspect, an authorized operator cancels it and confirms that it stopped.
2. **Revoke at the source.** Delete a leaked [GitHub App private key](https://docs.github.com/en/apps/creating-github-apps/about-creating-github-apps/best-practices-for-creating-a-github-app) after adding its replacement to the app, and [revoke live installation tokens](https://docs.github.com/en/rest/apps/installations). Removing one token leaves the key usable. For leaked just-in-time material, remove that exact registration. GitHub can refuse this while the runner has a job. A runner controller in its `actions` organization [records a 422 response](https://github.com/actions/actions-runner-controller/blob/master/controllers/actions.summerwind.net/runner_graceful_stop.go) for that case, which the API reference does not explain. Then an authorized operator cancels the job. Confirm that it stopped and that the registration is gone, and remove the registration if it remains. Save that confirmation with the ownership record. If the management credential is revoked too, it can no longer remove the registration. Then remove and confirm it right after step 3 with the replacement, or have an authorized operator do so under separate authority.
3. **Store the replacement** in the management vault only. The revoked credential can no longer query or remove registrations. Skip this step if the management credential was not revoked.
4. **Establish ownership.** Match GitHub's runner ID for the registration, the repository, process identity with its start time and account, and the slot's ownership record. A matching name proves nothing. GitHub no longer lists a registration that was removed because its configuration leaked. For that one, accept the saved ownership record and the saved confirmation of removal in place of GitHub's entry.
5. **Retire what is owned.** Confirm that the worker and its children exited, then remove the registration by ID if it still exists. Clean the work area. Discard the cache if the job or its account is suspect.
6. **Register again** under a new name. Confirm exactly one registration for the slot. Never replace an existing runner that has the same name.
7. **Reopen admission** after the [admission checks](control-plane.md#admission-and-recovery) pass.

If the evidence is missing or contradictory, keep admission closed and do not go on to the next step. Unconfirmed revocation never reopens admission or delays its closing. Report a bounded reason and leave the process, registration and files untouched. Only an authorized operator can resolve an unknown owner.

### Worked cases

Slot `slot-a`, registrations `101` and `102` and the accounts are synthetic. The cases check the written order. They do not exercise a running service.

| Evidence | Decision |
| --- | --- |
| Revocation of the credential cannot be confirmed | Close admission anyway and keep it closed. Stop at step 2 and retry or escalate the revocation |
| The credential is revoked and its replacement is stored. Record, process and registration `101` agree, and the worker is busy | Keep admission closed and wait. After exit, remove `101`, register once and reopen |
| The credential is revoked and no replacement is stored | Keep admission closed and stop at step 3. Ownership cannot be checked against GitHub |
| Only the configuration for `101` leaked, and GitHub refuses to remove `101` during a job | Keep admission closed. An authorized operator cancels the job. Confirm that it stopped and that `101` is gone, and save the confirmation. Skip step 3. At step 4, use the ownership record and that confirmation |
| A lost host exposed both the management credential and the configuration for `101` | Keep admission closed and revoke the credential. Store the replacement at step 3, then remove `101` and save the confirmation before step 4. An authorized operator with separate authority can remove `101` earlier |
| The record names `101`. GitHub lists `101` and no process exists | Confirm that no child survives and that GitHub does not report the runner busy. Then remove `101` and continue |
| The record names `101`. GitHub lists `102` with the same runner name | Stop at step 4. Remove neither registration |
| A worker runs under `rl-exec`, but the ownership record is missing | Stop at step 4. Do not kill the process |
| The process ID matches the record, but the start time differs | Treat the process as unrelated and the recorded worker as unproven. Stop at step 4 |
| `101` was removed and the connection dropped before the new registration was confirmed | Query for the new name first. Adopt it only if its ID matches the response that was saved. Otherwise stop at step 6 |
| The guest stopped, but the host still holds its slot | Keep native admission closed until the guest's worker and registration are both accounted for |

## What needs a real machine

Documents and synthetic tests cannot settle these points. Check them on disposable, explicitly authorized machines before an adapter depends on them.

| Area | Open check |
| --- | --- |
| Windows accounts | Whether a virtual account can use Credential Manager or DPAPI across restarts, and which privileges it needs to start a process as another user |
| Windows files | Effective ACLs on the vault, work area, cache, runner directory and ownership records, including reparse points |
| Windows sessions | Behavior at logoff, restart and for jobs that need an interactive desktop |
| macOS keychain | How a non-root daemon creates and unlocks its keychain after a restart, and whether the execution user is refused |
| macOS processes | Group cleanup, wake behavior, and where crash reports for the daemon are written and who can read them |
| WSL2 | Whether the guest owner can run a distribution without an interactive logon, and the effect of each `wsl.conf` setting |
| Lima | Actual mounts, sockets and forwarded ports in plain mode, and who can read the VM's disk on the host |
| GitHub | Whether a running worker finishes after the management credential is revoked, how long a removed registration can still act, and how removal responds while a job runs |
| Handoff | Whether the runner accepts a configuration returned by GitHub through the launcher, and whether any process other than the runner can read it |
| Outputs | Whether the service log, real IPC replies and operating system crash records stay free of a synthetic secret |
| Peer checks | Refusal of the execution and guest accounts on the real pipe and socket |
