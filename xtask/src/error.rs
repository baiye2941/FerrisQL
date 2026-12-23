//! xtask 的统一错误类型

use std::{io, path::PathBuf, process::ExitStatus};

use crate::ci::TaskReport;

#[derive(Debug, thiserror::Error)]
pub(crate) enum XtaskError {
    #[error("无法确定 xtask 所在的工作区根目录")]
    WorkspaceRoot,
    #[error("无法启动 cargo {step}: {source}")]
    Spawn {
        step: &'static str,
        #[source]
        source: io::Error,
    },
    #[error("等待 cargo {step} 结束失败: {source}")]
    Wait {
        step: &'static str,
        #[source]
        source: io::Error,
    },
    #[error("cargo {step} 失败（{status}）")]
    CargoFailed {
        step: &'static str,
        status: ExitStatus,
    },
    #[error("执行 {name} 并读取输出失败: {source}")]
    Capture {
        name: &'static str,
        #[source]
        source: io::Error,
    },
    #[error("{name} 失败（{status}）: {stderr}")]
    CommandFailed {
        name: &'static str,
        status: ExitStatus,
        stderr: String,
    },
    #[error("git diff 输出不是 UTF-8: {0}")]
    GitUtf8(#[from] std::string::FromUtf8Error),
    #[error("无法解析 cargo metadata: {0}")]
    MetadataJson(#[from] serde_json::Error),
    #[error("cargo metadata 中的包路径不在工作区内: {0}")]
    MetadataPath(PathBuf),
    #[error("CI 验证失败:{0}")]
    CiFailed(TaskReport),
}
