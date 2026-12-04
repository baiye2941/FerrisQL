use base64::{Engine, engine::general_purpose::STANDARD};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

/// 判题器解码 MySQL 值后使用的类型族。
///
/// 规范化后，整数和小数故意共用数值比较族，并以 `Cell::Decimal` 表示，
/// 因此 `1`、`1.0` 和 `1.00` 按数值比较，而文本 `"1"` 仍保持文本类型。
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum TypeFamily {
    Integer,
    Decimal, // 定点小数
    Text,
    Date,
    DateTime,
    Bytes,
    Boolean,
    Float,
    Unknown,
}

// Integer 和 Decimal 可以互相兼容；
// 其他类型只能和自身兼容。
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
}

/// 规范化后的数据库值
/// 没有 Integer 和 Boolean, 因为都使用 Cell::Decimal(String)
/// Boolean 也会被规范化为 Cell::Decimal("0 / 1")
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Cell {
    Null,
    Decimal(String), // 使用 String, 而不是 f64, 避免精度问题
    Text(String),
    Date(String),
    DateTime(String),
    Bytes(Vec<u8>),
}

// 自定义反序列化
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
        match kind {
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
        }
    }
}

impl Cell {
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

// 自定义序列化
impl Serialize for Cell {
    fn serialize<S>(&self, serializer: S) -> Result<S::Ok, S::Error>
    where
        S: serde::Serializer,
    {
        use serde::ser::SerializeStruct;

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

/// 规范化后的结果行，单元格保持数据库列顺序。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct Row {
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

/// 即使结果集为零行，也要保留的元数据。
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct ColumnMeta {
    pub name: String,
    pub type_family: TypeFamily,
    #[serde(default)]
    pub is_auto_increment: bool,
}

impl ColumnMeta {
    pub fn new(name: impl Into<String>, type_family: TypeFamily) -> Self {
        Self {
            name: name.into(),
            type_family,
            is_auto_increment: false,
        }
    }
}

/// Worker 在有限解码后返回的结果集。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ResultSet {
    pub columns: Vec<ColumnMeta>,
    pub rows: Vec<Row>,
}

impl ResultSet {
    pub fn new(columns: Vec<ColumnMeta>, rows: Vec<Row>) -> Self {
        Self { columns, rows }
    }
}

pub type Expected = ResultSet; // 别名，表示参考答案产生的结果
pub type Actual = ResultSet; // 别名，表示学生 SQL 实际产生的结果

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "UPPERCASE")]
pub enum ComparisonMode {
    #[default]
    Bag, // 忽视行顺序，多重集合
    Ordered, // 行顺序一致, 集合
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "UPPERCASE")]
pub enum ColumnNamePolicy {
    #[default]
    Ignore, // 只比较列数、列类型和列位置，不比较列名
    Exact, // 列名也必须相同
}

impl ColumnNamePolicy {
    /// 早期设计草案使用的兼容名称。
    pub const STRICT: Self = Self::Exact;
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "UPPERCASE")]
pub enum TextPolicy {
    #[default]
    Exact, // 精确文本匹配
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "UPPERCASE")]
pub enum TaskType {
    #[default]
    Query, // 查询
    Insert, // 插入
    Update, // 更新
    Delete, // 删除
}

/// 比较和策略校验共用的配置。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct JudgeConfig {
    pub task_type: TaskType, // Query, Insert, Update or Delete
    pub comparison_mode: ComparisonMode,
    pub column_name_policy: ColumnNamePolicy,
    pub text_policy: TextPolicy,
    pub max_sql_bytes: usize,
    pub max_ast_depth: usize,
    pub max_ast_nodes: usize,
    pub max_diff_samples: usize,
    pub max_rows: usize,
    pub max_result_bytes: usize,
    pub max_single_row_bytes: usize,
    /// 查询可以读取的表。空集表示调用方没有提供表范围，并不意味着
    /// 允许跨数据库访问。
    pub allowed_tables: BTreeSet<String>,
    /// DML 语句可以写入的表。即使该集合为空，DML 仍要求恰好一个目标表。
    pub target_tables: BTreeSet<String>,
    pub allowed_functions: BTreeSet<String>,
}

impl Default for JudgeConfig {
    fn default() -> Self {
        Self {
            task_type: TaskType::Query,
            comparison_mode: ComparisonMode::Bag,
            column_name_policy: ColumnNamePolicy::Ignore,
            text_policy: TextPolicy::Exact,
            max_sql_bytes: 16_384,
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

fn default_allowed_functions() -> BTreeSet<String> {
    [
        "COUNT", "SUM", "AVG", "MIN", "MAX", "ABS", "ROUND", "COALESCE",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect()
}
