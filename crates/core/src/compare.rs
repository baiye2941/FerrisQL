//! 比较结果集并生成有限差异报告
//!
//! 输入结果集必须已经规范化，[`compare_multiset`] 忽略行序并保留重复次数，
//! [`compare_ordered`] 按位置比较，表快照复用多重集合比较核心

use crate::{
    Cell, ColumnMeta, ColumnNamePolicy, Expected, JudgeConfig, ResultSet, Row, TypeFamily,
};
use serde::Serialize;
use std::collections::BTreeMap;
use thiserror::Error;

/// 比较判定结果：通过或失败
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum CompareVerdict {
    /// 通过
    Ac,
    /// 失败
    Wa,
}

/// 输入数据自身不合法时的错误
///
/// 与判定结果不同：[`CompareVerdict::Wa`] 表示学生答案错误，
/// [`CompareError`] 表示调用方给出的结果集违反了元数据约定，
/// 属于数据缺陷而非判定结论
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum CompareError {
    /// 某行宽度与列数不符，`row` 从 0 开始计数
    #[error("invalid row width in {context} at row {row}: expected {expected} cells, got {actual}")]
    InvalidRowWidth {
        context: String,
        row: usize,
        expected: usize,
        actual: usize,
    },
    /// 某单元格的 [`Cell`] 变体不被该列的 [`TypeFamily`] 接受
    #[error(
        "invalid cell type in {context} at row {row}, column {column}: expected {expected:?}, got {actual}"
    )]
    InvalidCellType {
        context: String,
        row: usize,
        column: usize,
        expected: TypeFamily,
        actual: &'static str,
    },
    /// 某单元格使用正确的变体，但内容不符合规范化形式或该列类型族的值范围
    #[error(
        "invalid normalized cell value in {context} at row {row}, column {column} for {expected:?}"
    )]
    InvalidCellValue {
        context: String,
        row: usize,
        column: usize,
        expected: TypeFamily,
    },
}

/// 差异报告的类别
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "UPPERCASE")]
pub enum DiffKind {
    /// 列不兼容，行比较未进行
    ColumnMismatch,
    /// 按多重集合比较行
    RowMultiset,
    /// 按顺序逐行比较行
    RowOrdered,
    /// 比较表快照
    Snapshot,
}

/// 两侧列数不一致的记录，只记录第一处列数差异
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ColumnMismatch {
    /// 预期列数
    pub expected: usize,
    /// 实际列数
    pub actual: usize,
}

/// `ColumnNamePolicy::Exact` 下列名不一致的记录
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ColumnNameMismatch {
    /// 出问题的列位置，从 0 开始
    pub index: usize,
    /// 预期列名
    pub expected: String,
    /// 实际列名
    pub actual: String,
}

/// 列类型族不兼容的记录
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TypeMismatch {
    /// 出问题的列位置 index
    pub index: usize,
    /// 预期类型
    pub expected: TypeFamily,
    /// 实际类型
    pub actual: TypeFamily,
}

/// 缺少或多出的行样本
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct RowSample {
    /// 样本行
    pub row: Row,
    /// 该行的出现次数差异
    pub count: u32,
}

/// 同一行在两边都出现、但次数不同时的样本
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DuplicateSample {
    /// 样本行
    pub row: Row,
    /// 期望出现的次数
    pub expected_count: u32,
    /// 实际出现的次数
    pub actual_count: u32,
}

/// 有序比较时第一个内容不同的位置
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct FirstMismatch {
    /// 出问题的行位置，从 0 开始
    pub index: usize,
    /// 预期行
    pub expected_row: Row,
    /// 实际行
    pub actual_row: Row,
}

