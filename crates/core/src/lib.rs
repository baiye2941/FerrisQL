//! 这个 crate 只负责 SQL 判题相关的领域逻辑。
//!
//! 它不负责数据库连接或运行 Tokio 任务，也不判断两段 SQL 是否语义等价。
//! 它接收已经解码的值，检查 SQL 是否符合执行策略，并比较 Worker 返回的
//! 执行结果：
//! - `validate_statement` 检查 SQL 文本能否进入执行阶段；
//! - `normalize_cell` 把驱动返回的原始字节转换为可比较的 `Cell`；
//! - `compare_multiset`、`compare_ordered` 和 `snapshot_compare` 比较已规范化的
//!   结果集或表快照。
//!
//! 行数和结果字节数等资源上限由调用方执行，本 crate 不负责截断结果。

mod compare;
mod normalize;
mod policy;
mod snapshot;
mod types;

pub use compare::{
    CompareVerdict, DiffKind, DiffReport, DuplicateSample, FirstMismatch, RowSample,
    compare_multiset, compare_ordered,
};
pub use normalize::{NormalizeError, normalize_cell, normalize_nullable_cell, normalize_row};
pub use policy::{
    PolicyError, PolicyFeature, SqlPolicyError, StatementKind, ValidatedStatement,
    validate_statement,
};
pub use snapshot::{TableDiff, TableSnapshot, snapshot_compare};
pub use types::{
    Actual, Cell, ColumnMeta, ColumnNamePolicy, ComparisonMode, Expected, JudgeConfig, ResultSet,
    Row, TaskType, TextPolicy, TypeFamily,
};
