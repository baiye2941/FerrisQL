//! DML 题目的多表快照比较
//!
//! [`snapshot_compare`] 按表名配对快照，复用多重集合比较核心
//! 快照始终要求列名一致，单侧存在的表按缺失或多出的整表报告

use crate::compare::{
    CompareError, CompareVerdict, DiffKind, DiffReport, compare_validated_multiset, validate_rows,
};
use crate::{Cell, ColumnMeta, ColumnNamePolicy, JudgeConfig, Row};
use serde::Serialize;
use std::collections::{BTreeMap, BTreeSet};

/// 一张表的完整观察，Worker 必须提供全部列和行
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TableSnapshot {
    /// 表名，作为快照配对的键，两侧同名快照才会互相比较
    pub table: String,
    /// 列元数据；空表也必须提供，以便比较列结构
    pub columns: Vec<ColumnMeta>,
    /// 已规范化、已排序的行，每行宽度必须与 `columns` 一致
    pub rows: Vec<Vec<Cell>>,
}

impl TableSnapshot {
    pub fn new(table: impl Into<String>, columns: Vec<ColumnMeta>, rows: Vec<Vec<Cell>>) -> Self {
        Self {
            table: table.into(),
            columns,
            rows,
        }
    }
}

/// 比较完整表集合，发现错误写入、遗漏表和关联表改动
///
/// 两侧先校验行形状和重复表名，再按表名配对，同名表按多重集合比较并要求
/// 列名一致；单侧存在的表记为行差异
pub fn snapshot_compare(
    expected: &[TableSnapshot],
    actual: &[TableSnapshot],
    config: &JudgeConfig,
) -> Result<(CompareVerdict, DiffReport), CompareError> {
    validate_snapshots(expected, "expected")?;
    validate_snapshots(actual, "actual")?;

    let limit = config.max_diff_samples;
    let mut aggregate = empty_snapshot_report(expected, actual);
    let mut duplicates = duplicate_tables(expected);
    duplicates.extend(duplicate_tables(actual));
    if !duplicates.is_empty() {
        aggregate.truncated = duplicates.len() > limit;
        aggregate.duplicate_tables = duplicates
            .into_iter()
            .take(limit)
            .map(str::to_owned)
            .collect();
        return Ok((CompareVerdict::Wa, aggregate));
    }

    let expected_map: BTreeMap<_, _> = expected
        .iter()
        .map(|item| (item.table.as_str(), item))
        .collect();
    let actual_map: BTreeMap<_, _> = actual
        .iter()
        .map(|item| (item.table.as_str(), item))
        .collect();
    let mut all_equal = true;

    for (&table, expected_table) in &expected_map {
        match actual_map.get(table) {
            Some(actual_table) => {
                let verdict = compare_validated_multiset(
                    &expected_table.columns,
                    &expected_table.rows,
                    &actual_table.columns,
                    &actual_table.rows,
                    ColumnNamePolicy::Exact,
                    limit,
                    &mut aggregate,
                );
                all_equal &= verdict == CompareVerdict::Ac;
            }
            None => {
                all_equal = false;
                aggregate.record_row_diff(1, 0, limit, || table_row(table));
            }
        }
    }
    for &table in actual_map.keys() {
        if !expected_map.contains_key(table) {
            all_equal = false;
            aggregate.record_row_diff(0, 1, limit, || table_row(table));
        }
    }

    Ok((
        if all_equal {
            CompareVerdict::Ac
        } else {
            CompareVerdict::Wa
        },
        aggregate,
    ))
}

/// 校验一组快照的行形状，并在错误上下文中标明侧别和表名
fn validate_snapshots(snapshots: &[TableSnapshot], side: &str) -> Result<(), CompareError> {
    for snapshot in snapshots {
        validate_rows(
            snapshot.rows.iter().map(Vec::as_slice),
            &snapshot.columns,
            || format!("{side} snapshot `{}`", snapshot.table),
        )?;
    }
    Ok(())
}

/// 返回重复表名的去重升序集合
fn duplicate_tables(snapshots: &[TableSnapshot]) -> BTreeSet<&str> {
    let mut seen = BTreeSet::new();
    snapshots
        .iter()
        .map(|snapshot| snapshot.table.as_str())
        .filter(|&table| !seen.insert(table))
        .collect()
}

/// 将表名包装为单单元格行
fn table_row(table: &str) -> Row {
    Row::new(vec![Cell::Text(table.to_owned())])
}

/// 创建按侧汇总行数的空快照报告
fn empty_snapshot_report(expected: &[TableSnapshot], actual: &[TableSnapshot]) -> DiffReport {
    DiffReport::new(
        DiffKind::Snapshot,
        0,
        0,
        total_rows(expected),
        total_rows(actual),
    )
}