/// 比较结果的有限差异说明
///
/// `missing` 和 `extra` 仅用于提供反馈样本，不参与最终判定，只要列兼容，
/// 比较器会统计调用方传入的全部行，再决定判定结果；样本截断只影响报告内容
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct DiffReport {
    /// 报告类别
    pub kind: DiffKind,
    /// 列数不一致时的第一处记录
    pub column_mismatch: Option<ColumnMismatch>,
    /// 列名不一致的样本（仅 Exact 策略）
    pub column_name_mismatches: Vec<ColumnNameMismatch>,
    /// 列类型不兼容的样本
    pub type_mismatches: Vec<TypeMismatch>,
    /// 重复出现的表名（仅快照比较）
    pub duplicate_tables: Vec<String>,
    /// 两边各有多少列，快照报告固定为 0
    pub expected_cols: usize,
    pub actual_cols: usize,
    /// 两边各有多少行，快照报告按侧汇总所有表的行数
    pub expected_rows: u32,
    pub actual_rows: u32,
    /// 缺少或多出的行样本
    pub missing: Vec<RowSample>,
    pub extra: Vec<RowSample>,
    /// 同一行在两侧出现次数不同时的统计
    pub duplicates: Vec<DuplicateSample>,
    /// 有序比较中的第一处内容差异
    pub first_mismatch: Option<FirstMismatch>,
    /// 是否因样本上限省略了差异
    pub truncated: bool,
}

impl DiffReport {
    /// 建立空报告并记录两侧的列数、行数，行数超过 `u32` 时饱和为 `u32::MAX`
    pub(crate) fn new(
        kind: DiffKind,
        expected_cols: usize,
        actual_cols: usize,
        expected_rows: usize,
        actual_rows: usize,
    ) -> Self {
        Self {
            kind,
            column_mismatch: None,
            column_name_mismatches: Vec::new(),
            type_mismatches: Vec::new(),
            duplicate_tables: Vec::new(),
            expected_cols,
            actual_cols,
            expected_rows: row_total(expected_rows),
            actual_rows: row_total(actual_rows),
            missing: Vec::new(),
            extra: Vec::new(),
            duplicates: Vec::new(),
            first_mismatch: None,
            truncated: false,
        }
    }

    /// 记录一行的次数差异；`missing` 与 `extra` 共用预算，`duplicates` 独立采样
    pub(crate) fn record_row_diff(
        &mut self,
        expected_count: u32,
        actual_count: u32,
        limit: usize,
        make_row: impl Fn() -> Row,
    ) {
        let (samples, other_count) = if expected_count > actual_count {
            (&mut self.missing, self.extra.len())
        } else {
            (&mut self.extra, self.missing.len())
        };
        push_capped(samples, limit - other_count, &mut self.truncated, || {
            RowSample {
                row: make_row(),
                count: expected_count.abs_diff(actual_count),
            }
        });
        if expected_count > 0 && actual_count > 0 {
            push_capped(&mut self.duplicates, limit, &mut self.truncated, || {
                DuplicateSample {
                    row: make_row(),
                    expected_count,
                    actual_count,
                }
            });
        }
    }
}

/// 按多重集合比较结果，忽略行序并保留重复次数
///
/// 行宽或单元格类型与列元数据不符时返回 [`CompareError`]
pub fn compare_multiset(
    expected: &Expected,
    actual: &ResultSet,
    config: &JudgeConfig,
) -> Result<(CompareVerdict, DiffReport), CompareError> {
    validate_result_set(expected, "expected result")?;
    validate_result_set(actual, "actual result")?;

    let mut report = DiffReport::new(
        DiffKind::RowMultiset,
        expected.columns.len(),
        actual.columns.len(),
        expected.rows.len(),
        actual.rows.len(),
    );
    let verdict = compare_validated_multiset(
        &expected.columns,
        &expected.rows,
        &actual.columns,
        &actual.rows,
        config.column_name_policy,
        config.max_diff_samples,
        &mut report,
    );
    Ok((verdict, report))
}

