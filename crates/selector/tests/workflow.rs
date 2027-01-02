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
        ("caller-with-routes", "selector-auto", "auto"),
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
}

#[test]
fn the_required_job_sees_every_outcome() {
    let required = job(&example(), "required");
    for text in [
        "needs: [select, linux]",
        "if: always()",
        "- shell: bash",
        "MODE: ${{ vars.RUNNERLANES_MODE }}",
        "ROUTES: ${{ needs.select.outputs.routes }}",
        "FAILURE: ${{ needs.select.outputs.failure }}",
        "LINUX: ${{ needs.linux.result }}",
    ] {
        assert_eq!(line(&required, text), text);
    }
}

/// Run the script of the guide as GitHub does for `shell: bash`.
#[cfg(target_os = "linux")]
#[test]
fn the_required_job_passes_only_if_every_check_ran() {
    let required = job(&example(), "required");
    let (_, script) = required.split_once("run: |\n").unwrap();
    for (mode, routes, failure, linux, passes) in [
        ("auto", "{}", "", "success", true),
        ("auto", "", "", "success", true),
        ("local_only", "{}", "", "success", true),
        ("local_only", "", "", "success", false),
        ("AUTO", "", "", "success", false),
        ("", "", "", "success", false),
        ("auto", "", "unknown_mode", "success", false),
        ("auto", "{}", "unknown_mode", "success", false),
        ("auto", "{}", "", "failure", false),
        ("auto", "{}", "", "skipped", false),
        ("auto", "", "", "cancelled", false),
    ] {
        let status = std::process::Command::new("bash")
            .args(["--noprofile", "--norc", "-eo", "pipefail", "-c", script])
            .envs([
                ("MODE", mode),
                ("ROUTES", routes),
                ("FAILURE", failure),
                ("LINUX", linux),
            ])
            .status()
            .unwrap();
        assert_eq!(
            status.success(),
            passes,
            "{mode} {routes} {failure} {linux}"
        );
    }
}
