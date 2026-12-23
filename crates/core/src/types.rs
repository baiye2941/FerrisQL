//! 判题流水线共用的领域数据类型与配置
//!
//! 本文件定义判题流水线各阶段共用的数据形状：[`TypeFamily`] 描述列级类型族，
//! [`Cell`] 描述规范化后的单元格，[`Row`]、[`ColumnMeta`]、[`ResultSet`] 描述
//! 查询结果，[`JudgeConfig`] 汇总策略校验与比较共用的限额和权限集合

use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// 判题器解码 MySQL 值后使用的类型族
///
/// 规范化后，整数和小数故意共用数值比较族，并以 `Cell::Decimal` 表示，
/// 因此 `1`、`1.0` 和 `1.00` 按数值比较，而文本 `"1"` 仍保持文本类型
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum TypeFamily {
    /// 整数列，例如 `INT`、`BIGINT`
    Integer,
    /// 定点小数列，例如 `DECIMAL`
    Decimal,
    /// 文本列，例如 `VARCHAR`、`TEXT`，文本 `"1"` 与数值 `1` 保持不同类型
    Text,
    /// 日期列，规范形式为 `YYYY-MM-DD`
    Date,
    /// 日期时间列，规范形式为 `YYYY-MM-DD HH:MM:SS.ffffff`
    DateTime,
    /// 二进制列，例如 `BLOB`、`VARBINARY`，内容不要求是合法 UTF-8
    Bytes,
    /// 布尔列，规范化为 `Cell::Decimal("0")` 或 `Cell::Decimal("1")`
    Boolean,
    /// 浮点列，例如 `FLOAT`、`DOUBLE`，非空值需要先转换为定点小数
    Float,
    /// 未知类型族，只接受 [`Cell::Null`]
    Unknown,
}

/// 类型族之间的列级兼容规则：Integer 和 Decimal 可以互相兼容；
/// 其他类型只能和自身兼容，列兼容是结果集可比较的前提
impl TypeFamily {
    pub(crate) fn compatible_with(self, other: Self) -> bool {
        matches!(
            (self, other),
            (Self::Integer | Self::Decimal, Self::Integer | Self::Decimal)
                | (Self::Text, Self::Text)
                | (Self::Date, Self::Date)
                | (Self::DateTime, Self::DateTime)
                | (Self::Bytes, Self::Bytes)
                | (Self::Boolean, Self::Boolean)
                | (Self::Float, Self::Float)
                | (Self::Unknown, Self::Unknown)
        )
    }

    /// 单元格级校验：所有类型族都接受 [`Cell::Null`]；Integer、Decimal、
    /// Boolean 列接受 [`Cell::Decimal`]；其余类型族只接受同名变体
    /// Float 和 Unknown 因此只接受 [`Cell::Null`]
    pub(crate) fn accepts(self, cell: &Cell) -> bool {
        matches!(
            (self, cell),
            (_, Cell::Null)
                | (
                    Self::Integer | Self::Decimal | Self::Boolean,
                    Cell::Decimal(_)
                )
                | (Self::Text, Cell::Text(_))
                | (Self::Date, Cell::Date(_))
                | (Self::DateTime, Cell::DateTime(_))
                | (Self::Bytes, Cell::Bytes(_))
        )
    }
}

/// 规范化后的数据库值
///
/// 没有 Integer 和 Boolean 变体，因为都使用 [`Cell::Decimal`]：
/// Boolean 也会被规范化为 `Cell::Decimal("0")` 或 `Cell::Decimal("1")`
///
/// 自定义序列化格式为 JSON 对象 `{"kind": ..., "value": ...}`，
/// 其中 `kind` 是 [`Cell::kind`] 返回的小写标签，`bytes` 的 `value`
/// 以 Base64 编码传输；[`Cell::Null`] 只序列化 `kind` 字段
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Cell {
    /// SQL `NULL`，所有类型族都接受，且不等于文本 `"NULL"` 或空字符串
    Null,
    /// 规范化数值文本，使用字符串保存，避免浮点精度损失
    Decimal(String),
    /// 文本值，保留空白和大小写
    Text(String),
    /// 日期文本，规范形式为 `YYYY-MM-DD`
    Date(String),
    /// 日期时间文本，规范形式为 `YYYY-MM-DD HH:MM:SS.ffffff`
    DateTime(String),
    /// 二进制值，内容不要求是合法 UTF-8，序列化时使用 Base64
    Bytes(Vec<u8>),
}

