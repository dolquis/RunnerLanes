//! Rules for the text of the reusable workflow.

use std::fs;
use std::path::Path;

fn read(path: &str) -> String {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
    fs::read_to_string(root.join(path)).unwrap()
}

fn workflow() -> String {
    read(".github/workflows/select.yml")
}

/// The calling workflow in the guide.
fn example() -> String {
    let guide = read("docs/selector.md");
    let (_, example) = guide.split_once("```yaml\n").unwrap();
    example.split_once("```").unwrap().0.to_owned()
}

/// One job of a workflow, from its name to the next job.
fn job(text: &str, name: &str) -> String {
    let (_, rest) = text.split_once(&format!("\n  {name}:\n")).unwrap();
    let lines = rest.lines();
    let own = lines.take_while(|line| line.is_empty() || line.starts_with("    "));
    own.collect::<Vec<_>>().join("\n")
}

fn line<'t>(text: &'t str, start: &str) -> &'t str {
    let mut found = text.lines().map(str::trim).filter(|l| l.starts_with(start));
    let line = found.next().unwrap();
    assert!(found.next().is_none(), "{start}");
    line
}

/// The steps of the only job, without comments.
fn steps(text: &str) -> Vec<String> {
    let (_, steps) = text.split_once("    steps:\n").unwrap();
    let lines = steps.lines().filter(|l| !l.trim_start().starts_with('#'));
    let steps = lines.collect::<Vec<_>>().join("\n");
    steps.split("\n      - ").map(str::to_owned).collect()
}

#[test]
fn only_the_listing_step_receives_the_inventory_token() {
    let text = workflow();
    assert!(!text.contains("secrets: inherit") && !text.contains("toJSON(secrets"));
    assert_eq!(text.matches("secrets.inventory_token").count(), 1);
    let steps = steps(&text);
    let [.., admit, list] = &steps[..] else {
        panic!("two steps at the end");
    };
    assert!(list.contains("INVENTORY_TOKEN: ${{ secrets.inventory_token }}"));
    assert!(list.contains("\n        if: steps.admit.outputs.admitted == 'true'\n"));
    assert!(list.ends_with("run: target/release/runnerlanes-select list"));
    assert!(admit.contains("id: admit") && admit.contains("GITHUB_TOKEN: ${{ github.token }}"));
    assert_eq!(text.matches("github.token").count(), 1);
}

#[test]
fn the_job_has_few_rights_and_runs_only_its_own_revision() {
    let text = workflow();
    assert!(text.contains("\npermissions: {}\n"));
    assert_eq!(text.matches("runs-on:").count(), 1);
    assert!(text.contains("    runs-on: ubuntu-24.04\n"));
    let (_, rights) = text.split_once("    permissions:\n").unwrap();
    let rights: Vec<&str> = rights
        .lines()
        .map_while(|line| line.strip_prefix("      "))
        .map(|line| line.split(" #").next().unwrap())
        .collect();
    assert_eq!(rights, ["actions: read", "contents: read"]);

    let steps = steps(&text);
    for check in [
        "ENVIRONMENT: ${{ runner.environment }}",
        "[[ \"$ENVIRONMENT\" == github-hosted ]]",
        "[[ \"$REVISION\" =~ ^[0-9a-f]{40}$ ]]",
    ] {
        assert!(steps[0].contains(check), "{check}");
    }
    assert!(text.contains("      run:\n        shell: bash\n    steps:\n"));
    let uses: Vec<&String> = steps.iter().filter(|s| s.contains("uses:")).collect();
    let [checkout] = uses[..] else {
        panic!("one action");
    };
    assert!(checkout.starts_with("uses: actions/checkout@"));
    let (_, revision) = checkout.split_once('@').unwrap();
    let revision = revision.split(' ').next().unwrap();
    assert!(revision.len() == 40 && revision.bytes().all(|b| b.is_ascii_hexdigit()));
    for line in [
        "repository: ${{ job.workflow_repository }}",
        "ref: ${{ job.workflow_sha }}",
        "persist-credentials: false",
    ] {
        assert!(checkout.contains(line), "{line}");
    }
}

