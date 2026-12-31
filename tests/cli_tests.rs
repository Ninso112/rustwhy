//! Integration tests for the CLI.

use assert_cmd::Command;
use predicates::prelude::*;

#[test]
fn version_prints() {
    Command::cargo_bin("rustwhy")
        .unwrap()
        .arg("--version")
        .assert()
        .success()
        .stdout(predicate::str::contains("rustwhy"));
}

#[test]
fn help_prints() {
    Command::cargo_bin("rustwhy")
        .unwrap()
        .arg("--help")
        .assert()
        .success()
        .stdout(predicate::str::contains("RustWhy"));
}

#[test]
fn cpu_subcommand_runs() {
    Command::cargo_bin("rustwhy")
        .unwrap()
        .arg("cpu")
        .assert()
        .success()
        .stdout(predicate::str::contains("CPU"));
}

#[test]
fn all_subcommand_runs() {
    Command::cargo_bin("rustwhy")
        .unwrap()
        .arg("all")
        .assert()
        .success();
}

#[test]
fn completions_bash_prints() {
    Command::cargo_bin("rustwhy")
        .unwrap()
        .args(["completions", "bash"])
        .assert()
        .success()
        .stdout(predicate::str::contains("_rustwhy"));
}

#[test]
fn quiet_hides_metrics() {
    Command::cargo_bin("rustwhy")
        .unwrap()
        .args(["mem", "--quiet"])
        .assert()
        .success()
        .stdout(predicate::str::contains("Overall Status"))
        .stdout(predicate::str::contains("Memory total").not());
}

#[test]
fn mem_detailed_shows_breakdown() {
    Command::cargo_bin("rustwhy")
        .unwrap()
        .args(["mem", "--detailed"])
        .assert()
        .success()
        .stdout(predicate::str::contains("File cache"));
}

#[test]
fn removed_flags_are_rejected() {
    for args in [
        ["mem", "--cache"],
        ["gpu", "--processes"],
        ["all", "--format=html"],
    ] {
        Command::cargo_bin("rustwhy")
            .unwrap()
            .args(args)
            .assert()
            .failure();
    }
}

#[test]
fn wake_rejects_invalid_time() {
    Command::cargo_bin("rustwhy")
        .unwrap()
        .args(["wake", "--since", "not a time"])
        .assert()
        .failure()
        .stderr(predicate::str::contains("journalctl"));
}
