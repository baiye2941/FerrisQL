use std::{
    fs, io,
    path::{Path, PathBuf},
    process::Command,
};

fn xtask() -> Command {
    Command::new(env!("CARGO_BIN_EXE_xtask"))
}

fn without_cargo() -> Command {
    let mut command = xtask();
    command.env(
        "CARGO",
        Path::new(env!("CARGO_MANIFEST_DIR")).join("Cargo.toml/missing"),
    );
    command
}

#[test]
fn package_and_since_conflict_before_any_task_runs() -> io::Result<()> {
    for task in ["test", "clippy", "ci"] {
        let output = without_cargo()
            .args([task, "--package", "xtask", "--since", "HEAD"])
            .output()?;
        let error = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(2), "{task}: {error}");
        assert!(error.contains("--package") && error.contains("--since"));
        assert!(output.stdout.is_empty());
    }
    Ok(())
}

#[test]
fn ci_honors_the_same_packages_for_all_steps() -> io::Result<()> {
    let output = without_cargo()
        .args(["ci", "-p", "xtask", "-p", "ferrisql-core", "-p", "xtask"])
        .output()?;
    let commands = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(1));
    assert_eq!(commands.lines().count(), 4, "{commands}");
    for line in commands.lines() {
        assert!(
            line.contains("--package ferrisql-core --package xtask"),
            "{line}"
        );
        assert_eq!(line.matches("--package").count(), 2);
        assert!(!line.contains("--workspace"));
        assert_eq!(
            line.split_ascii_whitespace()
                .filter(|&arg| arg == "--locked")
                .count(),
            usize::from(!line.starts_with("==> cargo fmt ")),
            "{line}"
        );
    }
    assert!(commands.contains("--check"));
    assert!(commands.contains("--all-targets"));
    assert!(commands.contains("--no-deps"));
    Ok(())
}

#[test]
fn ci_reports_all_spawn_failures_without_a_synthetic_exit_status() -> io::Result<()> {
    let output = without_cargo().arg("ci").output()?;
    let error = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1));
    assert!(!error.contains("exit status: 0"), "{error}");
    let mut lines = error.lines();
    for step in ["fmt", "clippy", "test", "doc"] {
        assert!(
            lines.any(|line| line.contains(step) && line.contains("无法启动")),
            "{error}"
        );
    }
    Ok(())
}

#[test]
fn ci_stops_before_fmt_when_git_fails() -> io::Result<()> {
    let output = without_cargo()
        .args(["ci", "--since", "invalid..ref..name"])
        .output()?;
    let error = String::from_utf8_lossy(&output.stderr);
    assert_eq!(output.status.code(), Some(1));
    assert!(error.contains("git diff"), "{error}");
    assert!(output.stdout.is_empty());
    Ok(())
}

#[test]
fn all_overrides_since_and_keeps_workspace_flags() -> io::Result<()> {
    let output = without_cargo()
        .args(["ci", "--all", "--since", "invalid..ref..name"])
        .output()?;
    let commands = String::from_utf8_lossy(&output.stdout);
    assert_eq!(output.status.code(), Some(1));
    assert!(commands.contains("cargo fmt --all"), "{commands}");
    assert_eq!(commands.matches("--workspace").count(), 3, "{commands}");
    Ok(())
}

#[test]
fn standalone_commands_forward_arguments_to_cargo() -> io::Result<()> {
    for task in ["test", "clippy"] {
        let output = xtask()
            .env("CARGO_TERM_COLOR", "never")
            .args([task, "-p", "xtask", "--", "--help"])
            .output()?;
        assert!(output.status.success(), "{output:?}");
        let help = String::from_utf8_lossy(&output.stdout);
        assert!(help.contains(&format!("cargo {task} [OPTIONS]")), "{help}");
    }
    Ok(())
}

struct GitFixture(PathBuf);

impl Drop for GitFixture {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

#[test]
fn since_selects_tracked_worktree_changes_and_both_sides_of_a_move() -> io::Result<()> {
    let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../tmp/repro");
    fs::create_dir_all(&base)?;
    let path = base.join(format!("xtask-scope-{}", std::process::id()));
    fs::create_dir(&path)?;
    let repo = GitFixture(path);
    let git = |args: &[&str]| -> io::Result<String> {
        let output = Command::new("git")
            .current_dir(&repo.0)
            .env_remove("GIT_INDEX_FILE")
            .env_remove("GIT_DIR")
            .env_remove("GIT_WORK_TREE")
            .args(args)
            .output()?;
        assert!(output.status.success(), "{output:?}");
        Ok(String::from_utf8_lossy(&output.stdout).trim().to_owned())
    };
    git(&["init", "-q"])?;
    fs::create_dir_all(repo.0.join("crates/core"))?;
    fs::create_dir(repo.0.join("xtask"))?;
    let file = "crates/core/示例 文件";
    fs::write(repo.0.join(file), "initial")?;
    git(&["add", "-f", file])?;
    let tree = git(&["write-tree"])?;
    let compare = || {
        xtask()
            .env("GIT_DIR", repo.0.join(".git"))
            .env("GIT_WORK_TREE", &repo.0)
            .env_remove("GIT_INDEX_FILE")
            .args(["test", "--since", &tree, "--", "--help"])
            .output()
    };

    fs::write(repo.0.join("xtask/untracked"), "untracked")?;
    let unchanged = compare()?;
    assert!(
        unchanged.status.success() && unchanged.stdout.is_empty(),
        "{unchanged:?}"
    );
    fs::write(repo.0.join(file), "modified")?;
    let modified = compare()?;
    assert!(modified.status.success(), "{modified:?}");
    assert!(
        String::from_utf8_lossy(&modified.stderr)
            .lines()
            .any(|line| line == "受影响的软件包: ferrisql-core")
    );
    fs::write(repo.0.join(file), "initial")?;
    git(&["mv", file, "xtask/renamed"])?;
    let moved = compare()?;
    assert!(moved.status.success(), "{moved:?}");
    assert!(String::from_utf8_lossy(&moved.stderr).contains("ferrisql-core, xtask"));
    Ok(())
}