#[test]
fn no_expression_is_pasted_into_a_script() {
    for step in steps(&workflow()) {
        if let Some((_, script)) = step.split_once("run:") {
            assert!(!script.contains("${{"), "{script}");
        }
    }
}

// An output that gets lost looks like a selection without a result, which a
// caller in automatic mode replaces with hosted runners.
#[test]
fn both_outputs_reach_the_caller() {
    let text = workflow();
    for name in ["routes", "failure"] {
        for line in [
            format!("\n        value: ${{{{ jobs.select.outputs.{name} }}}}\n"),
            format!("\n      {name}: ${{{{ steps.list.outputs.{name} || steps.admit.outputs.{name} }}}}\n"),
        ] {
            assert_eq!(text.matches(&line).count(), 1, "{line}");
        }
    }
    assert_eq!(text.matches(".outputs.").count(), 7);
}

#[test]
fn the_guide_and_ci_use_the_same_expressions() {
    let example = example();
    let linux = job(&example, "linux");
    let condition = line(&linux, "if: ");
    let runs_on = line(&linux, "runs-on: ");
    assert_eq!(
        condition,
        "if: ${{ !cancelled() && needs.select.outputs.failure == '' && \
         (needs.select.outputs.routes != '' || vars.RUNNERLANES_MODE == 'auto') }}"
    );
    assert_eq!(
        runs_on,
        "runs-on: ${{ fromJSON(vars.RUNNERLANES_CONFIG).runs_on[fromJSON(needs.select.outputs.routes \
         || '{\"linux\":{\"id\":\"hosted-linux\"}}').linux.id] }}"
    );
    let ci = read(".github/workflows/ci.yml");
    for (name, selection, mode) in [
        ("linux", "selector-auto", "auto"),
        ("caller-without-result", "selector-no-result", "auto"),
        ("caller-local-only", "selector-no-result", "local-only"),
        ("caller-after-failure", "selector-unknown-mode", "auto"),
    ] {
        let caller = job(&ci, name);
        let here = |text: &str| {
            text.replace("needs.select.", &format!("needs.{selection}."))
                .replace(
                    "vars.RUNNERLANES_MODE",
                    &format!("needs.selector-inputs.outputs.{mode}"),
                )
                .replace(
                    "vars.RUNNERLANES_CONFIG",
                    "needs.selector-inputs.outputs.config",
                )
        };
        assert_eq!(line(&caller, "if: "), here(condition), "{name}");
        assert_eq!(line(&caller, "runs-on: "), here(runs_on), "{name}");
    }

    let here = |text: &str| {
        text.replace("needs.select.", "needs.selector-auto.")
            .replace(
                "vars.RUNNERLANES_MODE",
                "needs.selector-inputs.outputs.auto",
            )
            .replace(
                "vars.RUNNERLANES_CONFIG",
                "needs.selector-inputs.outputs.config",
            )
    };
    let [guide, caller] = [&example, &ci].map(|text| job(text, "tests"));
    for start in ["if: ", "check: ", "runs-on: ", "tests-1: ", "tests-2: "] {
        assert_eq!(line(&caller, start), here(line(&guide, start)));
    }
    let steps = |text: &str| text.split_once("    steps:\n").unwrap().1.trim().to_owned();
    assert_eq!(steps(&caller), steps(&guide));
    let [guide, caller] = [&example, &ci].map(|text| job(text, "required"));
    for start in ["if: ", "mode: ", "checks: "] {
        assert_eq!(line(&caller, start), here(line(&guide, start)));
    }
    assert!(!job(&ci, "lint").contains("needs"));
    let [guide, caller] = [&example, &ci].map(|text| job(text, "package"));
    for start in ["needs: ", "if: "] {
        assert_eq!(line(&caller, start), line(&guide, start));
    }
}

