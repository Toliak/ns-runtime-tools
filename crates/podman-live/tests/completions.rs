use std::fs;
use std::io::Write;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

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

fn write_fake_podman(dir: &Path) -> PathBuf {
    let podman = dir.join("podman");
    fs::write(
        &podman,
        "#!/bin/sh\nprintf 'alpha 0123456789abcdef0123456789abcdef\\n'\nprintf 'stopped\\n'\n",
    )
    .expect("write fake podman");
    fs::set_permissions(&podman, fs::Permissions::from_mode(0o755)).expect("chmod fake podman");
    podman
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
    assert!(script.contains("local cmd=${commands[podman-live]:-podman-live}"));
    assert!(script.contains("_PODMAN_LIVE_COMPLETE_CONTAINERS=1"));
    assert!(!script.contains("${words[1]}"));
    assert!(!script.contains("__complete-containers"));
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
    let dir = test_tmp_dir("podman-live-completion-helper");
    let podman = write_fake_podman(&dir);

    let output = Command::new(env!("CARGO_BIN_EXE_podman-live"))
        .env("_PODMAN_LIVE_COMPLETE_CONTAINERS", "1")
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
            .env("_PODMAN_LIVE_COMPLETE_CONTAINERS", "1")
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

    let completion = run_completion("zsh");
    assert!(completion.status.success());
    let script = String::from_utf8(completion.stdout).expect("completion output is UTF-8");
    assert!(!script.contains("__complete-containers"));
}

#[test]
fn zsh_completion_suggests_container_names_and_ids() {
    if Command::new("zsh").arg("--version").output().is_err() {
        eprintln!("skipping zsh completion test: zsh not found");
        return;
    }

    let dir = test_tmp_dir("podman-live-zsh-completion");
    let podman = write_fake_podman(&dir);
    symlink(env!("CARGO_BIN_EXE_podman-live"), dir.join("podman-live"))
        .expect("symlink podman-live binary");

    let mut child = Command::new("zsh")
        .arg("-f")
        .env("TEST_BIN_DIR", &dir)
        .env("TEST_PODMAN_BIN", &podman)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn zsh");
    child
        .stdin
        .as_mut()
        .expect("zsh stdin")
        .write_all(ZSH_COMPLETION_TEST.as_bytes())
        .expect("write zsh completion test");
    let output = child.wait_with_output().expect("run zsh completion test");
    let _ = fs::remove_dir_all(&dir);

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("alpha"), "completion output: {stdout}");
    assert!(
        stdout.contains("0123456789ab"),
        "completion output: {stdout}"
    );
}

const ZSH_COMPLETION_TEST: &str = r#"
zmodload zsh/zpty
zpty -b z 'zsh -f'
sleep 0.2
zpty -w z 'PROMPT="%% "; unset HISTFILE; setopt NO_MENU_COMPLETE; PATH="$TEST_BIN_DIR:$PATH"; export PATH; export PODMAN_BIN="$TEST_PODMAN_BIN"'
zpty -w z 'autoload -Uz compinit; compinit -D -i'
zpty -w z 'source <(podman-live completion zsh)'
sleep 0.8
local line
while zpty -r z line; do :; done
zpty -w -n z 'podman-live mount add '
zpty -w -n z $'\t'
sleep 0.3
zpty -w -n z $'\t'
sleep 1
while zpty -r z line; do print -rn -- "$line"; done
zpty -d z
"#;

#[test]
fn rejects_unsupported_shell() {
    let output = run_completion("bash");
    assert!(!output.status.success());
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("invalid value 'bash'"), "stderr: {stderr}");
}
