use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::process::{Command, Output};

fn run_completion(shell: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_podman-live"))
        .args(["completion", shell])
        .output()
        .expect("run podman-live completion")
}

fn test_tmp_dir(name: &str) -> PathBuf {
    let dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .join("../../.tmp")
        .join(format!("{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create test temp dir");
    dir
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
    assert!(script.contains("_podman_live_containers()"));
    assert_eq!(
        script
            .matches(":container -- Container name or ID:_podman_live_containers")
            .count(),
        7
    );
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
fn completion_helper_lists_running_containers() {
    let dir = test_tmp_dir("podman-live-completion");
    let podman = dir.join("podman");
    fs::write(
        &podman,
        "#!/bin/sh\nprintf 'alpha 0123456789abcdef0123456789abcdef\\n'\nprintf 'stopped\\n'\n",
    )
    .expect("write fake podman");
    fs::set_permissions(&podman, fs::Permissions::from_mode(0o755)).expect("chmod fake podman");

    let output = Command::new(env!("CARGO_BIN_EXE_podman-live"))
        .arg("__complete-containers")
        .env("PODMAN_BIN", &podman)
        .output()
        .expect("run completion helper");
    let _ = fs::remove_dir_all(&dir);

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(output.stderr.is_empty());
    assert_eq!(
        String::from_utf8(output.stdout).expect("helper output is UTF-8"),
        "alpha:0123456789ab\n0123456789ab:alpha\n"
    );
}

#[test]
fn completion_helper_is_silent_when_podman_fails() {
    for podman in ["/bin/false", "/nonexistent/podman"] {
        let output = Command::new(env!("CARGO_BIN_EXE_podman-live"))
            .arg("__complete-containers")
            .env("PODMAN_BIN", podman)
            .output()
            .expect("run completion helper");
        assert!(
            output.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stdout.is_empty());
    }
}

#[test]
fn completion_helper_is_hidden() {
    let output = Command::new(env!("CARGO_BIN_EXE_podman-live"))
        .arg("--help")
        .output()
        .expect("run podman-live help");
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("help output is UTF-8");
    assert!(!stdout.contains("__complete-containers"));
}

#[test]
fn rejects_unsupported_shell() {
    let output = run_completion("bash");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("invalid value 'bash'"), "stderr: {stderr}");
}
