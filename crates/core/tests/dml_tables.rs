//! DML 权限与 INSERT 快照的公开契约测试
use ferrisql_core::{
    Cell, ColumnMeta, CompareVerdict, DiffKind, JudgeConfig, PolicyError, Row, TableSnapshot,
    TaskType, TypeFamily, normalize_cell, snapshot_compare, validate_statement,
};
use std::collections::BTreeSet;

#[test]
fn dml_targets_only_require_write_permission() -> Result<(), PolicyError> {
    for (task_type, sql) in [
        (TaskType::Update, "UPDATE t SET value = 2 WHERE id = 1"),
        (TaskType::Delete, "DELETE FROM t WHERE id = 1"),
        (TaskType::Insert, "INSERT INTO t (value) VALUES (1)"),
    ] {
        let config = JudgeConfig {
            task_type,
            target_tables: BTreeSet::from(["t".into()]),
            ..JudgeConfig::default()
        };
        let statement = validate_statement(sql, &config)?;
        assert_eq!(statement.target_table.as_deref(), Some("t"));
        assert_eq!(statement.referenced_tables, config.target_tables);
    }
    Ok(())
}

#[test]
fn dml_sources_require_read_permission_even_for_the_target_table() -> Result<(), PolicyError> {
    let mut config = JudgeConfig {
        target_tables: BTreeSet::from(["t".into()]),
        allowed_tables: BTreeSet::from(["source_rows".into()]),
        ..JudgeConfig::default()
    };
    for (task_type, sql) in [
        (
            TaskType::Update,
            "UPDATE t SET value = (SELECT MAX(value) FROM t)",
        ),
        (
            TaskType::Delete,
            "DELETE FROM t WHERE id IN (SELECT id FROM other_rows)",
        ),
        (
            TaskType::Insert,
            "INSERT INTO t (value) SELECT value FROM t",
        ),
        (
            TaskType::Insert,
            "INSERT INTO t (value) SELECT value FROM other_rows",
        ),
    ] {
        config.task_type = task_type;
        assert_eq!(
            validate_statement(sql, &config),
            Err(PolicyError::Policy {
                feature: "table_not_allowed".into()
            }),
            "{sql}"
        );
    }
    config.task_type = TaskType::Insert;
    let statement = validate_statement(
        "INSERT INTO t (value) SELECT value FROM source_rows",
        &config,
    )?;
    assert_eq!(
        statement.referenced_tables,
        BTreeSet::from(["source_rows".into(), "t".into()])
    );
    Ok(())
}

#[test]
fn insert_snapshots_preserve_duplicate_counts_and_sample_order()
-> Result<(), Box<dyn std::error::Error>> {
    let config = JudgeConfig {
        task_type: TaskType::Insert,
        target_tables: BTreeSet::from(["t".into()]),
        max_diff_samples: 1,
        ..JudgeConfig::default()
    };
    let statement = validate_statement("INSERT INTO t (value) VALUES (1), (2)", &config)?;
    let table = statement.target_table.ok_or("missing insert target")?;
    let one = normalize_cell(TypeFamily::Integer, b"1", &config)?;
    let two = normalize_cell(TypeFamily::Integer, b"2", &config)?;
    let snapshot = |column: &str, values: Vec<Cell>| {
        [TableSnapshot::new(
            &table,
            vec![ColumnMeta::new(column, TypeFamily::Integer)],
            values.into_iter().map(|value| vec![value]).collect(),
        )]
    };
    let expected = snapshot("value", vec![one.clone(), one.clone(), two.clone()]);
    let reordered = snapshot("value", vec![two.clone(), one.clone(), one.clone()]);
    assert_eq!(
        snapshot_compare(&expected, &reordered, &config)?.0,
        CompareVerdict::Ac
    );

    let actual = snapshot("value", vec![one.clone(), two.clone(), two]);
    let (verdict, report) = snapshot_compare(&expected, &actual, &config)?;
    assert_eq!(verdict, CompareVerdict::Wa);
    assert_eq!(report.kind, DiffKind::Snapshot);
    assert_eq!((report.expected_rows, report.actual_rows), (3, 3));
    assert_eq!(report.missing.len(), 1);
    assert_eq!(report.missing[0].row, Row::new(vec![one]));
    assert_eq!(report.missing[0].count, 1);
    assert!(report.extra.is_empty());
    assert_eq!(report.duplicates.len(), 1);
    assert_eq!(report.duplicates[0].row, report.missing[0].row);
    assert_eq!(report.duplicates[0].expected_count, 2);
    assert_eq!(report.duplicates[0].actual_count, 1);
    assert!(report.truncated);

    let (verdict, report) = snapshot_compare(
        &snapshot("value", vec![]),
        &snapshot("other", vec![]),
        &config,
    )?;
    assert_eq!(verdict, CompareVerdict::Wa);
    assert_eq!(report.column_name_mismatches.len(), 1);
    Ok(())
}
