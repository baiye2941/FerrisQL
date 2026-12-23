//! 学生 SQL 进入沙箱前执行的准入策略
//!
//! [`validate_statement`] 负责语法解析、语句类型、表权限和 AST 规则检查
//! 策略拒绝返回 [`PolicyError::Policy`]，解析失败返回 [`PolicyError::Parse`]

use crate::{JudgeConfig, TaskType};
use serde::Serialize;
use sqlparser::ast::{
    AssignmentTarget, Expr, FromTable, Function, GroupByExpr, JoinConstraint, JoinOperator,
    ObjectName, ObjectNamePart, Query, Select, SetExpr, SetOperator, SetQuantifier, Statement,
    TableFactor, TableObject, TableWithJoins, Value, ValueWithSpan, Visit, Visitor, With,
};
use sqlparser::dialect::MySqlDialect;
use sqlparser::parser::Parser;
use sqlparser::tokenizer::{Token, TokenWithSpan, Tokenizer, Whitespace};
use std::collections::BTreeSet;
use std::ops::ControlFlow;
use thiserror::Error;

// 保留 MySQL 可执行注释和优化器提示，交由 scan_tokens 拒绝
sqlparser::derive_dialect!(
    JudgeDialect,
    MySqlDialect,
    preserve_type_id = true,
    overrides = { supports_multiline_comment_hints = false }
);

/// 稳定的拒绝特征标识，例如 `multi_statement`、`table_not_allowed`、
/// `function:sleep`，调用方可据此分类展示或记录
pub type PolicyFeature = String;

/// 准入检查失败的原因
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PolicyError {
    /// SQL 无法解析，或解析出的语句数不为一且原因归于语法
    #[error("SQL parse error: {0}")]
    Parse(String),
    /// SQL 语法合法，但被某条准入规则拒绝
    #[error("SQL rejected by policy: {feature}")]
    Policy { feature: PolicyFeature },
}

/// 语句种类，与 [`TaskType`] 一一对应
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum StatementKind {
    /// 查询（SELECT）
    Query,
    /// 插入（INSERT）
    Insert,
    /// 更新（UPDATE）
    Update,
    /// 删除（DELETE）
    Delete,
}

/// 判断语句类型是否匹配任务类型，查询与三种 DML 各自只对应一种任务，
/// 交叉一律不匹配
impl StatementKind {
    fn matches(self, task_type: TaskType) -> bool {
        matches!(
            (self, task_type),
            (Self::Query, TaskType::Query)
                | (Self::Insert, TaskType::Insert)
                | (Self::Update, TaskType::Update)
                | (Self::Delete, TaskType::Delete)
        )
    }
}

/// 通过准入检查的语句摘要
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ValidatedStatement {
    /// 语句类型
    pub kind: StatementKind,
    /// DML 的写入目标；查询语句为 `None`
    pub target_table: Option<String>,
    /// 读取表集合，包含写入目标，不包含被 CTE 遮蔽的名字
    pub referenced_tables: BTreeSet<String>,
    /// 保留原始 SQL 语句
    pub sql: String,
}

/// 在 SQL 进入沙箱前执行准入检查
///
/// 检查依次覆盖 SQL 字节数、注释与 token、解析结果、任务类型、写入目标、
/// AST 规则和读取表权限，通过检查不代表答案正确
pub fn validate_statement(
    sql: &str,
    config: &JudgeConfig,
) -> Result<ValidatedStatement, PolicyError> {
    if sql.len() > config.max_sql_bytes {
        return Err(policy("sql_too_long"));
    }

    let dialect = JudgeDialect::new();
    let tokens = Tokenizer::new(&dialect, sql)
        .tokenize_with_location()
        .map_err(|error| PolicyError::Parse(error.to_string()))?;

    scan_tokens(&tokens, config)?;

    let statements = Parser::new(&dialect)
        .with_tokens_with_locations(tokens)
        .parse_statements()
        .map_err(|error| PolicyError::Parse(error.to_string()))?;
    if statements.is_empty() {
        return Err(PolicyError::Parse("no SQL statement".to_owned()));
    }
    if statements.len() != 1 {
        return Err(policy("multi_statement"));
    }

    let statement = &statements[0];
    let (kind, target_table) = statement_kind_and_target(statement)?;
    if !kind.matches(config.task_type) {
        return Err(policy("task_type_mismatch"));
    }
    if let Some(table) = &target_table
        && !config.target_tables.contains(table)
    {
        return Err(policy("target_table_not_allowed"));
    }

    let mut visitor = PolicyVisitor::new(config);
    if let ControlFlow::Break(feature) = statements.visit(&mut visitor) {
        return Err(policy(feature));
    }
    let mut referenced_tables = visitor.referenced_tables;
    for table in &referenced_tables {
        if !config.allowed_tables.contains(table) {
            return Err(policy("table_not_allowed"));
        }
    }
    if let Some(target) = &target_table {
        referenced_tables.insert(target.clone());
    }

    Ok(ValidatedStatement {
        kind,
        target_table,
        referenced_tables,
        sql: sql.to_owned(),
    })
}