/// 按 `kind` 标签反序列化 [`Cell`]
///
/// `kind` 或 `value` 缺失或类型不对、`kind` 未知、Base64 解码失败时，
/// 返回携带原因的反序列化错误
impl<'de> Deserialize<'de> for Cell {
    fn deserialize<D>(deserializer: D) -> Result<Self, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        let value = serde_json::Value::deserialize(deserializer)?;
        let kind = value
            .get("kind")
            .and_then(serde_json::Value::as_str)
            .ok_or_else(|| serde::de::Error::custom("cell.kind must be a string"))?;
        let string_value = || {
            value
                .get("value")
                .and_then(serde_json::Value::as_str)
                .ok_or_else(|| serde::de::Error::custom("cell.value must be a string"))
        };
        let cell = match kind {
            "null" => Ok(Self::Null),
            "decimal" => Ok(Self::Decimal(string_value()?.to_owned())),
            "text" => Ok(Self::Text(string_value()?.to_owned())),
            "date" => Ok(Self::Date(string_value()?.to_owned())),
            "datetime" => Ok(Self::DateTime(string_value()?.to_owned())),
            "bytes" => STANDARD
                .decode(string_value()?)
                .map(Self::Bytes)
                .map_err(serde::de::Error::custom),
            other => Err(serde::de::Error::custom(format!(
                "unknown cell kind: {other}"
            ))),
        }?;
        if crate::normalize::is_normalized_cell(&cell) {
            Ok(cell)
        } else {
            Err(serde::de::Error::custom("cell.value is not normalized"))
        }
    }
}

impl Cell {
    /// 返回序列化协议中的小写类型标签
    pub fn kind(&self) -> &'static str {
        match self {
            Self::Null => "null",
            Self::Decimal(_) => "decimal",
            Self::Text(_) => "text",
            Self::Date(_) => "date",
            Self::DateTime(_) => "datetime",
            Self::Bytes(_) => "bytes",
        }
    }
}

/// 自定义序列化：输出 `{"kind": ..., "value": ...}` 对象，
/// `Bytes` 的 `value` 编码为 Base64，`Null` 省略 `value` 字段
impl Serialize for Cell {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeStruct;

        if !crate::normalize::is_normalized_cell(self) {
            return Err(serde::ser::Error::custom("cell value is not normalized"));
        }
        let mut object =
            serializer.serialize_struct("Cell", if matches!(self, Self::Null) { 1 } else { 2 })?;
        object.serialize_field("kind", self.kind())?;
        match self {
            Self::Null => {}
            Self::Decimal(value)
            | Self::Text(value)
            | Self::Date(value)
            | Self::DateTime(value) => object.serialize_field("value", value)?,
            Self::Bytes(value) => object.serialize_field("value", &STANDARD.encode(value))?,
        }
        object.end()
    }
}

/// 规范化后的结果行，单元格保持数据库列顺序
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Row {
    /// 与列元数据逐位对齐的单元格
    pub cells: Vec<Cell>,
}

impl Row {
    pub fn new(cells: Vec<Cell>) -> Self {
        Self { cells }
    }
}

impl From<Vec<Cell>> for Row {
    fn from(cells: Vec<Cell>) -> Self {
        Self::new(cells)
    }
}

/// 即使结果集为零行，也要保留的列元数据
///
/// 空结果集没有数据行可供推断列信息，因此列名、类型族和自增标记
/// 必须由调用方显式提供
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ColumnMeta {
    /// 列名，参与比较的条件由 [`ColumnNamePolicy`] 决定
    pub name: String,
    /// 列的类型族，决定接受哪些 [`Cell`] 变体
    pub type_family: TypeFamily,
    /// 是否为自增列，供调用方标记主键约定，比较逻辑不读取该字段
    #[serde(default)]
    pub is_auto_increment: bool,
}

impl ColumnMeta {
    /// 构造非自增列
    pub fn new(name: impl Into<String>, type_family: TypeFamily) -> Self {
        Self {
            name: name.into(),
            type_family,
            is_auto_increment: false,
        }
    }
}