/// 对已验证的行执行多重集合比较，供查询结果和表快照共用
pub(crate) fn compare_validated_multiset<R: Ord + Clone + Into<Row>>(
    expected_columns: &[ColumnMeta],
    expected_rows: &[R],
    actual_columns: &[ColumnMeta],
    actual_rows: &[R],
    column_name_policy: ColumnNamePolicy,
    limit: usize,
    report: &mut DiffReport,
) -> CompareVerdict {
    if !columns_compatible(
        expected_columns,
        actual_columns,
        column_name_policy,
        limit,
        report,
    ) {
        if report.kind != DiffKind::Snapshot {
            report.kind = DiffKind::ColumnMismatch;
        }
        return CompareVerdict::Wa;
    }

    if expected_rows == actual_rows {
        return CompareVerdict::Ac;
    }
    if limit == 0 && expected_rows.len() != actual_rows.len() {
        report.truncated = true;
        return CompareVerdict::Wa;
    }

    let expected_counts = row_counts(expected_rows);
    let actual_counts = row_counts(actual_rows);
    if expected_counts == actual_counts {
        return CompareVerdict::Ac;
    }
    if limit == 0 {
        report.truncated = true;
        return CompareVerdict::Wa;
    }

    for (&row, &expected_count) in &expected_counts {
        let actual_count = actual_counts.get(row).copied().unwrap_or(0);
        if expected_count > actual_count {
            report.record_row_diff(expected_count, actual_count, limit, || row.clone().into());
        }
    }

    for (&row, &actual_count) in &actual_counts {
        let expected_count = expected_counts.get(row).copied().unwrap_or(0);
        if actual_count > expected_count {
            report.record_row_diff(expected_count, actual_count, limit, || row.clone().into());
        }
    }

    CompareVerdict::Wa
}

/// 按位置逐行比较结果，行序参与判定
///
/// 行宽或单元格类型与列元数据不符时返回 [`CompareError`]
pub fn compare_ordered(
    expected: &Expected,
    actual: &ResultSet,
    config: &JudgeConfig,
) -> Result<(CompareVerdict, DiffReport), CompareError> {
    validate_result_set(expected, "expected result")?;
    validate_result_set(actual, "actual result")?;

    let mut report = DiffReport::new(
        DiffKind::RowOrdered,
        expected.columns.len(),
        actual.columns.len(),
        expected.rows.len(),
        actual.rows.len(),
    );
    let limit = config.max_diff_samples;
    if !columns_compatible(
        &expected.columns,
        &actual.columns,
        config.column_name_policy,
        limit,
        &mut report,
    ) {
        report.kind = DiffKind::ColumnMismatch;
        return Ok((CompareVerdict::Wa, report));
    }

    let mismatch = expected
        .rows
        .iter()
        .zip(&actual.rows)
        .position(|(left, right)| left != right);
    if let Some(index) = mismatch
        && limit > 0
    {
        report.first_mismatch = Some(FirstMismatch {
            index,
            expected_row: expected.rows[index].clone(),
            actual_row: actual.rows[index].clone(),
        });
    }

    let common = expected.rows.len().min(actual.rows.len());
    let missing_rows = &expected.rows[common..];
    let extra_rows = &actual.rows[common..];
    let missing_taken = missing_rows.len().min(limit);
    let extra_taken = extra_rows.len().min(limit - missing_taken);
    report.missing = row_samples(&missing_rows[..missing_taken]);
    report.extra = row_samples(&extra_rows[..extra_taken]);
    report.truncated = (mismatch.is_some() && limit == 0)
        || missing_taken < missing_rows.len()
        || extra_taken < extra_rows.len();

    let verdict = if mismatch.is_none() && expected.rows.len() == actual.rows.len() {
        CompareVerdict::Ac
    } else {
        CompareVerdict::Wa
    };
    Ok((verdict, report))
}

/// 校验结果集的每行宽度、单元格类型和规范化值
fn validate_result_set(result: &ResultSet, context: &str) -> Result<(), CompareError> {
    validate_rows(
        result.rows.iter().map(|row| row.cells.as_slice()),
        &result.columns,
        || context.to_owned(),
    )
}