/// 提取语句种类和单段写入目标表名
fn statement_kind_and_target(
    statement: &Statement,
) -> Result<(StatementKind, Option<String>), PolicyError> {
    match statement {
        Statement::Query(_) => Ok((StatementKind::Query, None)),
        Statement::Insert(insert) => Ok((
            StatementKind::Insert,
            Some(table_object_name(&insert.table).ok_or_else(|| policy("insert_target"))?),
        )),
        Statement::Update(update) => Ok((
            StatementKind::Update,
            Some(table_factor_name(&update.table.relation).ok_or_else(|| policy("update_target"))?),
        )),
        Statement::Delete(delete) => {
            let tables = match &delete.from {
                FromTable::WithFromKeyword(tables) | FromTable::WithoutKeyword(tables) => tables,
            };
            if tables.len() != 1 {
                return Err(policy("delete_target"));
            }
            Ok((
                StatementKind::Delete,
                Some(
                    table_factor_name(&tables[0].relation)
                        .ok_or_else(|| policy("delete_target"))?,
                ),
            ))
        }
        _ => Err(policy("statement_kind")),
    }
}

/// 分词后、解析前的 token 流扫描
///
/// 拒绝 MySQL 可执行注释和优化器提示，并在解析前检查有效 token 数
fn scan_tokens(tokens: &[TokenWithSpan], config: &JudgeConfig) -> Result<(), PolicyError> {
    let mut significant = 0;
    for token in tokens {
        match &token.token {
            Token::Whitespace(Whitespace::MultiLineComment(body)) if body.starts_with('!') => {
                return Err(policy("executable_comment"));
            }
            Token::Whitespace(Whitespace::MultiLineComment(body)) if body.starts_with('+') => {
                return Err(policy("optimizer_hint"));
            }
            Token::Whitespace(_) => {}
            _ => significant += 1,
        }
    }
    if significant > config.max_sql_tokens {
        return Err(policy("sql_too_many_tokens"));
    }
    Ok(())
}

/// 只放行查询和单目标 DML，并拒绝改变读写行为的扩展选项
fn check_statement(statement: &Statement) -> Result<(), PolicyFeature> {
    match statement {
        Statement::Query(_) => Ok(()),
        Statement::Insert(insert) => {
            if insert.ignore
                || insert.replace_into
                || insert.priority.is_some()
                || insert.or.is_some()
                || insert.on.is_some()
                || insert.returning.is_some()
                || insert.output.is_some()
                || insert.multi_table_insert_type.is_some()
                || !insert.multi_table_into_clauses.is_empty()
                || !insert.multi_table_when_clauses.is_empty()
                || insert.multi_table_else_clause.is_some()
                || insert.settings.is_some()
                || insert.partitioned.is_some()
                || insert.overwrite
                || insert.format_clause.is_some()
                || insert.insert_alias.is_some()
            {
                return Err("insert_option".to_owned());
            }
            if insert.table_alias.is_some() || !matches!(insert.table, TableObject::TableName(_)) {
                return Err("insert_target".to_owned());
            }
            insert
                .assignments
                .iter()
                .try_for_each(|assignment| check_assignment_target(&assignment.target))
        }
        Statement::Update(update) => {
            if !update.table.joins.is_empty()
                || update.from.is_some()
                || update.returning.is_some()
                || update.output.is_some()
                || update.or.is_some()
                || !update.order_by.is_empty()
                || update.limit.is_some()
                || !matches!(update.table.relation, TableFactor::Table { .. })
            {
                return Err("update_option".to_owned());
            }
            update
                .assignments
                .iter()
                .try_for_each(|assignment| check_assignment_target(&assignment.target))
        }
        Statement::Delete(delete) => {
            if !delete.tables.is_empty()
                || delete.using.is_some()
                || delete.returning.is_some()
                || delete.output.is_some()
                || !delete.order_by.is_empty()
                || delete.limit.is_some()
            {
                return Err("delete_option".to_owned());
            }
            let tables = match &delete.from {
                FromTable::WithFromKeyword(tables) | FromTable::WithoutKeyword(tables) => tables,
            };
            if tables.len() != 1 || !tables[0].joins.is_empty() {
                return Err("delete_target".to_owned());
            }
            Ok(())
        }
        _ => Err("statement_kind".to_owned()),
    }
}

