//! 根据 Git 差异定位受影响的工作区软件包

use std::{
    collections::{BTreeSet, HashMap},
    path::{Path, PathBuf},
    process::Command,
};

use serde::Deserialize;

use crate::{cargo, error::XtaskError};

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
}

#[derive(Deserialize)]
struct Package {
    name: String,
    manifest_path: PathBuf,
}

pub(crate) fn git_diff_files(root: &Path, reference: &str) -> Result<String, XtaskError> {
    let mut git = Command::new("git");
    git.current_dir(root)
        .args(["diff", "--name-only", "-z", "--no-renames", reference, "--"]);
    Ok(String::from_utf8(output(git, "git diff")?)?)
}

pub(crate) fn affected_packages<'a>(
    root: &Path,
    files: impl Iterator<Item = &'a Path>,
) -> Result<Vec<String>, XtaskError> {
    let mut command = cargo::command(root);
    command.args(["metadata", "--no-deps", "--format-version", "1"]);
    let metadata: Metadata = serde_json::from_slice(&output(command, "cargo metadata")?)?;
    let mut packages = HashMap::with_capacity(metadata.packages.len());
    for package in &metadata.packages {
        let directory = package
            .manifest_path
            .parent()
            .and_then(|dir| dir.strip_prefix(root).ok())
            .ok_or_else(|| XtaskError::MetadataPath(package.manifest_path.clone()))?;
        packages.insert(directory, package.name.as_str());
    }

    let mut affected = BTreeSet::new();
    for file in files {
        if let Some(&name) = file.ancestors().find_map(|dir| packages.get(dir)) {
            affected.insert(name);
        }
    }
    Ok(affected.into_iter().map(str::to_owned).collect())
}

fn output(mut command: Command, name: &'static str) -> Result<Vec<u8>, XtaskError> {
    let output = command
        .output()
        .map_err(|source| XtaskError::Capture { name, source })?;
    if !output.status.success() {
        return Err(XtaskError::CommandFailed {
            name,
            status: output.status,
            stderr: String::from_utf8_lossy(&output.stderr)
                .trim_end()
                .to_owned(),
        });
    }
    Ok(output.stdout)
}
