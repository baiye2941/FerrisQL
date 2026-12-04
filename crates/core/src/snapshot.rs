use crate::compare::{CompareVerdict, DiffKind, DiffReport, compare_multiset};
use crate::{Cell, ColumnMeta, ColumnNamePolicy, JudgeConfig, ResultSet, Row};
use serde::Serialize;
use std::collections::BTreeMap;

/// 对一张表的完整观察。Worker 必须包含全部列（包括显式主键），并在构造
/// 该值之前按表声明的键对行排序。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TableSnapshot {
    pub table: String,
    /// 即使 `rows` 为空，列元数据也必须提供。从第一行推断模式会让两张不兼容的
    /// 空表看起来相等，也会丢失 DML 题目的主键和类型约定。
    pub columns: Vec<ColumnMeta>,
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

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TableDiff {
    pub table: String,
    pub report: DiffReport,
}

/// 比较所有被观察的表，而不只是 `affected_rows` 指向的表。这样可以发现
/// UPDATE 影响了预期行数却改错主键的情况，也能发现语句误改了关联表。
pub fn snapshot_compare(
    expected: &[TableSnapshot],
    actual: &[TableSnapshot],
) -> (CompareVerdict, DiffReport) {
    let expected_map: BTreeMap<_, _> = expected
        .iter()
        .map(|item| (item.table.clone(), item))
        .collect();
    let actual_map: BTreeMap<_, _> = actual
        .iter()
        .map(|item| (item.table.clone(), item))
        .collect();
    let mut aggregate = empty_snapshot_report(expected, actual);
    let mut all_equal = true;

    for (table, expected_table) in &expected_map {
        match actual_map.get(table) {
            Some(actual_table) => {
                let expected_set = snapshot_result(expected_table);
                let actual_set = snapshot_result(actual_table);
                let config = JudgeConfig {
                    column_name_policy: ColumnNamePolicy::Exact,
                    ..JudgeConfig::default()
                };
                let (verdict, report) = compare_multiset(&expected_set, &actual_set, &config);
                if verdict == CompareVerdict::Wa {
                    all_equal = false;
                    merge_report(&mut aggregate, report);
                }
            }
            None => {
                all_equal = false;
                aggregate.missing.push(crate::RowSample {
                    row: Row::new(vec![Cell::Text(table.clone())]),
                    count: 1,
                });
            }
        }
    }
    for table in actual_map.keys() {
        if !expected_map.contains_key(table) {
            all_equal = false;
            aggregate.extra.push(crate::RowSample {
                row: Row::new(vec![Cell::Text(table.clone())]),
                count: 1,
            });
        }
    }

    if !all_equal {
        aggregate.kind = DiffKind::Snapshot;
    }
    (
        if all_equal {
            CompareVerdict::Ac
        } else {
            CompareVerdict::Wa
        },
        aggregate,
    )
}

fn snapshot_result(snapshot: &TableSnapshot) -> ResultSet {
    ResultSet::new(
        snapshot.columns.clone(),
        snapshot.rows.iter().cloned().map(Row::new).collect(),
    )
}

fn empty_snapshot_report(expected: &[TableSnapshot], actual: &[TableSnapshot]) -> DiffReport {
    let expected_set = ResultSet::new(Vec::new(), Vec::new());
    let actual_set = ResultSet::new(Vec::new(), Vec::new());
    let mut report = DiffReport::new_for_snapshot(&expected_set, &actual_set);
    report.expected_rows = expected.iter().map(|table| table.rows.len() as u32).sum();
    report.actual_rows = actual.iter().map(|table| table.rows.len() as u32).sum();
    report
}

fn merge_report(target: &mut DiffReport, source: DiffReport) {
    target.missing.extend(source.missing);
    target.extra.extend(source.extra);
    target.duplicates.extend(source.duplicates);
    target.type_mismatches.extend(source.type_mismatches);
    target.truncated |= source.truncated;
    if target.column_mismatch.is_none() {
        target.column_mismatch = source.column_mismatch;
    }
    if target.first_mismatch.is_none() {
        target.first_mismatch = source.first_mismatch;
    }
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

    #[test]
    fn empty_tables_compare_their_declared_columns() {
        let expected = [TableSnapshot::new("students", columns(2), Vec::new())];
        let actual = [TableSnapshot::new("students", columns(3), Vec::new())];
        let (verdict, report) = snapshot_compare(&expected, &actual);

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
        let (verdict, report) = snapshot_compare(&expected, &actual);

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
        );
        assert_eq!(verdict, CompareVerdict::Ac);
    }
}