/// 拒绝查询体的锁、格式和管道选项
fn check_query_options(query: &Query) -> Result<(), PolicyFeature> {
    if !query.locks.is_empty()
        || query.for_clause.is_some()
        || query.settings.is_some()
        || query.format_clause.is_some()
        || !query.pipe_operators.is_empty()
    {
        return Err("query_option".to_owned());
    }
    if let Some(with) = &query.with {
        check_with(with)?;
    }
    Ok(())
}

/// 拒绝递归、重复或带有扩展选项的 CTE；引用可见性由作用域栈检查
fn check_with(with: &With) -> Result<(), PolicyFeature> {
    if with.recursive {
        return Err("recursive_cte".to_owned());
    }
    let mut names = BTreeSet::new();
    for cte in &with.cte_tables {
        if !cte.alias.columns.is_empty() || cte.materialized.is_some() || cte.from.is_some() {
            return Err("cte_option".to_owned());
        }
        if !names.insert(cte.alias.name.value.clone()) {
            return Err("cte_duplicate".to_owned());
        }
    }
    Ok(())
}

/// 拒绝 `DISTINCT ON`、`TOP`、`INTO`、命名窗口等扩展选项
fn check_select(select: &Select) -> Result<(), PolicyFeature> {
    if select
        .distinct
        .as_ref()
        .is_some_and(|distinct| matches!(distinct, sqlparser::ast::Distinct::On(_)))
        || select.top.is_some()
        || select.exclude.is_some()
        || select.into.is_some()
        || !select.lateral_views.is_empty()
        || select.prewhere.is_some()
        || !select.cluster_by.is_empty()
        || !select.distribute_by.is_empty()
        || !select.sort_by.is_empty()
        || select.qualify.is_some()
        || !select.named_window.is_empty()
        || !select.connect_by.is_empty()
        || select
            .select_modifiers
            .as_ref()
            .is_some_and(|m| m.is_any_set())
        || select.value_table_mode.is_some()
    {
        return Err("select_option".to_owned());
    }
    for table in &select.from {
        check_table_with_joins(table)?;
    }
    match &select.group_by {
        GroupByExpr::Expressions(_, modifiers) if modifiers.is_empty() => Ok(()),
        GroupByExpr::Expressions(..) | GroupByExpr::All(_) => Err("group_by_modifier".to_owned()),
    }
}

/// 只放行常规连接类型，拒绝全局连接提示和其他连接变体
fn check_table_with_joins(table: &TableWithJoins) -> Result<(), PolicyFeature> {
    for join in &table.joins {
        if join.global {
            return Err("join_option".to_owned());
        }
        match &join.join_operator {
            JoinOperator::Join(constraint)
            | JoinOperator::Inner(constraint)
            | JoinOperator::Left(constraint)
            | JoinOperator::LeftOuter(constraint)
            | JoinOperator::Right(constraint)
            | JoinOperator::RightOuter(constraint)
            | JoinOperator::CrossJoin(constraint) => check_join_constraint(constraint)?,
            _ => return Err("join_kind".to_owned()),
        }
    }
    Ok(())
}

/// 放行 `ON`、`NATURAL` 和无约束连接；`USING` 中的列名不得带表前缀
fn check_join_constraint(constraint: &JoinConstraint) -> Result<(), PolicyFeature> {
    match constraint {
        JoinConstraint::On(_) | JoinConstraint::Natural | JoinConstraint::None => Ok(()),
        JoinConstraint::Using(columns) => {
            if columns.iter().any(|column| column.0.len() != 1) {
                Err("qualified_column".to_owned())
            } else {
                Ok(())
            }
        }
    }
}

/// 只放行普通表和派生表，并拒绝表选项与 `LATERAL`
fn check_table_factor(factor: &TableFactor) -> Result<(), PolicyFeature> {
    match factor {
        TableFactor::Table {
            args,
            with_hints,
            version,
            with_ordinality,
            partitions,
            json_path,
            sample,
            index_hints,
            ..
        } => {
            if args.is_some()
                || !with_hints.is_empty()
                || version.is_some()
                || *with_ordinality
                || !partitions.is_empty()
                || json_path.is_some()
                || sample.is_some()
                || !index_hints.is_empty()
            {
                return Err("table_option".to_owned());
            }
            Ok(())
        }
        TableFactor::Derived { lateral, .. } => {
            if *lateral {
                Err("lateral".to_owned())
            } else {
                Ok(())
            }
        }
        _ => Err("table_factor".to_owned()),
    }
}

