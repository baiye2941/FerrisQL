//! 差异报告采样预算的公开契约测试
use ferrisql_core::{
    Cell, ColumnMeta, ColumnNamePolicy, CompareError, CompareVerdict, DiffKind, JudgeConfig,
    ResultSet, Row, TableSnapshot, TypeFamily, compare_multiset, compare_ordered, snapshot_compare,
};

fn config(limit: usize) -> JudgeConfig {
    JudgeConfig {
        column_name_policy: ColumnNamePolicy::Exact,
        max_diff_samples: limit,
        ..JudgeConfig::default()
    }
}

#[test]
fn column_samples_are_capped_without_changing_the_verdict() -> Result<(), CompareError> {
    let expected = ResultSet::new(vec![ColumnMeta::new("a", TypeFamily::Text); 2], vec![]);
    let actual = ResultSet::new(vec![ColumnMeta::new("b", TypeFamily::Bytes); 2], vec![]);
    for compare in [compare_ordered, compare_multiset] {
        for limit in [0, 1, 2] {
            let (verdict, report) = compare(&expected, &actual, &config(limit))?;
            assert_eq!(verdict, CompareVerdict::Wa);
            assert_eq!(report.kind, DiffKind::ColumnMismatch);
            assert_eq!(report.type_mismatches.len(), limit);
            assert_eq!(report.column_name_mismatches.len(), limit);
            assert_eq!(report.truncated, limit < 2);
        }
    }
    Ok(())
}

#[test]
fn zero_limit_keeps_column_totals_without_samples() -> Result<(), CompareError> {
    let expected = ResultSet::new(vec![ColumnMeta::new("value", TypeFamily::Text)], vec![]);
    let actual = ResultSet::new(vec![], vec![]);
    for compare in [compare_multiset, compare_ordered] {
        let (verdict, report) = compare(&expected, &actual, &config(0))?;
        assert_eq!(verdict, CompareVerdict::Wa);
        assert_eq!(report.kind, DiffKind::ColumnMismatch);
        assert_eq!((report.expected_cols, report.actual_cols), (1, 0));
        assert!(report.column_mismatch.is_none());
        assert!(report.truncated);
    }
    Ok(())
}

#[test]
fn snapshot_column_limits_apply_across_tables_in_table_order() -> Result<(), CompareError> {
    let tables = |family, name| {
        ["z", "a"].map(|table| {
            TableSnapshot::new(
                table,
                vec![ColumnMeta::new(format!("{table}_{name}"), family)],
                vec![],
            )
        })
    };
    let [z, a] = tables(TypeFamily::Text, "old");
    let expected = [z, a, TableSnapshot::new("m", vec![], vec![vec![]])];
    let [z, a] = tables(TypeFamily::Bytes, "new");
    let actual = [z, a, TableSnapshot::new("m", vec![], vec![])];
    let (verdict, report) = snapshot_compare(&expected, &actual, &config(1))?;
    assert_eq!(verdict, CompareVerdict::Wa);
    assert_eq!(report.kind, DiffKind::Snapshot);
    assert_eq!(report.type_mismatches.len(), 1);
    assert_eq!(report.column_name_mismatches.len(), 1);
    assert_eq!(report.column_name_mismatches[0].expected, "a_old");
    assert_eq!(report.missing.len(), 1);
    assert!(report.truncated);
    Ok(())
}

#[test]
fn snapshot_row_samples_share_one_limit_across_tables() -> Result<(), CompareError> {
    let table = |name, rows| TableSnapshot::new(name, vec![], rows);
    let expected = [
        table("a", vec![]),
        table("b", vec![vec![]]),
        table("c", vec![]),
    ];
    let actual = [
        table("a", vec![vec![]]),
        table("b", vec![]),
        table("d", vec![]),
    ];
    for limit in 0..=4 {
        let (verdict, report) = snapshot_compare(&expected, &actual, &config(limit))?;
        assert_eq!(verdict, CompareVerdict::Wa);
        assert_eq!(report.missing.len() + report.extra.len(), limit);
        assert_eq!(report.truncated, limit < 4);
    }
    Ok(())
}

