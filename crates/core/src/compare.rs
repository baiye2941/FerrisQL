//! 比较实际结果与预期结果，并生成差异报告。
//! 本文件默认输入的结果集已经规范化
//! 检查列是否可比 → 比较行 → 生成有上限的差异样本

use crate::{ColumnNamePolicy, Expected, JudgeConfig, ResultSet, Row, TypeFamily};
use serde::Serialize;
use std::collections::BTreeMap;

const DEFAULT_SAMPLE_LIMIT: usize = 20; // 差异样本的默认上限

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum CompareVerdict {
    Ac, // 通过
    Wa, // 失败
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum DiffKind {
    ColumnMismatch, // 列不兼容
    RowMultiset,    // 按多重集合比较行
    RowOrdered,     // 按顺序逐行比较
    Snapshot,       // 比较表快照
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ColumnMismatch {
    pub expected: usize, // 预期列数
    pub actual: usize,   // 实际列数
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ColumnNameMismatch {
    pub index: usize,
    pub expected: String,
    pub actual: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TypeMismatch {
    pub index: usize,         // 出问题的列位置 index
    pub expected: TypeFamily, // 预期类型
    pub actual: TypeFamily,   // 实际类型
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RowSample {
    pub row: Row,
    pub count: u32, // Row 的出现次数差异
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DuplicateSample {
    pub row: Row,
    pub expected_count: u32, // 期望出现的次数
    pub actual_count: u32,   // 实际出现的次数
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FirstMismatch {
    pub index: usize,
    pub expected_row: Row, // 预期行
    pub actual_row: Row,   // 实际行
}

/// 比较结果的有限差异说明。
///
/// `missing` 和 `extra` 仅用于提供反馈样本，不参与最终判定。只要列兼容，
/// 比较器会统计调用方传入的全部行，再决定判定结果；样本截断只影响报告内容。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiffReport {
    pub kind: DiffKind,
    pub column_mismatch: Option<ColumnMismatch>,
    pub column_name_mismatches: Vec<ColumnNameMismatch>,
    pub type_mismatches: Vec<TypeMismatch>,
    // 两边各有多少列
    pub expected_cols: usize,
    pub actual_cols: usize,
    // 两边各有多少行
    pub expected_rows: u32,
    pub actual_rows: u32,
    // 缺少或多出的行样本
    pub missing: Vec<RowSample>,
    pub extra: Vec<RowSample>,
    pub duplicates: Vec<DuplicateSample>, // 同一行在两边都出现、但次数不同时, 记录两边各出现几次
    pub first_mismatch: Option<FirstMismatch>, // 有序比较时, 第一个内容不同的位置和两边的行
    pub truncated: bool,                  // 是否有差异因为样本上限而没有放进报告
}

impl DiffReport {
    fn new(kind: DiffKind, expected: &ResultSet, actual: &ResultSet) -> Self {
        Self {
            kind,
            column_mismatch: None,
            column_name_mismatches: Vec::new(),
            type_mismatches: Vec::new(),
            expected_cols: expected.columns.len(),
            actual_cols: actual.columns.len(),
            expected_rows: expected.rows.len() as u32,
            actual_rows: actual.rows.len() as u32,
            missing: Vec::new(),
            extra: Vec::new(),
            duplicates: Vec::new(),
            first_mismatch: None,
            truncated: false,
        }
    }

    pub(crate) fn new_for_snapshot(expected: &ResultSet, actual: &ResultSet) -> Self {
        Self::new(DiffKind::Snapshot, expected, actual)
    }
}

/// 无序比较(bag)
pub fn compare_multiset(
    expected: &Expected,
    actual: &ResultSet,
    config: &JudgeConfig,
) -> (CompareVerdict, DiffReport) {
    let mut report = DiffReport::new(DiffKind::RowMultiset, expected, actual);
    if !columns_compatible(expected, actual, config, &mut report) {
        report.kind = DiffKind::ColumnMismatch;
        return (CompareVerdict::Wa, report);
    }

    let expected_counts = row_counts(&expected.rows);
    let actual_counts = row_counts(&actual.rows);
    let limit = sample_limit(config);
    let mut sample_count = 0;

    for (&row, &expected_count) in &expected_counts {
        let actual_count = actual_counts.get(row).copied().unwrap_or(0);
        if expected_count > actual_count {
            let missing = expected_count - actual_count;
            if sample_count < limit {
                report.missing.push(RowSample {
                    row: row.clone(),
                    count: missing,
                });
                sample_count += 1;
            } else {
                report.truncated = true;
            }
            if actual_count > 0 {
                if report.duplicates.len() < limit {
                    report.duplicates.push(DuplicateSample {
                        row: row.clone(),
                        expected_count,
                        actual_count,
                    });
                } else {
                    report.truncated = true;
                }
            }
        }
    }

    for (&row, &actual_count) in &actual_counts {
        let expected_count = expected_counts.get(row).copied().unwrap_or(0);
        if actual_count > expected_count {
            let extra = actual_count - expected_count;
            if sample_count < limit {
                report.extra.push(RowSample {
                    row: row.clone(),
                    count: extra,
                });
                sample_count += 1;
            } else {
                report.truncated = true;
            }
            if expected_count > 0 {
                if report.duplicates.len() < limit {
                    report.duplicates.push(DuplicateSample {
                        row: row.clone(),
                        expected_count,
                        actual_count,
                    });
                } else {
                    report.truncated = true;
                }
            }
        }
    }

    let verdict = if expected_counts == actual_counts {
        CompareVerdict::Ac
    } else {
        CompareVerdict::Wa
    };
    (verdict, report)
}

/// 有序比较(Ordered)
pub fn compare_ordered(
    expected: &Expected,
    actual: &ResultSet,
    config: &JudgeConfig,
) -> (CompareVerdict, DiffReport) {
    let mut report = DiffReport::new(DiffKind::RowOrdered, expected, actual);
    if !columns_compatible(expected, actual, config, &mut report) {
        report.kind = DiffKind::ColumnMismatch;
        return (CompareVerdict::Wa, report);
    }

    let common = expected.rows.len().min(actual.rows.len());
    for index in 0..common {
        if expected.rows[index] != actual.rows[index] {
            report.first_mismatch = Some(FirstMismatch {
                index,
                expected_row: expected.rows[index].clone(),
                actual_row: actual.rows[index].clone(),
            });
            break;
        }
    }

    if report.first_mismatch.is_none() && expected.rows.len() != actual.rows.len() {
        report.truncated = false;
    }

    let verdict = if report.first_mismatch.is_none() && expected.rows.len() == actual.rows.len() {
        CompareVerdict::Ac
    } else {
        CompareVerdict::Wa
    };
    (verdict, report)
}

/// 采样上限
fn sample_limit(config: &JudgeConfig) -> usize {
    if config.max_diff_samples == 0 {
        DEFAULT_SAMPLE_LIMIT
    } else {
        config.max_diff_samples
    }
}

/// 计数
fn row_counts(rows: &[Row]) -> BTreeMap<&Row, u32> {
    let mut counts = BTreeMap::new();
    for row in rows {
        *counts.entry(row).or_insert(0) += 1;
    }
    counts
}

/// 列兼容性检查
fn columns_compatible(
    expected: &ResultSet,
    actual: &ResultSet,
    config: &JudgeConfig,
    report: &mut DiffReport,
) -> bool {
    if expected.columns.len() != actual.columns.len() {
        report.column_mismatch = Some(ColumnMismatch {
            expected: expected.columns.len(),
            actual: actual.columns.len(),
        });
        return false;
    }

    for (index, (expected_column, actual_column)) in
        expected.columns.iter().zip(&actual.columns).enumerate()
    {
        if !expected_column
            .type_family
            .compatible_with(actual_column.type_family)
        {
            report.type_mismatches.push(TypeMismatch {
                index,
                expected: expected_column.type_family,
                actual: actual_column.type_family,
            });
        }
        if matches!(config.column_name_policy, ColumnNamePolicy::Exact)
            && expected_column.name != actual_column.name
        {
            report.type_mismatches.push(TypeMismatch {
                index,
                expected: expected_column.type_family,
                actual: actual_column.type_family,
            });
        }
    }
    report.type_mismatches.is_empty() && report.column_name_mismatches.is_empty()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cell, ColumnMeta, ComparisonMode, TypeFamily};

    fn result(rows: Vec<Row>) -> ResultSet {
        ResultSet::new(vec![ColumnMeta::new("value", TypeFamily::Text)], rows)
    }

    fn row(value: &str) -> Row {
        Row::new(vec![Cell::Text(value.to_owned())])
    }

    #[test]
    fn bag_ignores_order_but_keeps_duplicate_counts() {
        let expected = result(vec![row("a"), row("a"), row("b")]);
        let actual = result(vec![row("b"), row("a")]);
        let (verdict, diff) = compare_multiset(&expected, &actual, &JudgeConfig::default());
        assert_eq!(verdict, CompareVerdict::Wa);
        assert_eq!(diff.missing[0].count, 1);
    }

    #[test]
    fn ordered_detects_a_row_swap() {
        let expected = result(vec![row("a"), row("b")]);
        let actual = result(vec![row("b"), row("a")]);
        let (verdict, diff) = compare_ordered(&expected, &actual, &JudgeConfig::default());
        assert_eq!(verdict, CompareVerdict::Wa);
        assert_eq!(diff.first_mismatch.as_ref().map(|item| item.index), Some(0));
    }

    #[test]
    fn empty_results_still_compare_column_metadata() {
        let expected = ResultSet::new(vec![ColumnMeta::new("a", TypeFamily::Text)], Vec::new());
        let actual = ResultSet::new(Vec::new(), Vec::new());
        let (verdict, diff) = compare_multiset(&expected, &actual, &JudgeConfig::default());
        assert_eq!(verdict, CompareVerdict::Wa);
        assert_eq!(diff.kind, DiffKind::ColumnMismatch);
    }

    #[test]
    fn column_ignore_does_not_reorder_values() {
        let expected = ResultSet::new(
            vec![
                ColumnMeta::new("name", TypeFamily::Text),
                ColumnMeta::new("score", TypeFamily::Decimal),
            ],
            vec![Row::new(vec![
                Cell::Text("Ada".into()),
                Cell::Decimal("10".into()),
            ])],
        );
        let actual = ResultSet::new(
            vec![
                ColumnMeta::new("score", TypeFamily::Decimal),
                ColumnMeta::new("name", TypeFamily::Text),
            ],
            vec![Row::new(vec![
                Cell::Decimal("10".into()),
                Cell::Text("Ada".into()),
            ])],
        );
        let (verdict, _) = compare_multiset(&expected, &actual, &JudgeConfig::default());
        assert_eq!(verdict, CompareVerdict::Wa);
    }

    #[test]
    fn column_exact_checks_names() {
        let expected = result(vec![row("a")]);
        let mut actual = result(vec![row("a")]);
        actual.columns[0].name = "other".into();
        let config = JudgeConfig {
            column_name_policy: ColumnNamePolicy::Exact,
            ..JudgeConfig::default()
        };
        let (verdict, _) = compare_multiset(&expected, &actual, &config);
        assert_eq!(verdict, CompareVerdict::Wa);
    }

    #[test]
    fn row_equality_keeps_comma_boundaries_and_types() {
        let left = Row::new(vec![Cell::Text("a,b".into()), Cell::Text("c".into())]);
        let right = Row::new(vec![Cell::Text("a".into()), Cell::Text("b,c".into())]);
        assert_ne!(left, right);
        assert_ne!(
            Row::new(vec![Cell::Text("1".into())]),
            Row::new(vec![Cell::Decimal("1".into())])
        );
    }

    #[test]
    fn large_diffs_are_sampled_but_not_accepted() {
        let expected = result((0..25).map(|i| row(&format!("{i}"))).collect());
        let actual = result(Vec::new());
        let config = JudgeConfig {
            max_diff_samples: 20,
            ..JudgeConfig::default()
        };
        let (verdict, diff) = compare_multiset(&expected, &actual, &config);
        assert_eq!(verdict, CompareVerdict::Wa);
        assert_eq!(diff.missing.len(), 20);
        assert!(diff.truncated);
    }

    #[test]
    fn numeric_families_are_compatible() {
        let expected = ResultSet::new(
            vec![ColumnMeta::new("n", TypeFamily::Integer)],
            vec![Row::new(vec![Cell::Decimal("1".into())])],
        );
        let actual = ResultSet::new(
            vec![ColumnMeta::new("n", TypeFamily::Decimal)],
            vec![Row::new(vec![Cell::Decimal("1".into())])],
        );
        let (verdict, _) = compare_multiset(&expected, &actual, &JudgeConfig::default());
        assert_eq!(verdict, CompareVerdict::Ac);
    }

    #[test]
    fn default_mode_is_bag() {
        assert_eq!(JudgeConfig::default().comparison_mode, ComparisonMode::Bag);
    }
}