/// 赋值目标允许列名或 `表.列名`，拒绝三段以上的限定名
fn check_assignment_target(target: &AssignmentTarget) -> Result<(), PolicyFeature> {
    let names = match target {
        AssignmentTarget::ColumnName(name) => std::slice::from_ref(name),
        AssignmentTarget::Tuple(names) => names.as_slice(),
    };
    if names.iter().any(|name| name.0.len() > 2) {
        Err("qualified_column".to_owned())
    } else {
        Ok(())
    }
}

/// 提取普通 INSERT 目标的表名
fn table_object_name(table: &TableObject) -> Option<String> {
    match table {
        TableObject::TableName(name) => simple_object_name(name),
        TableObject::TableFunction(_) | TableObject::TableQuery(_) => None,
    }
}

/// 从普通 UPDATE 或 DELETE 表因子提取表名
fn table_factor_name(factor: &TableFactor) -> Option<String> {
    match factor {
        TableFactor::Table { name, .. } => simple_object_name(name),
        _ => None,
    }
}

/// 只接受单段标识符，拒绝跨数据库名称和函数形式的对象名
fn simple_object_name(name: &ObjectName) -> Option<String> {
    if name.0.len() != 1 {
        return None;
    }
    match &name.0[0] {
        ObjectNamePart::Identifier(identifier) => Some(identifier.value.clone()),
        ObjectNamePart::Function(_) => None,
    }
}

/// 将函数名转换为小写
fn normalize_name(name: &str) -> String {
    name.to_ascii_lowercase()
}

/// 在集合中忽略 ASCII 大小写查找函数名
fn contains_ignore_case(names: &BTreeSet<String>, candidate: &str) -> bool {
    names
        .iter()
        .any(|name| name.eq_ignore_ascii_case(candidate))
}

/// 构造 [`PolicyError::Policy`]
fn policy(feature: impl Into<String>) -> PolicyError {
    PolicyError::Policy {
        feature: feature.into(),
    }
}

/// 以 [`ControlFlow::Break`] 终止 AST 遍历
fn reject(feature: impl Into<String>) -> ControlFlow<PolicyFeature> {
    ControlFlow::Break(feature.into())
}

/// 将检查结果转换为 [`ControlFlow`]
fn flow(result: Result<(), PolicyFeature>) -> ControlFlow<PolicyFeature> {
    match result {
        Ok(()) => ControlFlow::Continue(()),
        Err(feature) => reject(feature),
    }
}

/// 单个查询作用域内的 CTE 可见性状态
struct Frame {
    /// 当前查询定义的 CTE 名称
    names: Vec<String>,
    /// 前 `visible` 个名称已经完成定义并允许引用
    visible: usize,
}

/// 执行 AST 规则、CTE 解析和资源预算，并收集基础表引用
struct PolicyVisitor<'a> {
    config: &'a JudgeConfig,
    frames: Vec<Frame>,
    /// 当前 INSERT 尚未把 VALUES 通行证交给查询体
    insert_source: bool,
    referenced_tables: BTreeSet<String>,
    nodes: usize,
    depth: usize,
}

impl<'a> PolicyVisitor<'a> {
    fn new(config: &'a JudgeConfig) -> Self {
        Self {
            config,
            frames: Vec::new(),
            insert_source: false,
            referenced_tables: BTreeSet::new(),
            nodes: 0,
            depth: 0,
        }
    }

    /// 检查查询体；`sqlparser` 缺少 `SetExpr` 访问钩子，因此在此计入 UNION 预算
    fn check_set_expr(&mut self, expr: &SetExpr, allow_values: bool) -> ControlFlow<PolicyFeature> {
        match expr {
            SetExpr::Select(select) => flow(check_select(select)),
            SetExpr::Query(_) => ControlFlow::Continue(()),
            SetExpr::SetOperation {
                op: SetOperator::Union,
                set_quantifier: SetQuantifier::None | SetQuantifier::All | SetQuantifier::Distinct,
                left,
                right,
            } => {
                self.enter()?;
                self.check_set_expr(left, allow_values)?;
                self.check_set_expr(right, allow_values)?;
                self.leave();
                ControlFlow::Continue(())
            }
            SetExpr::Values(_) if allow_values => ControlFlow::Continue(()),
            SetExpr::SetOperation { .. } => reject("set_operation"),
            _ => reject("query_body"),
        }
    }

