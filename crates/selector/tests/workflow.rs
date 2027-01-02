//! Rules for the text of the reusable workflow.

use std::fs;
use std::path::Path;

fn workflow() -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../.github/workflows/select.yml");
    fs::read_to_string(path).unwrap()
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
    assert!(steps[0].contains("[[ \"$REVISION\" =~ ^[0-9a-f]{40}$ ]]"));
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
