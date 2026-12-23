//! Cargo 命令构造与执行

use std::{
    ffi::OsString,
    path::Path,
    process::{Child, Command},
};

use crate::{error::XtaskError, scope::Scope};

pub(crate) fn command(root: &Path) -> Command {
    let bin = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut command = Command::new(bin);
    command.current_dir(root);
    command
}

#[derive(Debug, Clone, Copy)]
pub(crate) enum Step {
    Fmt,
    Clippy,
    Test,
    Doc,
}

impl Step {
    pub(crate) fn name(self) -> &'static str {
        match self {
            Self::Fmt => "fmt",
            Self::Clippy => "clippy",
            Self::Test => "test",
            Self::Doc => "doc",
        }
    }

    pub(crate) fn command(self, root: &Path, scope: &Scope) -> Command {
        let mut command = command(root);
        command.arg(self.name());
        if let Scope::Packages(packages) = scope {
            for package in packages {
                command.arg("--package").arg(package);
            }
        } else if matches!(self, Self::Fmt) {
            command.arg("--all");
        } else {
            command.arg("--workspace");
        }
        let flags: &[&str] = match self {
            Self::Fmt => &["--check"],
            Self::Clippy => &["--all-targets"],
            Self::Test => &[],
            Self::Doc => &["--no-deps"],
        };
        command.args(flags);
        command
    }

    pub(crate) fn spawn(self, command: &mut Command) -> Result<Child, XtaskError> {
        command.spawn().map_err(|source| XtaskError::Spawn {
            step: self.name(),
            source,
        })
    }

    pub(crate) fn wait(self, mut child: Child) -> Result<(), XtaskError> {
        let step = self.name();
        let status = child
            .wait()
            .map_err(|source| XtaskError::Wait { step, source })?;
        if !status.success() {
            return Err(XtaskError::CargoFailed { step, status });
        }
        Ok(())
    }

    pub(crate) fn run(
        self,
        root: &Path,
        scope: &Scope,
        extra: &[OsString],
    ) -> Result<(), XtaskError> {
        let child = self.spawn(self.command(root, scope).args(extra))?;
        self.wait(child)
    }
}
