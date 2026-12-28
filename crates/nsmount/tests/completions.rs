use std::fs;
use std::io::Write;
use std::os::unix::fs::symlink;
use std::path::PathBuf;
use std::process::{Command, Output, Stdio};

fn run_completion(shell: &str) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nsmount"))
        .args(["completion", shell])
        .output()
        .expect("run nsmount completion")
}

fn run_completion_helper(mode: &str, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_nsmount"))
        .env("_NSMOUNT_COMPLETE", mode)
        .args(args)
        .output()
        .expect("run nsmount completion helper")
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
    assert!(script.contains("#compdef nsmount"));
    assert!(script.contains("_nsmount"));
    assert!(script.contains("_nsmount_pids()"));
    assert!(script.contains("_nsmount_mounts()"));
    assert!(script.contains("typeset -g _nsmount_command=\"${words[1]}\""));
    assert!(script.contains("local cmd=${_nsmount_command:-${commands[nsmount]:-nsmount}}"));
    assert!(script.contains("_NSMOUNT_COMPLETE=pid"));
    assert!(script.contains("_NSMOUNT_COMPLETE=mounts"));
    assert!(!script.contains("__complete"));
    assert!(!script.contains(":PID:_default"));
    assert_eq!(script.matches(":PID:_nsmount_pids").count(), 4);
    assert_eq!(
        script
            .matches(
                ":target_path -- Mount point inside the target mount namespace:_nsmount_mounts"
            )
            .count(),
        2
    );
    assert_eq!(script.matches(":PREFIX:_nsmount_mounts").count(), 1);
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
        "Add a bind mount to a running namespace",
        "Change mount flags on an existing bind mount",
        "Remove a live bind mount",
        "List live mounts in a namespace",
    ] {
        assert!(
            script.contains(expected),
            "missing {expected:?} in completion script"
        );
    }
}

#[test]
fn completion_helper_lists_pids() {
    let output = run_completion_helper("pid", &[]);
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

    let stdout = String::from_utf8(output.stdout).expect("helper output is UTF-8");
    let current = format!("{}:", std::process::id());
    assert!(
        stdout.lines().any(|line| line.starts_with(&current)),
        "missing current pid {current} in {stdout}"
    );
    for line in stdout.lines() {
        let (pid, description) = line.split_once(':').expect("pid:comm candidate");
        assert!(pid.parse::<u32>().is_ok(), "invalid pid candidate: {line}");
        assert!(!description.contains('\n'));
    }
}

#[test]
fn completion_helper_lists_mount_points() {
    let pid = std::process::id().to_string();
    let output = run_completion_helper("mounts", &["--pid", &pid]);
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

    let stdout = String::from_utf8(output.stdout).expect("helper output is UTF-8");
    let points: Vec<&str> = stdout.lines().collect();
    assert!(!points.is_empty());
    assert!(points.iter().all(|point| point.starts_with('/')));
    assert!(points.contains(&"/"), "mount points: {stdout}");
    let mut unique = points.clone();
    unique.sort_unstable();
    unique.dedup();
    assert_eq!(points.len(), unique.len(), "duplicate mount points: {stdout}");
}

#[test]
fn completion_helper_is_silent_when_target_is_invalid() {
    for args in [
        vec![],
        vec!["--pid", "4294967295"],
        vec!["--mnt-ns", "/nonexistent/ns/mnt"],
        vec!["--bogus"],
    ] {
        let output = run_completion_helper("mounts", &args);
        assert!(
            output.status.success(),
            "stderr: {}",
            String::from_utf8_lossy(&output.stderr)
        );
        assert!(output.stdout.is_empty());
        assert!(output.stderr.is_empty());
    }

    let output = run_completion_helper("unknown", &[]);
    assert!(output.status.success());
    assert!(output.stdout.is_empty());
    assert!(output.stderr.is_empty());
}

#[test]
fn completion_helper_is_hidden() {
    let output = Command::new(env!("CARGO_BIN_EXE_nsmount"))
        .arg("--help")
        .output()
        .expect("run nsmount help");
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("help output is UTF-8");
    assert!(!stdout.contains("_NSMOUNT_COMPLETE"));
    assert!(!stdout.contains("__complete"));
}

#[test]
fn zsh_completion_suggests_mount_points() {
    if Command::new("zsh").arg("--version").output().is_err() {
        eprintln!("skipping zsh completion test: zsh not found");
        return;
    }

    let dir = test_tmp_dir("nsmount-zsh-completion");
    symlink(env!("CARGO_BIN_EXE_nsmount"), dir.join("nsmount")).expect("symlink nsmount binary");

    let mut child = Command::new("zsh")
        .arg("-f")
        .env("TEST_BIN_DIR", &dir)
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
    assert!(stdout.contains("/proc"), "completion output: {stdout}");
}

const ZSH_COMPLETION_TEST: &str = r#"
zmodload zsh/zpty
zpty -b z 'zsh -f'
sleep 0.2
zpty -w z 'PROMPT="%% "; unset HISTFILE; setopt NO_MENU_COMPLETE; PATH="$TEST_BIN_DIR:$PATH"; export PATH'
zpty -w z 'autoload -Uz compinit; compinit -D -i'
zpty -w z 'source <(nsmount completion zsh)'
sleep 0.8
local line
while zpty -r z line; do :; done
zpty -w -n z "nsmount remount --pid $$ /pro"
zpty -w -n z $'\t'
sleep 0.3
zpty -w -n z $'\t'
sleep 1
while zpty -r z line; do print -rn -- "$line"; done
zpty -d z
"#;

#[test]
fn zsh_completion_suggests_mount_points_when_invoked_by_path() {
    if Command::new("zsh").arg("--version").output().is_err() {
        eprintln!("skipping zsh completion test: zsh not found");
        return;
    }

    let dir = test_tmp_dir("nsmount-zsh-path-completion");
    let mut child = Command::new("zsh")
        .arg("-f")
        .env("TEST_EMPTY_DIR", &dir)
        .env("TEST_NSMOUNT_BIN", env!("CARGO_BIN_EXE_nsmount"))
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn zsh");
    child
        .stdin
        .as_mut()
        .expect("zsh stdin")
        .write_all(ZSH_PATH_COMPLETION_TEST.as_bytes())
        .expect("write zsh path completion test");
    let output = child.wait_with_output().expect("run zsh path completion test");
    let _ = fs::remove_dir_all(&dir);

    assert!(
        output.status.success(),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(stdout.contains("/proc"), "completion output: {stdout}");
}

const ZSH_PATH_COMPLETION_TEST: &str = r#"
zmodload zsh/zpty
zpty -b z 'zsh -f'
sleep 0.2
zpty -w z 'PROMPT="%% "; unset HISTFILE; setopt NO_MENU_COMPLETE; PATH="$TEST_EMPTY_DIR"; export PATH'
zpty -w z 'autoload -Uz compinit; compinit -D -i'
zpty -w z 'source <($TEST_NSMOUNT_BIN completion zsh)'
sleep 0.8
local line
while zpty -r z line; do :; done
local bin=${(q)TEST_NSMOUNT_BIN}
zpty -w -n z "$bin remount --pid $$ /pro"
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
