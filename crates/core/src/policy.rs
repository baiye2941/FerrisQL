//! SQL 准入策略

use crate::{JudgeConfig, TaskType};
use serde::Serialize;
use sqlparser::ast::{
    AssignmentTarget, Expr, FromTable, Function, GroupByExpr, JoinConstraint, JoinOperator,
    ObjectName, ObjectNamePart, Query, Select, SelectItem, SetExpr, SetOperator, SetQuantifier,
    Statement, TableFactor, TableObject, TableWithJoins, Value, Visit, Visitor, With,
};
use sqlparser::dialect::MySqlDialect;
use sqlparser::parser::Parser;
use std::collections::BTreeSet;
use std::ops::ControlFlow;
use thiserror::Error;

pub type PolicyFeature = String;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PolicyError {
    #[error("SQL parse error: {0}")]
    Parse(String),
    #[error("SQL rejected by policy: {feature}")]
    Policy { feature: PolicyFeature },
}

/// 设计文档使用的兼容别名。
pub type SqlPolicyError = PolicyError;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum StatementKind {
    Query,  // 查询
    Insert, // 插入
    Update, // 更新
    Delete, // 删除
}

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

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ValidatedStatement {
    pub kind: StatementKind,                 // 语句类型
    pub target_table: Option<String>,        // DML的写入目标: 查询为 None
    pub referenced_tables: BTreeSet<String>, // 读取 / 涉及的表集合
    pub sql: String,                         // 保留原始 SQL 语句
}