/// Worker 在有限解码后返回的结果集
///
/// `rows` 中每一行的宽度必须与 `columns` 长度一致，单元格类型必须被
/// 对应列的 [`TypeFamily`] 接受，否则比较器返回 [`crate::CompareError`]
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultSet {
    /// 列元数据，保持数据库列顺序
    pub columns: Vec<ColumnMeta>,
    /// 数据行，与 `columns` 逐位对齐
    pub rows: Vec<Row>,
}

impl ResultSet {
    pub fn new(columns: Vec<ColumnMeta>, rows: Vec<Row>) -> Self {
        Self { columns, rows }
    }
}

/// 参考答案产生的结果
pub type Expected = ResultSet;
/// 学生 SQL 实际产生的结果
pub type Actual = ResultSet;

/// 列名是否参与比较的策略
///
/// 默认忽略列名：只比较列数、列类型和列位置
/// 表快照比较固定使用 [`ColumnNamePolicy::Exact`]
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "UPPERCASE")]
pub enum ColumnNamePolicy {
    /// 只比较列数、列类型和列位置
    #[default]
    Ignore,
    /// 列名也必须相同
    Exact,
}

/// 题目类型，决定允许提交的语句种类
///
/// 与 [`crate::StatementKind`] 一一对应：Query 只接受 SELECT，
/// Insert / Update / Delete 只接受同名 DML
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "UPPERCASE")]
pub enum TaskType {
    /// 查询题
    #[default]
    Query,
    /// 插入题
    Insert,
    /// 更新题
    Update,
    /// 删除题
    Delete,
}

/// 比较和策略校验共用的配置
///
/// 反序列化时拒绝未知字段，避免配置拼写错误被静默忽略
/// 除 `max_diff_samples` 外的资源上限中，SQL 侧限额（字节、token、AST）
/// 由 `validate_statement` 执行；结果侧限额（行数、字节数）由外层 Worker
/// 在读取结果时执行，本 crate 不截断结果
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct JudgeConfig {
    /// 题目类型，决定允许的语句种类
    pub task_type: TaskType,
    /// 列名是否参与查询结果比较
    pub column_name_policy: ColumnNamePolicy,
    /// SQL 文本的最大字节数
    pub max_sql_bytes: usize,
    /// SQL 分词后有效 token 的最大数量，空白与注释不计
    pub max_sql_tokens: usize,
    /// AST 最大嵌套深度
    pub max_ast_depth: usize,
    /// AST 最大节点数
    pub max_ast_nodes: usize,
    /// 差异报告的样本上限，`missing` 与 `extra` 共用该上限，
    /// 其余采样字段各自最多保留该数量的样本
    pub max_diff_samples: usize,
    /// 结果集或表快照的最大行数，由外层 Worker 执行
    pub max_rows: usize,
    /// 结果集或表快照的最大总字节数，由外层 Worker 执行
    pub max_result_bytes: usize,
    /// 单行的最大字节数，由外层 Worker 执行
    pub max_single_row_bytes: usize,
    /// 查询可以读取的表，空集表示调用方没有提供表范围，跨数据库访问仍被拒绝
    pub allowed_tables: BTreeSet<String>,
    /// DML 语句可以写入的表，DML 始终要求恰好一个目标表
    pub target_tables: BTreeSet<String>,
    /// 允许出现在表达式中的函数名，不区分 ASCII 大小写，空集拒绝所有函数
    pub allowed_functions: BTreeSet<String>,
}

impl Default for JudgeConfig {
    fn default() -> Self {
        Self {
            task_type: TaskType::Query,
            column_name_policy: ColumnNamePolicy::Ignore,
            max_sql_bytes: 16_384,
            max_sql_tokens: 4_096,
            max_ast_depth: 32,
            max_ast_nodes: 2_000,
            max_diff_samples: 20,
            max_rows: 10_000,
            max_result_bytes: 2 * 1024 * 1024,
            max_single_row_bytes: 256 * 1024,
            allowed_tables: BTreeSet::new(),
            target_tables: BTreeSet::new(),
            allowed_functions: default_allowed_functions(),
        }
    }
}

/// 默认允许的聚合和标量函数，匹配时忽略 ASCII 大小写
fn default_allowed_functions() -> BTreeSet<String> {
    [
        "COUNT", "SUM", "AVG", "MIN", "MAX", "ABS", "ROUND", "COALESCE",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}
