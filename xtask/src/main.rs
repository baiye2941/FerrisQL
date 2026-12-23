//! 工作区自动化命令入口

use std::{ffi::OsString, path::Path, process::ExitCode};

use clap::{Args, Parser};

mod cargo;
mod ci;
mod error;
mod pkg_graph;
mod scope;

use cargo::Step;
use error::XtaskError;
use scope::{Scope, ScopeArgs};

#[derive(Args)]
struct CargoArgs {
    #[command(flatten)]
    scope: ScopeArgs,
    #[arg(
        trailing_var_arg = true,
        allow_hyphen_values = true,
        help = "传给 Cargo 的额外参数，可用 -- 分隔"
    )]
    extra: Vec<OsString>,
}

#[derive(Parser)]
#[command(name = "xtask", about = "FerrisQL 工作区自动化入口")]
enum Task {
    #[command(about = "运行 cargo clippy，支持 --package / --since / --all 选择包范围")]
    Clippy(CargoArgs),
    #[command(about = "运行 cargo test，支持 --package / --since / --all 选择包范围")]
    Test(CargoArgs),
    #[command(about = "fmt --check 后并行执行 clippy、test 和 doc，并汇总失败")]
    Ci(ScopeArgs),
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("xtask: {error}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), XtaskError> {
    let (args, task) = match Task::parse() {
        Task::Clippy(args) => (args.scope, Some((Step::Clippy, args.extra))),
        Task::Test(args) => (args.scope, Some((Step::Test, args.extra))),
        Task::Ci(args) => (args, None),
    };
    let root = Path::new(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .ok_or(XtaskError::WorkspaceRoot)?;
    let scope = args.resolve(root)?;
    if matches!(scope, Scope::Skip) {
        eprintln!("没有受影响的软件包，跳过验证");
        return Ok(());
    }
    match task {
        Some((step, extra)) => step.run(root, &scope, &extra),
        None => ci::run(root, &scope),
    }
}
