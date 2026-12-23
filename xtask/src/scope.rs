//! 命令范围参数解析与选择

use std::path::Path;

use crate::{error::XtaskError, pkg_graph};

#[derive(clap::Args)]
pub(crate) struct ScopeArgs {
    #[arg(
        short,
        long = "package",
        value_name = "PACKAGE",
        conflicts_with = "since",
        help = "指定软件包，可重复，与 --since 互斥"
    )]
    packages: Vec<String>,
    #[arg(
        long,
        value_name = "REF",
        help = "选择相对指定 Git 引用有改动的软件包（含已跟踪的工作区改动）"
    )]
    since: Option<String>,
    #[arg(short, long, help = "强制验证整个工作区，覆盖 --package 或 --since")]
    all: bool,
}

pub(crate) enum Scope {
    Workspace,
    Packages(Vec<String>),
    Skip,
}

impl ScopeArgs {
    pub(crate) fn resolve(mut self, root: &Path) -> Result<Scope, XtaskError> {
        if self.all {
            return Ok(Scope::Workspace);
        }
        if !self.packages.is_empty() {
            self.packages.sort_unstable();
            self.packages.dedup();
            return Ok(Scope::Packages(self.packages));
        }
        let Some(reference) = self.since else {
            return Ok(Scope::Workspace);
        };
        let diff = pkg_graph::git_diff_files(root, &reference)?;
        if diff.is_empty() {
            return Ok(Scope::Skip);
        }
        let files = diff.split_terminator('\0');
        if let Some(file) = files.clone().find(|path| is_workspace_file(path)) {
            eprintln!("检测到 {file} 改动，验证整个工作区");
            return Ok(Scope::Workspace);
        }
        let packages = pkg_graph::affected_packages(root, files.map(Path::new))?;
        if packages.is_empty() {
            return Ok(Scope::Skip);
        }
        eprintln!("受影响的软件包: {}", packages.join(", "));
        Ok(Scope::Packages(packages))
    }
}

fn is_workspace_file(path: &str) -> bool {
    matches!(
        path,
        "Cargo.toml" | "Cargo.lock" | "rust-toolchain.toml" | "rustfmt.toml" | "clippy.toml"
    ) || path.starts_with(".cargo/")
}
