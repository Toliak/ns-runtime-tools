use std::process::{Command, Output};

fn run_completion(shell: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_podman-live"))
        .args(["completion", shell])
        .output()
        .expect("run podman-live completion")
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
    assert!(script.contains("#compdef podman-live"));
    assert!(script.contains("_podman-live"));
    for expected in [
        "mount", "port", "add", "remount", "remove", "list", "--bind", "--proto", "tcp", "udp",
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