    /// 记录一个 AST 节点并检查节点数和嵌套深度
    fn enter(&mut self) -> ControlFlow<PolicyFeature> {
        self.nodes += 1;
        self.depth += 1;
        if self.nodes > self.config.max_ast_nodes {
            return reject("ast_too_complex");
        }
        if self.depth > self.config.max_ast_depth {
            return reject("ast_too_deep");
        }
        ControlFlow::Continue(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    /// 仅将已经定义完成的外层或当前层 CTE 视为可见名称
    fn is_cte_visible(&self, name: &str) -> bool {
        self.frames.iter().rev().any(|frame| {
            frame.names[..frame.visible]
                .iter()
                .any(|visible| visible == name)
        })
    }
}

impl Visitor for PolicyVisitor<'_> {
    type Break = PolicyFeature;

    fn pre_visit_query(&mut self, query: &Query) -> ControlFlow<Self::Break> {
        self.enter()?;
        // 通行证只对顶层 INSERT 生效，取走标记可防止泄漏到子查询
        let allow_values = self.frames.is_empty() && std::mem::take(&mut self.insert_source);
        flow(check_query_options(query))?;
        self.check_set_expr(&query.body, allow_values)?;
        let names = query.with.as_ref().map_or_else(Vec::new, |with| {
            with.cte_tables
                .iter()
                .map(|cte| cte.alias.name.value.clone())
                .collect()
        });
        // post_visit_query 每完成一个 CTE 增加 visible，保证只能引用前面的定义
        self.frames.push(Frame { names, visible: 0 });
        ControlFlow::Continue(())
    }

    /// 弹出当前作用域，并让父作用域的下一个 CTE 进入可见状态
    fn post_visit_query(&mut self, _query: &Query) -> ControlFlow<Self::Break> {
        self.leave();
        self.frames.pop();
        if let Some(parent) = self.frames.last_mut()
            && parent.visible < parent.names.len()
        {
            parent.visible += 1;
        }
        ControlFlow::Continue(())
    }

    /// 拒绝限定表名，并记录未被可见 CTE 遮蔽的基础表
    fn pre_visit_relation(&mut self, relation: &ObjectName) -> ControlFlow<Self::Break> {
        self.enter()?;
        if self.frames.is_empty() {
            return ControlFlow::Continue(());
        }
        let Some(name) = simple_object_name(relation) else {
            return reject("qualified_table");
        };
        if !self.is_cte_visible(&name) {
            self.referenced_tables.insert(name);
        }
        ControlFlow::Continue(())
    }

    fn post_visit_relation(&mut self, _relation: &ObjectName) -> ControlFlow<Self::Break> {
        self.leave();
        ControlFlow::Continue(())
    }

    fn pre_visit_table_factor(&mut self, factor: &TableFactor) -> ControlFlow<Self::Break> {
        self.enter()?;
        flow(check_table_factor(factor))
    }

    fn post_visit_table_factor(&mut self, _factor: &TableFactor) -> ControlFlow<Self::Break> {
        self.leave();
        ControlFlow::Continue(())
    }

    /// 检查限定列名、函数白名单和不受支持的表达式
    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<Self::Break> {
        self.enter()?;
        match expr {
            Expr::CompoundIdentifier(parts) if parts.len() > 2 => reject("qualified_column"),
            Expr::Function(function) => {
                if function.over.is_some()
                    || function.filter.is_some()
                    || function.null_treatment.is_some()
                    || !function.within_group.is_empty()
                    || function.uses_odbc_syntax
                {
                    return reject("function_option");
                }
                let name = function_name(function);
                if self.config.allowed_functions.is_empty()
                    || !contains_ignore_case(&self.config.allowed_functions, &name)
                {
                    reject(format!("function:{name}"))
                } else {
                    ControlFlow::Continue(())
                }
            }
            Expr::Value(value) if matches!(&value.value, Value::Placeholder(_)) => {
                reject("variable")
            }
            Expr::CompoundFieldAccess { .. }
            | Expr::JsonAccess { .. }
            | Expr::MatchAgainst { .. }
            | Expr::Lambda(_)
            | Expr::MemberOf(_) => reject("unsupported_expression"),
            _ => ControlFlow::Continue(()),
        }
    }

    fn post_visit_expr(&mut self, _expr: &Expr) -> ControlFlow<Self::Break> {
        self.leave();
        ControlFlow::Continue(())
    }

    /// 登记 INSERT 数据源并执行语句级检查
    fn pre_visit_statement(&mut self, statement: &Statement) -> ControlFlow<Self::Break> {
        self.enter()?;
        if let Statement::Insert(insert) = statement {
            self.insert_source = insert.source.is_some();
        }
        flow(check_statement(statement))
    }

    fn post_visit_statement(&mut self, _statement: &Statement) -> ControlFlow<Self::Break> {
        self.leave();
        ControlFlow::Continue(())
    }

    fn pre_visit_value(&mut self, _value: &ValueWithSpan) -> ControlFlow<Self::Break> {
        self.enter()
    }

    fn post_visit_value(&mut self, _value: &ValueWithSpan) -> ControlFlow<Self::Break> {
        self.leave();
        ControlFlow::Continue(())
    }
}

/// 提取函数名并转换为小写
fn function_name(function: &Function) -> String {
    normalize_name(&function.name.to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn query_config() -> JudgeConfig {
        let mut config = JudgeConfig::default();
        config.allowed_tables.insert("t".into());
        config.target_tables.insert("t".into());
        config
    }

    #[test]
    fn accepts_a_single_query_but_does_not_claim_it_is_correct() {
        let result = match validate_statement("SELECT value FROM t", &query_config()) {
            Ok(result) => result,
            Err(error) => panic!("expected a valid query, got {error}"),
        };
        assert_eq!(result.kind, StatementKind::Query);
        assert_eq!(result.referenced_tables, BTreeSet::from(["t".to_owned()]));
    }

    #[test]
    fn separates_parse_error_from_policy_rejection() {
        assert!(matches!(
            validate_statement("SELECT FROM", &query_config()),
            Err(PolicyError::Parse(_))
        ));
        assert!(matches!(
            validate_statement("SELECT 1; SELECT 2", &query_config()),
            Err(PolicyError::Policy { feature }) if feature == "multi_statement"
        ));
    }

    #[test]
    fn semicolon_inside_a_string_is_not_a_second_statement() {
        assert!(validate_statement("SELECT ';' FROM t", &query_config()).is_ok());
    }

    #[test]
    fn dangerous_nested_function_is_rejected() {
        let result = validate_statement(
            "SELECT value FROM t WHERE value IN (SELECT value FROM t WHERE SLEEP(1))",
            &query_config(),
        );
        assert!(matches!(
            result,
            Err(PolicyError::Policy { feature }) if feature == "function:sleep"
        ));
    }

    #[test]
    fn executable_comments_and_hints_are_rejected_outside_literals() {
        assert!(matches!(
            validate_statement("SELECT /*!40101 1 */ FROM t", &query_config()),
            Err(PolicyError::Policy { feature }) if feature == "executable_comment"
        ));
        assert!(matches!(
            validate_statement("SELECT /*+ MAX_EXECUTION_TIME(1) */ 1", &query_config()),
            Err(PolicyError::Policy { feature }) if feature == "optimizer_hint"
        ));
        assert!(validate_statement("SELECT '/*+ not a hint */' FROM t", &query_config()).is_ok());
    }

    #[test]
    fn cross_database_table_is_rejected() {
        assert!(matches!(
            validate_statement("SELECT value FROM other_db.t", &query_config()),
            Err(PolicyError::Policy { feature }) if feature == "qualified_table"
        ));
    }

    #[test]
    fn dml_must_match_task_and_have_one_allowed_target() {
        let mut config = query_config();
        config.task_type = TaskType::Update;
        let result = match validate_statement("UPDATE t SET value = 2 WHERE id = 1", &config) {
            Ok(result) => result,
            Err(error) => panic!("expected a valid update, got {error}"),
        };
        assert_eq!(result.kind, StatementKind::Update);
        assert_eq!(result.target_table.as_deref(), Some("t"));
        assert!(matches!(
            validate_statement("DELETE FROM t", &query_config()),
            Err(PolicyError::Policy { feature }) if feature == "task_type_mismatch"
        ));
    }

    #[test]
    fn each_supported_statement_matches_only_its_task_type() {
        let cases = [
            (TaskType::Query, "SELECT value FROM t"),
            (TaskType::Insert, "INSERT INTO t (value) VALUES (1)"),
            (TaskType::Update, "UPDATE t SET value = 1"),
            (TaskType::Delete, "DELETE FROM t"),
        ];
        let task_types = [
            TaskType::Query,
            TaskType::Insert,
            TaskType::Update,
            TaskType::Delete,
        ];

        for (expected_task, sql) in cases {
            for task_type in task_types {
                let mut config = query_config();
                config.task_type = task_type;
                let result = validate_statement(sql, &config);

                if task_type == expected_task {
                    assert!(result.is_ok(), "{sql} should be accepted for {task_type:?}");
                } else {
                    assert!(
                        matches!(result, Err(PolicyError::Policy { feature }) if feature == "task_type_mismatch"),
                        "{sql} should be rejected for {task_type:?}"
                    );
                }
            }
        }
    }

    #[test]
    fn recursive_cte_is_rejected() {
        assert!(matches!(
            validate_statement(
                "WITH RECURSIVE r AS (SELECT 1) SELECT * FROM r",
                &query_config()
            ),
            Err(PolicyError::Policy { feature }) if feature == "recursive_cte"
        ));
    }

    fn insert_config() -> JudgeConfig {
        let mut config = query_config();
        config.task_type = TaskType::Insert;
        config
    }

    fn rejected_by(sql: &str, config: &JudgeConfig) -> Option<String> {
        match validate_statement(sql, config) {
            Err(PolicyError::Policy { feature }) => Some(feature),
            _ => None,
        }
    }

    #[test]
    fn cte_self_reference_cannot_hide_a_base_table() {
        assert_eq!(
            rejected_by(
                "WITH secret AS (SELECT value FROM secret) SELECT value FROM secret",
                &query_config()
            ),
            Some("table_not_allowed".to_owned())
        );
    }

    #[test]
    fn cte_forward_reference_resolves_to_base_table() {
        assert_eq!(
            rejected_by(
                "WITH a AS (SELECT value FROM secret), secret AS (SELECT 1 AS value) SELECT value FROM a",
                &query_config()
            ),
            Some("table_not_allowed".to_owned())
        );
    }

    #[test]
    fn derived_table_cte_self_reference_cannot_hide_a_base_table() {
        assert_eq!(
            rejected_by(
                "SELECT value FROM (WITH secret AS (SELECT value FROM secret) SELECT value FROM secret) AS d",
                &query_config()
            ),
            Some("table_not_allowed".to_owned())
        );
    }

    #[test]
    fn earlier_cte_is_visible_to_later_cte_and_main_query() {
        assert!(
            validate_statement(
                "WITH b AS (SELECT 1 AS value), a AS (SELECT value FROM b) SELECT value FROM a",
                &query_config()
            )
            .is_ok()
        );
    }

    #[test]
    fn nested_subquery_cte_is_not_a_base_table() {
        assert!(
            validate_statement(
                "SELECT value FROM t WHERE value IN (WITH c AS (SELECT 1 AS value) SELECT value FROM c)",
                &query_config()
            )
            .is_ok()
        );
    }

    #[test]
    fn insert_source_cte_is_not_a_base_table() {
        let result = validate_statement(
            "INSERT INTO t (value) WITH c AS (SELECT 1 AS value) SELECT value FROM c",
            &insert_config(),
        );
        assert!(
            matches!(result, Ok(ref validated) if validated.referenced_tables == BTreeSet::from(["t".to_owned()]))
        );
    }

    #[test]
    fn duplicate_cte_names_are_rejected() {
        assert_eq!(
            rejected_by(
                "WITH a AS (SELECT 1 AS value), a AS (SELECT 2 AS value) SELECT value FROM a",
                &query_config()
            ),
            Some("cte_duplicate".to_owned())
        );
    }

    #[test]
    fn expression_subquery_locking_read_is_rejected() {
        assert_eq!(
            rejected_by(
                "SELECT value FROM t WHERE value IN (SELECT value FROM t FOR UPDATE)",
                &query_config()
            ),
            Some("query_option".to_owned())
        );
    }

    #[test]
    fn expression_subquery_set_operation_is_rejected() {
        assert_eq!(
            rejected_by(
                "SELECT value FROM t WHERE value IN (SELECT value FROM t INTERSECT SELECT value FROM t)",
                &query_config()
            ),
            Some("set_operation".to_owned())
        );
    }

    #[test]
    fn expression_subquery_recursive_cte_is_rejected() {
        assert_eq!(
            rejected_by(
                "SELECT value FROM t WHERE value IN (WITH RECURSIVE t AS (SELECT 1 AS value UNION ALL SELECT value + 1 FROM t WHERE value < 10) SELECT value FROM t)",
                &query_config()
            ),
            Some("recursive_cte".to_owned())
        );
    }

    #[test]
    fn line_comment_quote_cannot_hide_an_executable_comment() {
        assert_eq!(
            rejected_by(
                "SELECT value FROM t -- it's\n/*! , SLEEP(1) */",
                &query_config()
            ),
            Some("executable_comment".to_owned())
        );
    }

    #[test]
    fn hash_comment_quote_cannot_hide_an_executable_comment() {
        assert_eq!(
            rejected_by(
                "SELECT value FROM t # it's\n/*! , SLEEP(1) */",
                &query_config()
            ),
            Some("executable_comment".to_owned())
        );
    }

    #[test]
    fn block_comment_quote_cannot_hide_an_executable_comment() {
        assert_eq!(
            rejected_by(
                "SELECT value FROM t /* it's */ /*! , SLEEP(1) */",
                &query_config()
            ),
            Some("executable_comment".to_owned())
        );
    }

    #[test]
    fn hint_marker_inside_a_line_comment_is_not_a_hint() {
        assert!(validate_statement("SELECT value FROM t -- /*+ x */", &query_config()).is_ok());
    }

    #[test]
    fn oversized_token_stream_is_rejected_before_parsing() {
        let items = vec!["1"; 2100].join(", ");
        let sql = format!("SELECT {items} FROM t");
        assert_eq!(
            rejected_by(&sql, &query_config()),
            Some("sql_too_many_tokens".to_owned())
        );
    }

    #[test]
    fn sql_byte_and_ast_node_limits_are_enforced() {
        let sql = "SELECT 1";
        let mut config = query_config();
        config.max_sql_bytes = sql.len() - 1;
        assert_eq!(rejected_by(sql, &config), Some("sql_too_long".to_owned()));

        config.max_sql_bytes = sql.len();
        config.max_ast_nodes = 1;
        assert_eq!(
            rejected_by(sql, &config),
            Some("ast_too_complex".to_owned())
        );
    }

    #[test]
    fn unsupported_query_and_dml_options_are_rejected() {
        let cases = [
            (
                TaskType::Query,
                "SELECT value FROM t WHERE value = ?",
                "variable",
            ),
            (
                TaskType::Query,
                "SELECT value FROM t GROUP BY ALL",
                "group_by_modifier",
            ),
            (
                TaskType::Query,
                "SELECT SUM(value) OVER () FROM t",
                "function_option",
            ),
            (
                TaskType::Insert,
                "INSERT IGNORE INTO t (value) VALUES (1)",
                "insert_option",
            ),
            (
                TaskType::Update,
                "UPDATE t SET value = 1 LIMIT 1",
                "update_option",
            ),
            (
                TaskType::Delete,
                "DELETE FROM t ORDER BY value",
                "delete_option",
            ),
        ];

        for (task_type, sql, expected_feature) in cases {
            let mut config = query_config();
            config.task_type = task_type;
            let result = validate_statement(sql, &config);
            assert_eq!(
                match &result {
                    Err(PolicyError::Policy { feature }) => Some(feature.as_str()),
                    _ => None,
                },
                Some(expected_feature),
                "unexpected validation result for {sql}: {result:?}"
            );
        }
    }

    #[test]
    fn or_chain_depth_threshold_is_unchanged() {
        let chain = |terms: usize| {
            let predicate = (1..=terms)
                .map(|i| format!("value = {i}"))
                .collect::<Vec<_>>()
                .join(" OR ");
            format!("SELECT value FROM t WHERE {predicate}")
        };
        assert!(validate_statement(&chain(28), &query_config()).is_ok());
        assert_eq!(
            rejected_by(&chain(30), &query_config()),
            Some("ast_too_deep".to_owned())
        );
    }

    #[test]
    fn table_names_are_case_sensitive_like_the_sandbox() {
        assert_eq!(
            rejected_by("SELECT value FROM T", &query_config()),
            Some("table_not_allowed".to_owned())
        );
    }

    #[test]
    fn target_table_names_are_case_sensitive() {
        let mut config = query_config();
        config.task_type = TaskType::Update;
        assert_eq!(
            rejected_by("UPDATE T SET value = 2", &config),
            Some("target_table_not_allowed".to_owned())
        );
    }

    #[test]
    fn cte_names_are_case_sensitive_so_a_base_table_cannot_be_hidden() {
        assert_eq!(
            rejected_by(
                "WITH Secret AS (SELECT 1 AS value) SELECT value FROM secret",
                &query_config()
            ),
            Some("table_not_allowed".to_owned())
        );
    }

    #[test]
    fn table_names_keep_their_case_in_the_result() {
        let mut config = JudgeConfig::default();
        config.allowed_tables.insert("Tbl".into());
        let result = match validate_statement("SELECT value FROM Tbl", &config) {
            Ok(result) => result,
            Err(error) => panic!("expected Tbl to be allowed, got {error}"),
        };
        assert_eq!(result.referenced_tables, BTreeSet::from(["Tbl".to_owned()]));
    }

    #[test]
    fn function_names_stay_case_insensitive() {
        assert!(validate_statement("SELECT count(value) FROM t", &query_config()).is_ok());
    }
}