/// 校验行形状和单元格，供结果集与表快照共用；错误上下文仅在失败时构造
pub(crate) fn validate_rows<'a>(
    rows: impl IntoIterator<Item = &'a [Cell]>,
    columns: &[ColumnMeta],
    context: impl FnOnce() -> String,
) -> Result<(), CompareError> {
    for (index, row) in rows.into_iter().enumerate() {
        if row.len() != columns.len() {
            return Err(CompareError::InvalidRowWidth {
                context: context(),
                row: index,
                expected: columns.len(),
                actual: row.len(),
            });
        }
        for (column, (cell, meta)) in row.iter().zip(columns).enumerate() {
            if !meta.type_family.accepts(cell) {
                return Err(CompareError::InvalidCellType {
                    context: context(),
                    row: index,
                    column,
                    expected: meta.type_family,
                    actual: cell.kind(),
                });
            }
            if !crate::normalize::is_normalized_for(meta.type_family, cell) {
                return Err(CompareError::InvalidCellValue {
                    context: context(),
                    row: index,
                    column,
                    expected: meta.type_family,
                });
            }
        }
    }
    Ok(())
}

/// 将行数转换为 `u32`，溢出时饱和为 `u32::MAX`
fn row_total(count: usize) -> u32 {
    u32::try_from(count).unwrap_or(u32::MAX)
}

/// 将有序比较尾部的一行转换成一个样本
fn row_samples(rows: &[Row]) -> Vec<RowSample> {
    rows.iter()
        .map(|row| RowSample {
            row: row.clone(),
            count: 1,
        })
        .collect()
}

/// 统计每一行的出现次数
fn row_counts<R: Ord>(rows: &[R]) -> BTreeMap<&R, u32> {
    let mut counts = BTreeMap::new();
    for row in rows {
        *counts.entry(row).or_insert(0) += 1;
    }
    counts
}

/// 在预算内加入样本，超限时只设置 `truncated`
fn push_capped<T>(
    target: &mut Vec<T>,
    limit: usize,
    truncated: &mut bool,
    sample: impl FnOnce() -> T,
) {
    if target.len() < limit {
        target.push(sample());
    } else {
        *truncated = true;
    }
}