/// 汇总所有快照的总行数
fn total_rows(tables: &[TableSnapshot]) -> usize {
    tables.iter().map(|table| table.rows.len()).sum()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{CompareVerdict, TypeFamily};

    fn columns(width: usize) -> Vec<ColumnMeta> {
        (0..width)
            .map(|index| ColumnMeta::new(format!("column_{index}"), TypeFamily::Text))
            .collect()
    }

    fn snapshot_compare(
        expected: &[TableSnapshot],
        actual: &[TableSnapshot],
        config: &JudgeConfig,
    ) -> (CompareVerdict, DiffReport) {
        super::snapshot_compare(expected, actual, config)
            .unwrap_or_else(|error| panic!("valid snapshots should compare: {error}"))
    }

    #[test]
    fn empty_tables_compare_their_declared_columns() {
        let expected = [TableSnapshot::new("students", columns(2), Vec::new())];
        let actual = [TableSnapshot::new("students", columns(3), Vec::new())];
        let (verdict, report) = snapshot_compare(&expected, &actual, &JudgeConfig::default());

        assert_eq!(verdict, CompareVerdict::Wa);
        assert_eq!(report.kind, DiffKind::Snapshot);
        assert_eq!(
            report.column_mismatch.as_ref().map(|item| item.expected),
            Some(2)
        );
        assert_eq!(
            report.column_mismatch.as_ref().map(|item| item.actual),
            Some(3)
        );
    }

    #[test]
    fn wrong_row_or_primary_key_is_not_hidden_by_affected_rows() {
        let schema = columns(2);
        let expected = [TableSnapshot::new(
            "students",
            schema.clone(),
            vec![vec![Cell::Text("1".into()), Cell::Text("Ada".into())]],
        )];
        let actual = [TableSnapshot::new(
            "students",
            schema,
            vec![vec![Cell::Text("2".into()), Cell::Text("Ada".into())]],
        )];
        let (verdict, report) = snapshot_compare(&expected, &actual, &JudgeConfig::default());

        assert_eq!(verdict, CompareVerdict::Wa);
        assert_eq!(report.kind, DiffKind::Snapshot);
        assert_eq!(report.missing.len(), 1);
        assert_eq!(report.extra.len(), 1);
    }

    #[test]
    fn identical_full_snapshots_are_accepted() {
        let snapshot =
            TableSnapshot::new("students", columns(1), vec![vec![Cell::Text("Ada".into())]]);
        let (verdict, _) = snapshot_compare(
            std::slice::from_ref(&snapshot),
            std::slice::from_ref(&snapshot),
            &JudgeConfig::default(),
        );
        assert_eq!(verdict, CompareVerdict::Ac);
    }

    #[test]
    fn snapshot_comparison_rejects_rows_that_do_not_match_the_column_count() {
        let malformed = [TableSnapshot::new(
            "students",
            columns(2),
            vec![vec![Cell::Text("Ada".into())]],
        )];

        assert!(matches!(
            super::snapshot_compare(&malformed, &malformed, &JudgeConfig::default()),
            Err(CompareError::InvalidRowWidth {
                context,
                row: 0,
                expected: 2,
                actual: 1,
            }) if context == "expected snapshot `students`"
        ));

        let valid = [TableSnapshot::new(
            "students",
            columns(2),
            vec![vec![
                Cell::Text("Ada".into()),
                Cell::Text("Lovelace".into()),
            ]],
        )];
        assert!(matches!(
            super::snapshot_compare(&valid, &malformed, &JudgeConfig::default()),
            Err(CompareError::InvalidRowWidth { context, .. })
                if context == "actual snapshot `students`"
        ));
    }

    #[test]
    fn duplicate_table_names_fail_closed() {
        let config = JudgeConfig::default();
        let a = TableSnapshot::new("students", columns(1), vec![vec![Cell::Text("A".into())]]);
        let b = TableSnapshot::new("students", columns(1), vec![vec![Cell::Text("B".into())]]);
        let (verdict, report) =
            snapshot_compare(&[a.clone(), b.clone()], std::slice::from_ref(&b), &config);
        assert_eq!(verdict, CompareVerdict::Wa);
        assert_eq!(report.duplicate_tables, vec!["students".to_owned()]);
        let (verdict, _) =
            snapshot_compare(std::slice::from_ref(&a), &[b.clone(), a.clone()], &config);
        assert_eq!(verdict, CompareVerdict::Wa);
    }

    #[test]
    fn aggregated_samples_respect_the_global_limit() {
        let expected: Vec<TableSnapshot> = (0..10)
            .map(|i| {
                let rows = (0..25)
                    .map(|j| vec![Cell::Text(format!("{i}-{j}"))])
                    .collect();
                TableSnapshot::new(format!("t{i}"), columns(1), rows)
            })
            .collect();
        let actual: Vec<TableSnapshot> = (0..10)
            .map(|i| TableSnapshot::new(format!("t{i}"), columns(1), Vec::new()))
            .collect();
        let (_, report) = snapshot_compare(&expected, &actual, &JudgeConfig::default());
        assert!(report.missing.len() <= 20);
        assert!(report.truncated);
    }
}
