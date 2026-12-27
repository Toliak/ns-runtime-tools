use std::process::{Command, Output};

fn run_completion(shell: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nsmount"))
        .args(["completion", shell])
        .output()
        .expect("run nsmount completion")
}

#[test]
fn zsh_completion_covers_cli() {
    let output = run_completion("zsh");
    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(
        output.stderr.is_empty(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );

    let script = String::from_utf8(output.stdout).expect("completion output is UTF-8");
    assert!(script.contains("#compdef nsmount"));
    assert!(script.contains("_nsmount"));
    for expected in [
        "add",
        "remount",
        "remove",
        "list",
        "--pid",
        "--mnt-ns",
        "--user-ns",
        "--recursive",
        "--no-mkdir",
    ] {
        assert!(
            script.contains(expected),
            "missing {expected:?} in completion script"
        );
    }
}

#[test]
fn rejects_unsupported_shell() {
    let output = run_completion("bash");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("invalid value 'bash'"), "stderr: {stderr}");
}