/// 检查列数、类型族和可选列名；不兼容时记录有限样本并返回 `false`
fn columns_compatible(
    expected: &[ColumnMeta],
    actual: &[ColumnMeta],
    column_name_policy: ColumnNamePolicy,
    limit: usize,
    report: &mut DiffReport,
) -> bool {
    if expected.len() != actual.len() {
        if limit == 0 || report.column_mismatch.is_some() {
            report.truncated = true;
        } else {
            report.column_mismatch = Some(ColumnMismatch {
                expected: expected.len(),
                actual: actual.len(),
            });
        }
        return false;
    }

    let mut compatible = true;
    for (index, (expected_column, actual_column)) in expected.iter().zip(actual).enumerate() {
        if !expected_column
            .type_family
            .compatible_with(actual_column.type_family)
        {
            compatible = false;
            push_capped(
                &mut report.type_mismatches,
                limit,
                &mut report.truncated,
                || TypeMismatch {
                    index,
                    expected: expected_column.type_family,
                    actual: actual_column.type_family,
                },
            );
        }
        if matches!(column_name_policy, ColumnNamePolicy::Exact)
            && expected_column.name != actual_column.name
        {
            compatible = false;
            push_capped(
                &mut report.column_name_mismatches,
                limit,
                &mut report.truncated,
                || ColumnNameMismatch {
                    index,
                    expected: expected_column.name.clone(),
                    actual: actual_column.name.clone(),
                },
            );
        }
    }
    compatible
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Cell, ColumnMeta, TypeFamily};

    fn result(rows: Vec<Row>) -> ResultSet {
        ResultSet::new(vec![ColumnMeta::new("value", TypeFamily::Text)], rows)
    }

    fn row(value: &str) -> Row {
        Row::new(vec![Cell::Text(value.to_owned())])
    }

    fn compare_multiset(
        expected: &Expected,
        actual: &ResultSet,
        config: &JudgeConfig,
    ) -> (CompareVerdict, DiffReport) {
        super::compare_multiset(expected, actual, config)
            .unwrap_or_else(|error| panic!("valid result sets should compare: {error}"))
    }

    fn compare_ordered(
        expected: &Expected,
        actual: &ResultSet,
        config: &JudgeConfig,
    ) -> (CompareVerdict, DiffReport) {
        super::compare_ordered(expected, actual, config)
            .unwrap_or_else(|error| panic!("valid result sets should compare: {error}"))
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
    fn multiset_rejects_rows_that_do_not_match_the_column_count() {
        let malformed = ResultSet::new(
            vec![
                ColumnMeta::new("first", TypeFamily::Text),
                ColumnMeta::new("second", TypeFamily::Text),
            ],
            vec![row("value")],
        );

        assert!(matches!(
            super::compare_multiset(&malformed, &malformed, &JudgeConfig::default()),
            Err(CompareError::InvalidRowWidth {
                context,
                row: 0,
                expected: 2,
                actual: 1,
            }) if context == "expected result"
        ));

        let valid = ResultSet::new(
            malformed.columns.clone(),
            vec![Row::new(vec![
                Cell::Text("first".into()),
                Cell::Text("second".into()),
            ])],
        );
        assert!(matches!(
            super::compare_multiset(&valid, &malformed, &JudgeConfig::default()),
            Err(CompareError::InvalidRowWidth { context, .. }) if context == "actual result"
        ));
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
    fn ordered_comparison_rejects_rows_that_do_not_match_the_column_count() {
        let malformed = ResultSet::new(
            vec![
                ColumnMeta::new("first", TypeFamily::Text),
                ColumnMeta::new("second", TypeFamily::Text),
            ],
            vec![row("value")],
        );

        assert!(matches!(
            super::compare_ordered(&malformed, &malformed, &JudgeConfig::default()),
            Err(CompareError::InvalidRowWidth {
                row: 0,
                expected: 2,
                actual: 1,
                ..
            })
        ));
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
    fn name_mismatch_is_reported_by_column_name() {
        let expected = ResultSet::new(
            vec![ColumnMeta::new("name", TypeFamily::Text)],
            vec![Row::new(vec![Cell::Text("Ada".into())])],
        );
        let actual = ResultSet::new(
            vec![ColumnMeta::new("who", TypeFamily::Text)],
            vec![Row::new(vec![Cell::Text("Ada".into())])],
        );
        let config = JudgeConfig {
            column_name_policy: ColumnNamePolicy::Exact,
            ..JudgeConfig::default()
        };
        let (_, diff) = compare_multiset(&expected, &actual, &config);
        assert_eq!(diff.column_name_mismatches.len(), 1);
        assert!(diff.type_mismatches.is_empty());
    }

    #[test]
    fn ordered_length_difference_reports_the_missing_tail_row() {
        let expected = result(vec![row("a"), row("b")]);
        let actual = result(vec![row("a")]);
        let (verdict, diff) = compare_ordered(&expected, &actual, &JudgeConfig::default());
        assert_eq!(verdict, CompareVerdict::Wa);
        assert_eq!(diff.missing.len(), 1);
        assert_eq!(diff.missing[0].row, row("b"));
    }

    #[test]
    fn zero_sample_limit_collects_no_samples() {
        let expected = result((0..25).map(|i| row(&format!("{i}"))).collect());
        let actual = result(Vec::new());
        let config = JudgeConfig {
            max_diff_samples: 0,
            ..JudgeConfig::default()
        };
        let (verdict, diff) = compare_multiset(&expected, &actual, &config);
        assert_eq!(verdict, CompareVerdict::Wa);
        assert!(diff.missing.is_empty());
        assert!(diff.truncated);
    }
}
