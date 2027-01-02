# Select routes on a hosted runner

This guide is for people who call the [reusable workflow](../.github/workflows/select.yml) or change the code behind it. The workflow builds a [small program](../crates/selector/src/bin/runnerlanes-select/main.rs) that asks GitHub for the facts and the runners. The [selector library](../crates/selector/src/lib.rs) makes every decision. All of it is tested with synthetic data only. [Some behavior of the real service](#limits) is still unconfirmed.

To use it, [store the configuration and a token](#set-up-a-repository), then [call the workflow](#call-the-workflow).

## What the library decides

The library takes a trust request, the trusted configuration and the replies to a runner listing. It returns the next step: request one page, wait, or finish. It has no clock, network access or credential. The caller performs each step and reports the elapsed time, measured on one monotonic clock from the start of the selector's work. Diagnostic output of its types omits machine names, labels and runner IDs.

1. The [guard library](credential-separation.md#implemented-checks) evaluates the request first. A refused request never leads to a page request, so the credential stays untouched.
2. One listing serves the whole batch. The limits on requests and waiting are the same for one check and for many.
3. The [planner](architecture.md#checks-with-a-policy) places the checks in automatic mode. Local-only mode adds the queueing described below.

Each result holds a check ID, a candidate or fallback ID from the policy, and one reason. IDs are limited to 64 ASCII letters, digits, dots, underscores and hyphens, so they cannot break a workflow output. Text from a reply never reaches a result.

## Recognize a candidate

The trusted configuration binds each policy candidate to one repository ID, one physical machine, a purpose label and an acceptance label. Labels that GitHub adds by itself, such as `self-hosted`, `Windows` or `X64`, are rejected for both. The library does not see which repositories the guard allows, so the program checks that every repository in a binding is on that list. A registration offers a candidate only if all of these hold.

| Fact | Source |
| --- | --- |
| Repository | The listing of the repository that the guard admitted |
| Operating system | The runner's `os` field |
| Architecture | A label of type `read-only`. The listing has no architecture field |
| Purpose and acceptance | Whole label names. Labels are [case-insensitive](https://docs.github.com/en/actions/how-tos/manage-runners/self-hosted-runners/apply-labels) |
| Availability | `online`. Automatic mode also requires that no registration of the machine is busy |
| Age | At most five seconds according to the response's own date. An unknown age is refused, and so is a date more than a second ahead of the runner's clock |

The purpose label names one environment of one machine. Keep it on a closed runner and remove only the acceptance label. Two online registrations for one candidate make the listing ambiguous, even if one of them is closed. An idle offline registration beside an online one has no effect. If it is the only one, the candidate counts as offline rather than missing. A busy registration occupies its machine even while it is offline.

A registration can never be chosen if its system or architecture is unknown or fits no candidate with its purpose label. It still counts as present, and as busy if it is, for every candidate in the repository with that label. Use a different purpose label for each environment to limit this to one candidate.

A listing counts only if every page arrived, no runner repeats and every page reports the same total. More than three pages of 100 runners are refused.

## Modes

| Situation | `auto` | `hosted_only` | `local_only` |
| --- | --- | --- | --- |
| Request refused by the guard | Hosted, no listing | Hosted, no listing | Fails |
| Listing unreadable or ambiguous | Hosted | No listing | Fails |
| Too few free machines | Another free machine, then hosted | No listing | Queues behind other work |
| Runner missing, offline or closed | Hosted, after a short wait if it is only missing | No listing | Waits, then fails |
| Check without local candidates in the policy | Hosted | Hosted | Hosted |
| Check whose candidates do not fit it or belong to another repository | Hosted | Hosted | Fails before the listing |

An unknown mode or an invalid configuration fails in every mode. The caller must never turn such a failure into hosted routes. A selection that stops before any decision is different. [The caller tells the two apart](#call-the-workflow).

### Time limits

Automatic mode ends within four seconds. They begin with the trust request and include its lookup. Starting the hosted runner, the checkout and the build come before them and are not included. Reading the event and the configuration counts too. Both steps of the workflow read the configuration. If either step cannot finish that in time, it knows no fallback and stops without a result. This includes a second step that starts after the four seconds. [The caller then uses the fallbacks](#call-the-workflow). Every other timeout sends all checks to hosted. A page request gets at most two seconds. A failed request is not repeated, because GitHub asks clients to wait [far longer than this budget](https://docs.github.com/en/rest/using-the-rest-api/rate-limits-for-the-rest-api) after a rate limit. The library lists again only if a runner has no registration at all and its return would add a local check. It does so at most twice, one second apart, and only if at least half a second would remain for the request. It does not wait for a runner that would only help a check with a higher priority. If a repeat fails, the whole batch goes to hosted. The same happens if the wait overruns and leaves less than half a second for the repeat. The listing before it may already be wrong.

Local-only mode lists every five seconds up to a limit in the trusted configuration. The default is 40 seconds and the maximum is 60. It stops early if less than half a second would remain for the next request. An unreadable listing fails at once.

### Queue in local-only mode

Local-only mode may choose a busy runner and may give one runner several checks. GitHub then queues them. It picks one environment per machine, so native and guest runners do not work at the same time for one batch. A busy machine keeps the environment it is running. If a check needs the other environment, the mode waits for it.

Among the possible placements, the one that gives the most checks an idle runner wins. Ties go to the placement whose checks have the higher priorities, then to earlier checks of equal priority, then to the order of the bindings. The other checks join the machine with the least work, higher priorities first.

The search tries every combination of environments. It accepts at most 4096, which is twelve machines with two environments each. A larger configuration fails in this mode only. The time limits do not include the search itself. Forty checks on twelve such machines took about half a second in a release build on one desktop computer.

## Reasons

| Code | Meaning |
| --- | --- |
| `assigned`, `no_candidate`, `not_accepting`, `slot_taken`, `ambiguous_inventory`, `hosted_only` | The [planner's reasons](architecture.md#checks-with-a-policy). `ambiguous_inventory` also covers registrations that cannot be told apart |
| `queued` | Local-only mode placed the check behind other work. Starting can take long without any fault |
| `not_private`, `foreign_head`, `automation` and the other [guard codes](../crates/guard/src/trust.rs) | The request may not use local machines |
| `access_denied`, `rate_limited`, `unavailable`, `timed_out` | The listing, or the lookup before it, could not be fetched. `access_denied` also covers a missing or expired token |
| `malformed`, `stale` | The listing, or the lookup before it, arrived but proves nothing. Both must be at most five seconds old |
| `incomplete` | The listing arrived, but runners are missing or repeated, the totals disagree, or there are more than 300 runners |

Local-only mode can also fail with `unplaceable`, `local_unavailable` or `too_many_combinations`. `unplaceable` means that the checks would not fit even if every machine were idle. This includes a check whose candidates all have the wrong system or capabilities or belong to another repository. `local_unavailable` means that the wait ended. Every mode can fail with `unknown_mode` or `invalid_config`. For the latter, the job log names the position of the first problem.

## Set up a repository

Do this once in every private repository that uses the workflow. The names are examples.

1. Create a [fine-grained personal access token](https://docs.github.com/en/authentication/keeping-your-account-and-data-secure/managing-your-personal-access-tokens) for this repository only. Give it `Administration` at read level, no other optional permission, and an expiry date. Save it as the repository secret `RUNNERLANES_INVENTORY_TOKEN`.
2. Write the configuration as JSON. Save it on one line as the repository variable `RUNNERLANES_CONFIG`. `jq -c . config.json` prints that line.
3. Save `auto` as the repository variable `RUNNERLANES_MODE`.
4. Never give a local runner the label of a hosted one, such as `ubuntu-24.04`. GitHub could then send it the `select` job or a fallback. The `select` job stops in its first step if it is not on a GitHub-hosted runner, but by then the job has already reached the local machine. Your own fallback jobs have no such check.

A variable stays outside pull requests, but GitHub keeps no history or review of its changes. Repositories that share machines each need their own copy, so update all of them together.

The token belongs to one person. It stops working when it expires or when that person loses access. Automatic mode then uses hosted runners for every check and shows a warning with `access_denied`. To renew it, create a new token with the same limits, replace the secret, run a workflow and confirm that the warning is gone. Then delete the old token.

This configuration has one machine, one fallback and three checks. The last two are parts of one test suite.

```json
{
  "version": 1,
  "repositories": [{ "id": 7, "trust_domain": "example" }],
  "candidates": [
    {
      "id": "pc-linux",
      "target": "linux-x64",
      "repository": 7,
      "machine": "pc",
      "purpose": "pc-wsl",
      "acceptance": "open"
    }
  ],
  "fallbacks": [{ "id": "hosted-linux", "target": "linux-x64" }],
  "checks": [
    {
      "id": "linux",
      "target": "linux-x64",
      "candidates": ["pc-linux"],
      "fallback": "hosted-linux",
      "priority": 1
    },
    { "id": "tests-1", "target": "linux-x64", "candidates": ["pc-linux"], "fallback": "hosted-linux" },
    { "id": "tests-2", "target": "linux-x64", "candidates": ["pc-linux"], "fallback": "hosted-linux" }
  ],
  "runs_on": {
    "pc-linux": ["self-hosted", "pc-wsl", "open"],
    "hosted-linux": "ubuntu-24.04"
  }
}
```

- `target` is `windows-x64`, `macos-arm64`, `linux-x64` or `linux-arm64`.
- `repositories` lists what the guard allows. `trust_domain` is a lowercase name.
- Candidates, fallbacks and checks can have `capabilities`, a list of names. `priority` is 0 to 255 and defaults to 0. `local_wait_seconds` at the top level changes the wait of local-only mode. It is a whole number from 4 to 60.
- `runs_on` needs one entry for each candidate and fallback, under the same ID. A candidate's entry must hold exactly three labels in any order: `self-hosted` and its `purpose` and `acceptance` labels. The selector does not check any other label, and a job that asks for a missing one waits without a runner. To separate runners with a special capability, such as a GPU, give them their own `purpose` label. A fallback's entry must contain no label of a local runner, including the default ones such as `linux` or `X64`. GitHub also gives a job to a local runner if the job does not ask for `self-hosted`.
- Two candidates of one repository need different `purpose` labels, even if their targets differ. A `purpose` label must also differ from every `acceptance` label in that repository. Candidates can share an `acceptance` label, and different repositories can use the same labels.
- Candidate and fallback IDs must differ even if case is ignored, because GitHub ignores it when it looks up a name. Unknown fields are refused.

## Call the workflow

Pin the workflow to a full commit SHA. The selector is built from that same commit.

```yaml
jobs:
  select:
    permissions:
      actions: read
      contents: read
    uses: dolquis/RunnerLanes/.github/workflows/select.yml@<full commit SHA>
    with:
      mode: ${{ vars.RUNNERLANES_MODE }}
    secrets:
      config: ${{ vars.RUNNERLANES_CONFIG }}
      inventory_token: ${{ secrets.RUNNERLANES_INVENTORY_TOKEN }}

  # Always hosted, so it does not wait for the selection.
  lint:
    runs-on: ubuntu-24.04
    steps:
      - run: echo "the check"

  linux:
    needs: select
    if: ${{ !cancelled() && needs.select.outputs.failure == '' && (needs.select.outputs.routes != '' || vars.RUNNERLANES_MODE == 'auto') }}
    runs-on: ${{ fromJSON(vars.RUNNERLANES_CONFIG).runs_on[fromJSON(needs.select.outputs.routes || '{"linux":{"id":"hosted-linux"}}').linux.id] }}
    steps:
      - run: echo "the check"

  # One job for each part. All parts can start at the same time.
  tests:
    needs: select
    if: ${{ !cancelled() && needs.select.outputs.failure == '' && (needs.select.outputs.routes != '' || vars.RUNNERLANES_MODE == 'auto') }}
    strategy:
      fail-fast: false
      matrix:
        check: [tests-1, tests-2]
    runs-on: ${{ fromJSON(vars.RUNNERLANES_CONFIG).runs_on[fromJSON(needs.select.outputs.routes || '{"tests-1":{"id":"hosted-linux"},"tests-2":{"id":"hosted-linux"}}')[matrix.check].id] }}
    outputs:
      tests-1: ${{ steps.done.outputs.tests-1 }}
      tests-2: ${{ steps.done.outputs.tests-2 }}
    steps:
      - shell: bash
        env:
          INDEX: ${{ strategy.job-index }}
          TOTAL: ${{ strategy.job-total }}
        run: echo "part $((INDEX + 1)) of $TOTAL"
      - id: done
        shell: bash
        env:
          CHECK: ${{ matrix.check }}
          TOTAL: ${{ strategy.job-total }}
        run: echo "$CHECK=$TOTAL" >> "$GITHUB_OUTPUT"

  # Waits for another check, so it is not part of the selection.
  package:
    needs: linux
    if: ${{ !cancelled() && needs.linux.result == 'success' }}
    runs-on: ubuntu-24.04
    steps:
      - run: echo "the check"

  required:
    needs: [select, lint, linux, tests, package]
    if: always()
    runs-on: ubuntu-24.04
    steps:
      - uses: dolquis/RunnerLanes/.github/actions/require@<full commit SHA>
        with:
          needs: ${{ toJSON(needs) }}
          mode: ${{ vars.RUNNERLANES_MODE }}
          checks: ${{ join(fromJSON(vars.RUNNERLANES_CONFIG).checks.*.id, ' ') }}
          hosted: lint package
```

The checks in the configuration are [one batch](architecture.md#how-a-batch-is-placed) that can start together, so their jobs need only `select`. Keep a job that waits for a check out of the configuration and run it on a hosted runner. In the batch, it would hold a place on a machine while it waits, and its route would be old when it starts.

Give a job that waits for a check a condition like the one of `package`. Without it, GitHub [skips the job after a failure anywhere in its chain of `needs`](https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-syntax#jobsjob_idneeds). A failed `select` job would then skip `package` and fail `required`, although `linux` succeeded on its hosted fallback.

| Outputs of `select` | Meaning | What the caller does |
| --- | --- | --- |
| `routes` | Each check has a route, such as `{"linux":{"kind":"hosted","id":"hosted-linux","reason":"slot_taken"}}` | Run each check on the entry of `runs_on` for its `id` |
| `failure` | The configuration or the mode is wrong, or local-only mode found no placement. The value is a reason code | Run no check and fail `required` |
| Neither | The selection stopped before a decision, for example because the build or the runner failed | In automatic mode, run every check on its hosted fallback. In any other mode, fail |

The `select` job succeeds even if it reports a `failure`, because GitHub does not document that the outputs of a failed job arrive. Decide by the outputs, not by the job's result. A canceled run starts no replacement: `cancelled()` skips the checks, and `required` fails. `==` in an expression ignores case, so `required` compares the mode again.

If a check stays in the queue after the selection, follow the [recovery guide](recovery.md).

### Require every check

Make `required` the required check and keep its name when you change the workflow. GitHub can treat a [skipped job as no obstacle to merging](https://docs.github.com/en/pull-requests/collaborating-with-pull-requests/collaborating-on-repositories-with-code-quality-features/troubleshooting-required-status-checks), so the other jobs cannot take that role. If another job is already a required check, keep it as a named job. The parts of a matrix have other names.

The [action](../.github/actions/require/action.yml) compares the jobs in `needs` with the checks in the configuration. It has no credential, and it needs `bash` and `jq` on the runner. Pin it to the same commit as the workflow.

| What happened | `required` |
| --- | --- |
| Every check and every job in `hosted` succeeded once | Passes |
| A check failed, timed out or was canceled | Fails |
| A check was skipped | Fails, unless `unneeded` names it |
| The configuration has a check that no job covers, or a job covers a check that is not in the configuration | Fails |
| A split has no part, lacks one, repeats one or has one that failed | Fails |
| `select` reported a `failure`, or ended without a result outside automatic mode | Fails |
| `routes` names other checks than the configuration, for example because the configuration changed during the run | Fails |

- **Named job**: Give the job the ID of its check. Use only letters, digits, hyphens and underscores in such an ID, and begin it with a letter.
- **Split**: Give each part its own check in the configuration, so that the parts can go to different machines. The last step of each part sets one output. Its name is the check ID and its value is `strategy.job-total`. Declare every output at the job. A repeated part overwrites an output, so there are fewer outputs than parts and `required` fails. Take the part's number from `strategy.job-index`, as the example does, so that the parts always cover the whole suite.
- **`hosted`**: List the remaining jobs in `needs`, such as `lint` and `package`, separated by spaces. Leave out `select`, the named jobs and the jobs of splits, because `required` already knows them.
- **`unneeded`**: If a job decides which checks a change needs, pass the IDs of the others here, separated by spaces, and list that job in `hosted`. These checks may then be skipped or have no job, but they must not fail or be canceled. By default, no job may be skipped. If a whole split is skipped, name its parts and its job, such as `tests-1 tests-2 tests`. Also name a job from `hosted` that is skipped because it waits for one of these checks. An ID that is wrongly in this list hides a missing check, and nothing else reports it. The selector does not know this list and still gives these checks a route.

GitHub keeps the results of the other jobs if you rerun only some of them. `required` counts a success from an earlier attempt, because the run and its commit are the same.

The log of `required` shows the `needs` context. It contains `routes` with the IDs of candidates and fallbacks, which the summary of `select` shows as well. It does not contain the machine names and labels of the configuration. Do not use a name that should stay private as an ID.

## How the token is protected

| Step | Credential | What it does |
| --- | --- | --- |
| Checkout and build | None beyond the checkout itself | Takes this repository at the revision of the running workflow. It never checks out the caller |
| `admit` | The job's own token, with read access to runs and contents | Evaluates the request from the event. If that does not settle it, looks up the run and the repository, and evaluates again |
| `list` | The inventory token | Runs only after admission. Evaluates the request once more and lists the runners |

- Requests go only to `https://api.github.com`. Redirects, proxies and user settings of `curl` are off. A response can have at most 1 MiB.
- The token reaches `curl` through standard input. It is in no argument, file or environment of another program. Its format is not checked, apart from characters that could break out of the `curl` configuration. A value of less than eight bytes counts as missing.
- `jq` reduces each response to numbers, true or false, and short plain words. Anything else becomes a placeholder that matches no label. Messages from both tools are dropped.
- The configuration is passed as a secret only to keep machine names and labels out of the job log. The runner hides each line of a secret, which is why the configuration must be on one line.

## Limits

- A listing is not a reservation. Another run can choose the same machine before a job starts. It can even choose the other environment, and native and guest jobs then run at the same time. Queued checks widen this window, because the machine looks idle between two of them. Only [admission by the host service](control-plane.md#admission-and-recovery) can close it. The [supervisor library](host-supervisor.md#what-this-closes-for-the-selector) has the rules for it, but no service uses them yet.
- GitHub decides which job a runner takes first. If one runner has an `assigned` and a `queued` check, either can start first, whatever their priorities are.
- GitHub changes the listing while its pages are read. If one runner leaves and another appears in between, the totals agree but a runner can be missing from the pages. A busy one could then be overlooked. This needs more than 100 registrations.
- The listing covers one repository. Work that the same machine does for another repository stays invisible unless the host service removes the acceptance label.
- For `pull_request` events, the workflow definition comes from the pull request. Anyone who can push to the repository can change the pinned SHA or the policy. People with that access are [trusted by design](decisions.md#adr-005-trust-everyone-who-can-push-to-an-allowed-repository). A bot with push access is not, but it could write a workflow that skips the guard. Pinning does not prevent this, so do not give bots that access where the credential is available. There is a second reason. The guard refuses a run that a bot's push started. If a person then closes and reopens the pull request, the new run names only people, and the bot's commit can reach a local machine.
- The age of a response depends on the runner's clock. If that clock is slow by as much as a response is old, the response looks new. The lookup before the listing exposes a clock that is more than a second behind, and the selection then stops with `stale` before it lists any runner.
- It is not confirmed on the real service what a partial rerun of a matrix passes on. If the outputs of the earlier parts are missing, `required` fails, and you have to rerun all jobs.
- Do not use `continue-on-error` in a job that `required` has to judge. A job [passes even though such a step failed](https://docs.github.com/en/actions/reference/workflows-and-actions/workflow-syntax#jobsjob_idstepscontinue-on-error). If the whole job has the setting, GitHub does not document which result the job passes on after a failure, and `required` could count it as a success.
- The program does not compare the `target` of a fallback with its labels. A `linux-x64` fallback with `windows-2025` is accepted, and the check then runs on the wrong system.
- If the selection stops before a decision, nothing has checked the configuration. The caller then uses the fallback entries as they are.
- Redaction in logs is [not guaranteed](https://docs.github.com/en/actions/reference/security/secure-use). The log of a job on a local runner also names its machine. People who can read the logs of the private repository can see these names.
- These points need a check against the real service in an authorized private repository: response fields and label types, the rights of the token, clock differences, the four seconds on a hosted runner, a complete run with a local route, a refused run that cannot read the token, and what the caller does after the `select` job has failed, timed out or been canceled. The public tests cover only a successful job with empty outputs. It is also open whether a runner with a just-in-time configuration has the `self-hosted` label, and whether variables reach runs for forks and Dependabot. Without them, the selection fails.
