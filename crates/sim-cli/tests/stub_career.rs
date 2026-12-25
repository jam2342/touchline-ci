use std::process::Command;

fn run(args: &[&str]) -> String {
    let output = Command::new(env!("CARGO_BIN_EXE_sim-cli"))
        .args(args)
        .output()
        .expect("run sim-cli");
    assert!(
        output.status.success(),
        "sim-cli {args:?} failed: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    String::from_utf8(output.stdout).expect("UTF-8 CLI output")
}

#[test]
fn resuming_a_stub_career_reproduces_the_uninterrupted_season() {
    let dir = tempfile::tempdir().unwrap();
    let uninterrupted = dir.path().join("uninterrupted.sqlite");
    let resumed = dir.path().join("resumed.sqlite");
    let uninterrupted = uninterrupted.to_str().unwrap();
    let resumed = resumed.to_str().unwrap();
    let seed = u64::MAX.to_string();

    for save in [uninterrupted, resumed] {
        run(&["new", "--out", save, "--seed", &seed]);
    }
    let full = run(&["advance", uninterrupted, "--until", "season"]);
    assert!(full.contains("12 fixtures completed."));
    let first = run(&["advance", resumed, "--until", "2026-12-28T00:00:00Z"]);
    assert!(first.contains("6 fixture results."));
    run(&["integrity", resumed]);
    let second = run(&["advance", resumed, "--until", "season", "--workers", "4"]);
    assert!(second.contains("6 fixture results."));
    assert!(second.contains("12 fixtures completed."));
    run(&["integrity", resumed]);
    let expected = run(&["hash", uninterrupted]);
    assert_eq!(run(&["hash", resumed]), expected);

    let retry = run(&["advance", resumed, "--until", "season"]);
    assert!(retry.contains("0 fixture results."));
    assert_eq!(run(&["hash", resumed]), expected);
}
