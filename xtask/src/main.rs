use std::{
    env,
    error::Error,
    path::{Path, PathBuf},
    process::{Command, ExitCode},
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("xtask: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn Error>> {
    let mut args = env::args().skip(1); // 获取命令行参数, args[0] 是二进制路径
    let Some(command) = args.next() else {
        print_help();
        return Ok(());
    };
    let rest: Vec<String> = args.collect();

    match command.as_str() {
        "clippy" => run_cargo("clippy", &rest),
        "test" => run_cargo("test", &rest),
        "help" | "-h" | "--help" => {
            print_help();
            Ok(())
        }
        other => Err(format!("未知子命令 `{other}`；运行 `cargo xtask --help`").into()),
    }
}

fn run_cargo(subcommand: &str, args: &[String]) -> Result<(), Box<dyn Error>> {
    let cargo = env::var_os("CARGO").unwrap_or_else(|| "cargo".into()); // Cargo 运行 xtask 时通常会设置 CARGO, 取不到时回退到 "cargo"
    let status = Command::new(cargo)
        .arg(subcommand)
        .args(args)
        .current_dir(workspace_root()?)
        .status()?;

    if status.success() {
        Ok(())
    } else {
        Err(format!("cargo {subcommand} 失败（{status}）").into())
    }
}

fn workspace_root() -> Result<PathBuf, Box<dyn Error>> {
    let xtask_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root = xtask_dir.parent().ok_or("xtask 目录没有父目录")?;
    Ok(root.to_path_buf())
}

fn print_help() {
    println!(
        "用法: cargo xtask <COMMAND> [ARGS]...\n\
         \n\
         命令:\n\
           clippy [ARGS]...   运行 cargo clippy\n\
           test   [ARGS]...   运行 cargo test\n\
           help               显示本帮助"
    );
}