/// The words between brackets or after a colon.
fn list(line: &str) -> Vec<&str> {
    let (_, words) = line.split_once(": ").unwrap();
    let words = words.trim_matches(['[', ']']);
    words.split([',', ' ']).filter(|w| !w.is_empty()).collect()
}

#[test]
fn the_guide_starts_independent_checks_together() {
    let example = example();
    let [linux, tests] = ["linux", "tests"].map(|name| job(&example, name));
    for check in [&linux, &tests] {
        assert_eq!(line(check, "needs: "), "needs: select");
    }
    assert_eq!(line(&linux, "if: "), line(&tests, "if: "));
    assert_eq!(line(&tests, "fail-fast: "), "fail-fast: false");
    assert!(!job(&example, "lint").contains("needs"));
}

// Without a condition, a failed selection skips the job although its check
// succeeded on the hosted fallback.
#[test]
fn a_dependent_job_in_the_guide_looks_only_at_its_own_check() {
    let package = job(&example(), "package");
    assert_eq!(line(&package, "needs: "), "needs: linux");
    assert_eq!(
        line(&package, "if: "),
        "if: ${{ !cancelled() && needs.linux.result == 'success' }}"
    );
}

#[test]
fn every_part_of_the_split_in_the_guide_has_a_route_and_an_output() {
    let tests = job(&example(), "tests");
    let parts = list(line(&tests, "check: "));
    assert_eq!(parts, ["tests-1", "tests-2"]);
    let fallbacks = parts.iter().map(|part| {
        assert_eq!(
            line(&tests, &format!("{part}: ")),
            format!("{part}: ${{{{ steps.done.outputs.{part} }}}}")
        );
        format!("\"{part}\":{{\"id\":\"hosted-linux\"}}")
    });
    assert_eq!(
        line(&tests, "runs-on: "),
        format!(
            "runs-on: ${{{{ fromJSON(vars.RUNNERLANES_CONFIG).runs_on[fromJSON(\
             needs.select.outputs.routes || '{{{}}}')[matrix.check].id] }}}}",
            fallbacks.collect::<Vec<_>>().join(",")
        )
    );
    for text in [
        "INDEX: ${{ strategy.job-index }}",
        "CHECK: ${{ matrix.check }}",
        "run: echo \"$CHECK=$TOTAL\" >> \"$GITHUB_OUTPUT\"",
    ] {
        assert_eq!(line(&tests, text), text);
    }
    assert_eq!(tests.matches("TOTAL: ${{ strategy.job-total }}").count(), 2);
}

#[test]
fn the_required_job_in_the_guide_sees_every_other_job() {
    let example = example();
    let names = example.lines().filter_map(|line| {
        let name = line.strip_prefix("  ")?.strip_suffix(':')?;
        (!name.starts_with([' ', '#'])).then_some(name)
    });
    let mut names: Vec<&str> = names.collect();
    assert_eq!(names.pop(), Some("required"));
    let required = job(&example, "required");
    assert_eq!(list(line(&required, "needs: [")), names);
    for text in [
        "if: always()",
        "needs: ${{ toJSON(needs) }}",
        "mode: ${{ vars.RUNNERLANES_MODE }}",
        "checks: ${{ join(fromJSON(vars.RUNNERLANES_CONFIG).checks.*.id, ' ') }}",
    ] {
        assert_eq!(line(&required, text), text);
    }

    // The configuration in the guide has the checks that these jobs cover.
    let guide = read("docs/selector.md");
    let (_, config) = guide.split_once("\"checks\": [").unwrap();
    let (config, _) = config.split_once("\n  ],").unwrap();
    let ids = config.split("\"id\": \"").skip(1);
    let mut checks: Vec<&str> = ids.map(|rest| rest.split('"').next().unwrap()).collect();
    checks.extend(list(line(&required, "hosted: ")));
    checks.sort_unstable();
    let split = job(&example, "tests");
    names.retain(|name| !["select", "tests"].contains(name));
    names.extend(list(line(&split, "check: ")));
    names.sort_unstable();
    assert_eq!(names, checks);
}