#[test]
fn snapshot_marks_omitted_column_counts_as_truncated() -> Result<(), CompareError> {
    let expected = ["a", "b"].map(|name| TableSnapshot::new(name, vec![], vec![]));
    let actual = ["a", "b"].map(|name| {
        TableSnapshot::new(
            name,
            vec![ColumnMeta::new("value", TypeFamily::Text)],
            vec![],
        )
    });
    for limit in [0, 1, 2] {
        let (verdict, report) = snapshot_compare(&expected, &actual, &config(limit))?;
        assert_eq!(verdict, CompareVerdict::Wa);
        assert_eq!(report.column_mismatch.is_some(), limit > 0);
        assert!(report.truncated);
    }
    Ok(())
}

#[test]
fn duplicate_tables_are_deduplicated_before_sampling() -> Result<(), CompareError> {
    let table = |name| TableSnapshot::new(name, vec![], vec![]);
    let expected = ["z", "z", "a", "a"].map(table);
    let actual = ["a", "a", "b", "b"].map(table);
    for limit in [0, 1, 3] {
        let (verdict, report) = snapshot_compare(&expected, &actual, &config(limit))?;
        assert_eq!(verdict, CompareVerdict::Wa);
        assert_eq!(report.duplicate_tables, ["a", "b", "z"][..limit]);
        assert_eq!(report.truncated, limit < 3);
    }
    Ok(())
}

#[test]
fn multiset_respects_zero_and_nonzero_sample_limits() -> Result<(), CompareError> {
    let result = |values: &[&str]| {
        ResultSet::new(
            vec![ColumnMeta::new("v", TypeFamily::Text)],
            values
                .iter()
                .map(|&value| Row::new(vec![Cell::Text(value.to_owned())]))
                .collect(),
        )
    };
    let expected = result(&["a", "a", "b"]);
    let reordered = result(&["b", "a", "a"]);
    let different = result(&["a", "b", "b"]);

    let (verdict, report) = compare_multiset(&expected, &result(&["a"]), &config(0))?;
    assert_eq!(verdict, CompareVerdict::Wa);
    assert_eq!((report.expected_rows, report.actual_rows), (3, 1));
    assert_eq!((report.expected_cols, report.actual_cols), (1, 1));
    assert!(report.missing.is_empty() && report.extra.is_empty() && report.truncated);

    for limit in [0, 1] {
        for actual in [&expected, &reordered] {
            let (verdict, report) = compare_multiset(&expected, actual, &config(limit))?;
            assert_eq!(verdict, CompareVerdict::Ac);
            assert_eq!(report.kind, DiffKind::RowMultiset);
            assert_eq!((report.expected_rows, report.actual_rows), (3, 3));
            assert!(report.missing.is_empty());
            assert!(report.extra.is_empty());
            assert!(report.duplicates.is_empty());
            assert!(!report.truncated);
        }

        let (verdict, report) = compare_multiset(&expected, &different, &config(limit))?;
        assert_eq!(verdict, CompareVerdict::Wa);
        assert_eq!((report.expected_rows, report.actual_rows), (3, 3));
        assert_eq!(report.missing.len(), limit);
        assert!(report.extra.is_empty());
        assert_eq!(report.duplicates.len(), limit);
        if let Some(sample) = report.duplicates.first() {
            assert_eq!((sample.expected_count, sample.actual_count), (2, 1));
        }
        assert!(report.truncated);
    }
    Ok(())
}

#[test]
fn zero_limit_hides_ordered_row_values_without_accepting_a_mismatch() -> Result<(), CompareError> {
    let result = |value| {
        ResultSet::new(
            vec![ColumnMeta::new("v", TypeFamily::Text)],
            vec![Row::new(vec![Cell::Text(String::from(value))])],
        )
    };
    let (verdict, report) = compare_ordered(&result("a"), &result("b"), &config(0))?;
    assert_eq!(verdict, CompareVerdict::Wa);
    assert!(report.first_mismatch.is_none());
    assert!(report.truncated);
    Ok(())
}
