//! 并行执行 CI 检查并汇总结果

use std::{
    fmt,
    io::{self, Write},
    path::Path,
};

use crate::{cargo::Step, error::XtaskError, scope::Scope};

#[derive(Debug)]
pub(crate) struct TaskReport(Vec<(Step, Result<(), XtaskError>)>);

impl fmt::Display for TaskReport {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (step, result) in &self.0 {
            match result {
                Ok(()) => write!(f, "\n  {}: 成功", step.name())?,
                Err(error) => write!(f, "\n  {}: {error}", step.name())?,
            }
        }
        Ok(())
    }
}

pub(crate) fn run(root: &Path, scope: &Scope) -> Result<(), XtaskError> {
    let start = |step: Step| {
        let mut command = step.command(root, scope);
        if !matches!(step, Step::Fmt) {
            command.arg("--locked");
        }
        // 日志管道提前关闭时，仍需等待所有已启动的子进程
        let mut log = io::stdout().lock();
        let _ = write!(log, "==> cargo");
        for arg in command.get_args() {
            let _ = write!(log, " {}", arg.to_string_lossy());
        }
        let _ = writeln!(log);
        step.spawn(&mut command)
    };

    let fmt = start(Step::Fmt).and_then(|child| Step::Fmt.wait(child));
    let children = [Step::Clippy, Step::Test, Step::Doc].map(|step| (step, start(step)));
    let mut results = Vec::with_capacity(children.len() + 1);
    results.push((Step::Fmt, fmt));
    for (step, child) in children {
        results.push((step, child.and_then(|child| step.wait(child))));
    }
    if results.iter().any(|(_, result)| result.is_err()) {
        return Err(XtaskError::CiFailed(TaskReport(results)));
    }
    Ok(())
}