/// 在进入沙箱连接之前解析并校验一条学生提交的 SQL。
/// 这是准入检查，不负责判定答案是否正确：通过策略检查的语句仍需执行，
/// 并与参考结果或表快照比较。
pub fn validate_statement(
    sql: &str,
    config: &JudgeConfig,
) -> Result<ValidatedStatement, PolicyError> {
    if sql.len() > config.max_sql_bytes {
        return Err(policy("sql_too_long"));
    }
    scan_dangerous_comments(sql)?;

    let dialect = MySqlDialect {};
    let statements =
        Parser::parse_sql(&dialect, sql).map_err(|error| PolicyError::Parse(error.to_string()))?;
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
        && !contains_normalized(&config.target_tables, table)
    {
        return Err(policy("target_table_not_allowed"));
    }

    let cte_names = collect_cte_names(statement);
    validate_statement_shape(statement, config, &cte_names)?;

    let mut collector = AstCollector::new(config);
    if statements.visit(&mut collector).is_break() {
        return Err(policy(
            collector.error.unwrap_or_else(|| "ast_rejected".to_owned()),
        ));
    }
    if let Some(feature) = collector.error {
        return Err(policy(feature));
    }

    let mut referenced_tables = collector
        .referenced_tables
        .into_iter()
        .filter(|table| !cte_names.contains(table))
        .collect::<BTreeSet<_>>();
    for table in &referenced_tables {
        if !contains_normalized(&config.allowed_tables, table) {
            return Err(policy("table_not_allowed"));
        }
    }
    // 让公开结果保持确定，且不暴露 CTE 的实现细节。DML 目标表是真实表，
    // 所以仍保留在集合中。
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

fn statement_kind_and_target(
    statement: &Statement,
) -> Result<(StatementKind, Option<String>), PolicyError> {
    match statement {
        Statement::Query(_) => Ok((StatementKind::Query, None)),
        Statement::Insert(insert) => Ok((
            StatementKind::Insert,
            Some(table_object_name(&insert.table).ok_or_else(|| policy("insert_target"))?),
        )),
        Statement::Update { table, .. } => Ok((
            StatementKind::Update,
            Some(table_factor_name(&table.relation).ok_or_else(|| policy("update_target"))?),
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

fn validate_statement_shape(
    statement: &Statement,
    config: &JudgeConfig,
    cte_names: &BTreeSet<String>,
) -> Result<(), PolicyError> {
    match statement {
        Statement::Query(query) => validate_query(query, config, cte_names, false),
        Statement::Insert(insert) => {
            if insert.ignore
                || insert.replace_into
                || insert.priority.is_some()
                || insert.or.is_some()
                || insert.on.is_some()
                || insert.returning.is_some()
                || insert.settings.is_some()
                || insert.partitioned.is_some()
                || insert.overwrite
                || insert.format_clause.is_some()
                || insert.insert_alias.is_some()
            {
                return Err(policy("insert_option"));
            }
            if insert.table_alias.is_some() || !matches!(insert.table, TableObject::TableName(_)) {
                return Err(policy("insert_target"));
            }
            for assignment in &insert.assignments {
                validate_expr(&assignment.value)?;
            }
            if let Some(source) = &insert.source {
                validate_query(source, config, cte_names, true)?;
            }
            Ok(())
        }
        Statement::Update {
            table,
            assignments,
            from,
            selection,
            returning,
            or,
            limit,
        } => {
            if !table.joins.is_empty()
                || from.is_some()
                || returning.is_some()
                || or.is_some()
                || limit.is_some()
                || !matches!(table.relation, TableFactor::Table { .. })
            {
                return Err(policy("update_option"));
            }
            validate_table_factor(&table.relation, config, cte_names)?;
            for assignment in assignments {
                validate_assignment_target(&assignment.target)?;
                validate_expr(&assignment.value)?;
            }
            if let Some(selection) = selection {
                validate_expr(selection)?;
            }
            Ok(())
        }
        Statement::Delete(delete) => {
            if !delete.tables.is_empty()
                || delete.using.is_some()
                || delete.returning.is_some()
                || !delete.order_by.is_empty()
                || delete.limit.is_some()
            {
                return Err(policy("delete_option"));
            }
            let tables = match &delete.from {
                FromTable::WithFromKeyword(tables) | FromTable::WithoutKeyword(tables) => tables,
            };
            if tables.len() != 1 || !tables[0].joins.is_empty() {
                return Err(policy("delete_target"));
            }
            validate_table_factor(&tables[0].relation, config, cte_names)?;
            if let Some(selection) = &delete.selection {
                validate_expr(selection)?;
            }
            Ok(())
        }
        _ => Err(policy("statement_kind")),
    }
}

fn validate_query(
    query: &Query,
    config: &JudgeConfig,
    cte_names: &BTreeSet<String>,
    allow_values: bool,
) -> Result<(), PolicyError> {
    if !query.locks.is_empty()
        || query.for_clause.is_some()
        || query.settings.is_some()
        || query.format_clause.is_some()
        || !query.pipe_operators.is_empty()
    {
        return Err(policy("query_option"));
    }
    if let Some(with) = &query.with {
        validate_with(with, config, cte_names)?;
    }
    validate_set_expr(&query.body, config, cte_names, allow_values)
}

fn validate_with(
    with: &With,
    config: &JudgeConfig,
    cte_names: &BTreeSet<String>,
) -> Result<(), PolicyError> {
    if with.recursive {
        return Err(policy("recursive_cte"));
    }
    for cte in &with.cte_tables {
        if !cte.alias.columns.is_empty() || cte.materialized.is_some() || cte.from.is_some() {
            return Err(policy("cte_option"));
        }
        validate_query(&cte.query, config, cte_names, false)?;
    }
    Ok(())
}

fn validate_set_expr(
    expression: &SetExpr,
    config: &JudgeConfig,
    cte_names: &BTreeSet<String>,
    allow_values: bool,
) -> Result<(), PolicyError> {
    match expression {
        SetExpr::Select(select) => validate_select(select, config, cte_names),
        SetExpr::Query(query) => validate_query(query, config, cte_names, allow_values),
        SetExpr::SetOperation {
            op: SetOperator::Union,
            set_quantifier: SetQuantifier::None | SetQuantifier::All | SetQuantifier::Distinct,
            left,
            right,
        } => {
            validate_set_expr(left, config, cte_names, allow_values)?;
            validate_set_expr(right, config, cte_names, allow_values)
        }
        SetExpr::Values(values) if allow_values => {
            for row in &values.rows {
                for expr in row {
                    validate_expr(expr)?;
                }
            }
            Ok(())
        }
        SetExpr::SetOperation { .. } => Err(policy("set_operation")),
        _ => Err(policy("query_body")),
    }
}

fn validate_select(
    select: &Select,
    config: &JudgeConfig,
    cte_names: &BTreeSet<String>,
) -> Result<(), PolicyError> {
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
        || select.connect_by.is_some()
        || select.value_table_mode.is_some()
    {
        return Err(policy("select_option"));
    }
    for item in &select.projection {
        match item {
            SelectItem::UnnamedExpr(expr) | SelectItem::ExprWithAlias { expr, .. } => {
                validate_expr(expr)?
            }
            SelectItem::QualifiedWildcard(_, _) | SelectItem::Wildcard(_) => {}
        }
    }
    for table in &select.from {
        validate_table_with_joins(table, config, cte_names)?;
    }
    if let Some(prewhere) = &select.prewhere {
        validate_expr(prewhere)?;
    }
    if let Some(selection) = &select.selection {
        validate_expr(selection)?;
    }
    match &select.group_by {
        GroupByExpr::Expressions(expressions, modifiers) => {
            if !modifiers.is_empty() {
                return Err(policy("group_by_modifier"));
            }
            for expression in expressions {
                validate_expr(expression)?;
            }
        }
        GroupByExpr::All(_) => return Err(policy("group_by_modifier")),
    }
    if let Some(having) = &select.having {
        validate_expr(having)?;
    }
    Ok(())
}

fn validate_table_with_joins(
    table: &TableWithJoins,
    config: &JudgeConfig,
    cte_names: &BTreeSet<String>,
) -> Result<(), PolicyError> {
    validate_table_factor(&table.relation, config, cte_names)?;
    for join in &table.joins {
        if join.global {
            return Err(policy("join_option"));
        }
        match &join.join_operator {
            JoinOperator::Join(constraint)
            | JoinOperator::Inner(constraint)
            | JoinOperator::Left(constraint)
            | JoinOperator::LeftOuter(constraint)
            | JoinOperator::Right(constraint)
            | JoinOperator::RightOuter(constraint)
            | JoinOperator::CrossJoin(constraint) => {
                validate_join_constraint(constraint)?;
            }
            _ => return Err(policy("join_kind")),
        }
        validate_table_factor(&join.relation, config, cte_names)?;
    }
    Ok(())
}

fn validate_join_constraint(constraint: &JoinConstraint) -> Result<(), PolicyError> {
    match constraint {
        JoinConstraint::On(expr) => validate_expr(expr),
        JoinConstraint::Using(columns) => {
            if columns.iter().any(|column| column.0.len() != 1) {
                Err(policy("qualified_column"))
            } else {
                Ok(())
            }
        }
        JoinConstraint::Natural | JoinConstraint::None => Ok(()),
    }
}

fn validate_table_factor(
    factor: &TableFactor,
    config: &JudgeConfig,
    cte_names: &BTreeSet<String>,
) -> Result<(), PolicyError> {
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
                return Err(policy("table_option"));
            }
            Ok(())
        }
        TableFactor::Derived {
            lateral, subquery, ..
        } => {
            if *lateral {
                return Err(policy("lateral"));
            }
            validate_query(subquery, config, cte_names, false)
        }
        _ => Err(policy("table_factor")),
    }
}

fn validate_assignment_target(target: &AssignmentTarget) -> Result<(), PolicyError> {
    let names = match target {
        AssignmentTarget::ColumnName(name) => std::slice::from_ref(name),
        AssignmentTarget::Tuple(names) => names.as_slice(),
    };
    if names.iter().any(|name| name.0.len() > 2) {
        Err(policy("qualified_column"))
    } else {
        Ok(())
    }
}

fn validate_expr(expr: &Expr) -> Result<(), PolicyError> {
    let mut validator = ExprValidator { error: None };
    if expr.visit(&mut validator).is_break() {
        return Err(policy(
            validator.error.unwrap_or_else(|| "expression".to_owned()),
        ));
    }
    if let Some(error) = validator.error {
        Err(policy(error))
    } else {
        Ok(())
    }
}

fn table_object_name(table: &TableObject) -> Option<String> {
    match table {
        TableObject::TableName(name) => simple_object_name(name),
        TableObject::TableFunction(_) => None,
    }
}

fn table_factor_name(factor: &TableFactor) -> Option<String> {
    match factor {
        TableFactor::Table { name, .. } => simple_object_name(name),
        _ => None,
    }
}

fn simple_object_name(name: &ObjectName) -> Option<String> {
    if name.0.len() != 1 {
        return None;
    }
    match &name.0[0] {
        ObjectNamePart::Identifier(identifier) => Some(normalize_name(&identifier.value)),
        ObjectNamePart::Function(_) => None,
    }
}

fn normalize_name(name: &str) -> String {
    name.to_ascii_lowercase()
}

fn contains_normalized(names: &BTreeSet<String>, candidate: &str) -> bool {
    names.iter().any(|name| normalize_name(name) == candidate)
}

fn collect_cte_names(statement: &Statement) -> BTreeSet<String> {
    let mut names = BTreeSet::new();
    if let Statement::Query(query) = statement {
        collect_query_ctes(query, &mut names);
    }
    names
}

fn collect_query_ctes(query: &Query, names: &mut BTreeSet<String>) {
    if let Some(with) = &query.with {
        for cte in &with.cte_tables {
            names.insert(normalize_name(&cte.alias.name.value));
            collect_query_ctes(&cte.query, names);
        }
    }
    collect_set_expr_ctes(&query.body, names);
}

fn collect_set_expr_ctes(expression: &SetExpr, names: &mut BTreeSet<String>) {
    match expression {
        SetExpr::Select(select) => {
            for table in &select.from {
                collect_table_ctes(table, names);
            }
        }
        SetExpr::Query(query) => collect_query_ctes(query, names),
        SetExpr::SetOperation { left, right, .. } => {
            collect_set_expr_ctes(left, names);
            collect_set_expr_ctes(right, names);
        }
        SetExpr::Insert(statement) | SetExpr::Update(statement) | SetExpr::Delete(statement) => {
            let _ = statement;
        }
        SetExpr::Values(_) | SetExpr::Merge(_) | SetExpr::Table(_) => {}
    }
}

fn collect_table_ctes(table: &TableWithJoins, names: &mut BTreeSet<String>) {
    collect_factor_ctes(&table.relation, names);
    for join in &table.joins {
        collect_factor_ctes(&join.relation, names);
    }
}

fn collect_factor_ctes(factor: &TableFactor, names: &mut BTreeSet<String>) {
    if let TableFactor::Derived { subquery, .. } = factor {
        collect_query_ctes(subquery, names);
    }
}

fn policy(feature: impl Into<String>) -> PolicyError {
    PolicyError::Policy {
        feature: feature.into(),
    }
}

fn scan_dangerous_comments(sql: &str) -> Result<(), PolicyError> {
    let bytes = sql.as_bytes();
    let mut index = 0;
    let mut quote = None;
    while index < bytes.len() {
        let byte = bytes[index];
        if let Some(delimiter) = quote {
            if byte == b'\\' && delimiter != b'`' {
                index += 2;
                continue;
            }
            if byte == delimiter {
                if index + 1 < bytes.len() && bytes[index + 1] == delimiter {
                    index += 2;
                    continue;
                }
                quote = None;
            }
            index += 1;
            continue;
        }
        match byte {
            b'\'' | b'"' | b'`' => {
                quote = Some(byte);
                index += 1;
            }
            b'/' if index + 1 < bytes.len() && bytes[index + 1] == b'*' => {
                let marker = bytes.get(index + 2).copied();
                if matches!(marker, Some(b'!') | Some(b'+')) {
                    return Err(policy(if marker == Some(b'!') {
                        "executable_comment"
                    } else {
                        "optimizer_hint"
                    }));
                }
                index += 2;
            }
            _ => index += 1,
        }
    }
    Ok(())
}

struct AstCollector<'a> {
    config: &'a JudgeConfig,
    referenced_tables: BTreeSet<String>,
    nodes: usize,
    depth: usize,
    error: Option<String>,
}

impl<'a> AstCollector<'a> {
    fn new(config: &'a JudgeConfig) -> Self {
        Self {
            config,
            referenced_tables: BTreeSet::new(),
            nodes: 0,
            depth: 0,
            error: None,
        }
    }

    fn enter(&mut self) -> ControlFlow<()> {
        self.nodes += 1;
        self.depth += 1;
        if self.nodes > self.config.max_ast_nodes {
            self.error = Some("ast_too_complex".to_owned());
            return ControlFlow::Break(());
        }
        if self.depth > self.config.max_ast_depth {
            self.error = Some("ast_too_deep".to_owned());
            return ControlFlow::Break(());
        }
        ControlFlow::Continue(())
    }

    fn leave(&mut self) {
        self.depth = self.depth.saturating_sub(1);
    }

    fn reject(&mut self, feature: impl Into<String>) -> ControlFlow<()> {
        self.error = Some(feature.into());
        ControlFlow::Break(())
    }
}

impl Visitor for AstCollector<'_> {
    type Break = ();

    fn pre_visit_query(&mut self, _query: &Query) -> ControlFlow<Self::Break> {
        self.enter()
    }

    fn post_visit_query(&mut self, _query: &Query) -> ControlFlow<Self::Break> {
        self.leave();
        ControlFlow::Continue(())
    }

    fn pre_visit_relation(&mut self, relation: &ObjectName) -> ControlFlow<Self::Break> {
        self.enter()?;
        let Some(name) = simple_object_name(relation) else {
            return self.reject("qualified_table");
        };
        self.referenced_tables.insert(name);
        ControlFlow::Continue(())
    }

    fn post_visit_relation(&mut self, _relation: &ObjectName) -> ControlFlow<Self::Break> {
        self.leave();
        ControlFlow::Continue(())
    }

    fn pre_visit_table_factor(&mut self, _factor: &TableFactor) -> ControlFlow<Self::Break> {
        self.enter()
    }

    fn post_visit_table_factor(&mut self, _factor: &TableFactor) -> ControlFlow<Self::Break> {
        self.leave();
        ControlFlow::Continue(())
    }

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<Self::Break> {
        self.enter()?;
        match expr {
            Expr::CompoundIdentifier(parts) if parts.len() > 2 => self.reject("qualified_column"),
            Expr::Function(function) => {
                let name = function_name(function);
                if self.config.allowed_functions.is_empty()
                    || !contains_normalized(&self.config.allowed_functions, &name)
                {
                    self.reject(format!("function:{name}"))
                } else {
                    ControlFlow::Continue(())
                }
            }
            Expr::Value(value) if matches!(&value.value, Value::Placeholder(_)) => {
                self.reject("variable")
            }
            Expr::CompoundFieldAccess { .. }
            | Expr::JsonAccess { .. }
            | Expr::MatchAgainst { .. }
            | Expr::Lambda(_)
            | Expr::MemberOf(_) => self.reject("unsupported_expression"),
            _ => ControlFlow::Continue(()),
        }
    }

    fn post_visit_expr(&mut self, _expr: &Expr) -> ControlFlow<Self::Break> {
        self.leave();
        ControlFlow::Continue(())
    }

    fn pre_visit_statement(&mut self, _statement: &Statement) -> ControlFlow<Self::Break> {
        self.enter()
    }

    fn post_visit_statement(&mut self, _statement: &Statement) -> ControlFlow<Self::Break> {
        self.leave();
        ControlFlow::Continue(())
    }

    fn pre_visit_value(&mut self, _value: &Value) -> ControlFlow<Self::Break> {
        self.enter()
    }

    fn post_visit_value(&mut self, _value: &Value) -> ControlFlow<Self::Break> {
        self.leave();
        ControlFlow::Continue(())
    }
}

struct ExprValidator {
    error: Option<String>,
}

impl Visitor for ExprValidator {
    type Break = ();

    fn pre_visit_expr(&mut self, expr: &Expr) -> ControlFlow<Self::Break> {
        match expr {
            Expr::CompoundIdentifier(parts) if parts.len() > 2 => {
                self.error = Some("qualified_column".to_owned());
                ControlFlow::Break(())
            }
            Expr::Value(value) if matches!(&value.value, Value::Placeholder(_)) => {
                self.error = Some("variable".to_owned());
                ControlFlow::Break(())
            }
            Expr::CompoundFieldAccess { .. }
            | Expr::JsonAccess { .. }
            | Expr::MatchAgainst { .. }
            | Expr::Lambda(_)
            | Expr::MemberOf(_) => {
                self.error = Some("unsupported_expression".to_owned());
                ControlFlow::Break(())
            }
            _ => ControlFlow::Continue(()),
        }
    }
}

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
    fn recursive_cte_is_rejected() {
        assert!(matches!(
            validate_statement(
                "WITH RECURSIVE r AS (SELECT 1) SELECT * FROM r",
                &query_config()
            ),
            Err(PolicyError::Policy { feature }) if feature == "recursive_cte"
        ));
    }
}
