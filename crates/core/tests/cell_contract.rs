//! 单元格规范化与比较的公开契约测试

use ferrisql_core::{
    Cell, ColumnMeta, CompareError, CompareVerdict, JudgeConfig, NormalizeError, ResultSet, Row,
    TableSnapshot, TypeFamily, compare_multiset, compare_ordered, normalize_cell,
    normalize_nullable_cell, snapshot_compare,
};

fn result(family: TypeFamily, cell: Cell) -> ResultSet {
    ResultSet::new(
        vec![ColumnMeta::new("value", family)],
        vec![Row::new(vec![cell])],
    )
}

fn assert_invalid(family: TypeFamily, raw: &str) {
    assert_eq!(
        normalize_cell(family, raw.as_bytes(), &JudgeConfig::default()),
        Err(NormalizeError::InvalidValue {
            family,
            value: raw.into()
        })
    );
}

#[test]
fn integer_syntax_and_decimal_comparison() -> Result<(), Box<dyn std::error::Error>> {
    for raw in ["1.5", "1.0", "-0.00", "1.", "", "+", "1e2"] {
        assert_invalid(TypeFamily::Integer, raw);
    }
    let config = JudgeConfig::default();
    let integer = normalize_cell(TypeFamily::Integer, b" +001 ", &config)?;
    let decimal = normalize_cell(TypeFamily::Decimal, b"1.00", &config)?;
    let expected = result(TypeFamily::Integer, integer);
    let actual = result(TypeFamily::Decimal, decimal);
    assert_eq!(
        compare_multiset(&expected, &actual, &config)?.0,
        CompareVerdict::Ac
    );
    Ok(())
}

#[test]
fn decimal_point_requires_digits_on_both_sides() {
    for raw in ["1.", " -03. ", ".2", "1.2.3", "1e2"] {
        assert_invalid(TypeFamily::Decimal, raw);
    }
    for (raw, expected) in [
        ("-001", "-1"),
        ("+001.0000000000000000000100", "1.00000000000000000001"),
    ] {
        assert_eq!(
            normalize_cell(TypeFamily::Decimal, raw.as_bytes(), &JudgeConfig::default()),
            Ok(Cell::Decimal(expected.into()))
        );
    }
}

#[test]
fn dates_and_datetimes_require_a_complete_calendar_date() {
    for date in [
        "0000-00-00",
        "0000-01-01",
        "2026-00-15",
        "2026-02-00",
        "10000-01-01",
    ] {
        assert_invalid(TypeFamily::Date, date);
        assert_invalid(TypeFamily::DateTime, &format!("{date} 12:00:00"));
    }
}

#[test]
fn datetime_fraction_is_optional_but_requires_digits_after_the_point() {
    let config = JudgeConfig::default();
    for suffix in [".", ".1234567", ".1.", ".x"] {
        assert_invalid(
            TypeFamily::DateTime,
            &format!("2026-01-01 12:00:00{suffix}"),
        );
    }
    for (suffix, micros) in [("", "000000"), (".1", "100000"), (".000001", "000001")] {
        let raw = format!("0001-01-01 00:00:00{suffix}");
        assert_eq!(
            normalize_nullable_cell(TypeFamily::DateTime, Some(raw.as_bytes()), &config),
            Ok(Cell::DateTime(format!("0001-01-01 00:00:00.{micros}")))
        );
    }
}

#[test]
fn result_comparisons_reject_invalid_cells_even_when_both_sides_match() {
    let invalid = result(TypeFamily::Decimal, Cell::Text("1".into()));
    let valid = result(TypeFamily::Decimal, Cell::Decimal("1".into()));
    let config = JudgeConfig::default();
    for compare in [compare_multiset, compare_ordered] {
        for (expected, actual, context) in [
            (&invalid, &invalid, "expected result"),
            (&invalid, &valid, "expected result"),
            (&valid, &invalid, "actual result"),
        ] {
            assert_eq!(
                compare(expected, actual, &config),
                Err(CompareError::InvalidCellType {
                    context: context.into(),
                    row: 0,
                    column: 0,
                    expected: TypeFamily::Decimal,
                    actual: "text",
                })
            );
        }
    }
}

#[test]
fn snapshots_locate_invalid_cells_before_matching_tables() {
    let invalid = [TableSnapshot::new(
        "records",
        vec![
            ColumnMeta::new("id", TypeFamily::Integer),
            ColumnMeta::new("value", TypeFamily::Bytes),
        ],
        vec![
            vec![Cell::Decimal("1".into()), Cell::Null],
            vec![Cell::Decimal("2".into()), Cell::Text("bytes".into())],
        ],
    )];
    for (expected, side) in [(&invalid[..], "expected"), (&[][..], "actual")] {
        assert_eq!(
            snapshot_compare(expected, &invalid, &JudgeConfig::default()),
            Err(CompareError::InvalidCellType {
                context: format!("{side} snapshot `records`"),
                row: 1,
                column: 1,
                expected: TypeFamily::Bytes,
                actual: "text",
            })
        );
    }
}

#[test]
fn comparisons_accept_normalized_cells_and_nulls() -> Result<(), Box<dyn std::error::Error>> {
    let config = JudgeConfig::default();
    for (family, raw) in [
        (TypeFamily::Integer, "1"),
        (TypeFamily::Decimal, "1.00"),
        (TypeFamily::Boolean, "true"),
        (TypeFamily::Text, "1"),
        (TypeFamily::Bytes, "bytes"),
        (TypeFamily::Date, "0001-01-01"),
        (TypeFamily::Date, "0999-12-31"),
        (TypeFamily::Date, "9999-12-31"),
        (TypeFamily::DateTime, "9999-12-31 23:59:59.999999"),
    ] {
        let set = result(family, normalize_cell(family, raw.as_bytes(), &config)?);
        let (verdict, _) = compare_multiset(&set, &set, &config)?;
        assert_eq!(verdict, CompareVerdict::Ac);
        let nullable = result(family, normalize_nullable_cell(family, None, &config)?);
        assert_eq!(
            compare_ordered(&nullable, &nullable, &config)?.0,
            CompareVerdict::Ac
        );
    }

    for family in [TypeFamily::Float, TypeFamily::Unknown] {
        let nullable = result(family, normalize_nullable_cell(family, None, &config)?);
        assert_eq!(
            compare_ordered(&nullable, &nullable, &config)?.0,
            CompareVerdict::Ac
        );
        let invalid = result(family, Cell::Decimal("1.5".into()));
        assert!(matches!(
            compare_multiset(&invalid, &invalid, &config),
            Err(CompareError::InvalidCellType { .. })
        ));
    }
    Ok(())
}

#[test]
fn comparisons_reject_unnormalized_or_out_of_range_cell_values() {
    let config = JudgeConfig::default();
    for (family, valid, invalid) in [
        (
            TypeFamily::Decimal,
            Cell::Decimal("1".into()),
            Cell::Decimal("1.0".into()),
        ),
        (
            TypeFamily::Decimal,
            Cell::Decimal("1".into()),
            Cell::Decimal("+1".into()),
        ),
        (
            TypeFamily::Integer,
            Cell::Decimal("1".into()),
            Cell::Decimal("1.5".into()),
        ),
        (
            TypeFamily::Boolean,
            Cell::Decimal("1".into()),
            Cell::Decimal("2".into()),
        ),
        (
            TypeFamily::DateTime,
            Cell::DateTime("2026-01-01 08:00:00.100000".into()),
            Cell::DateTime("2026-01-01 08:00:00.1".into()),
        ),
    ] {
        let expected = result(family, valid);
        let actual = result(family, invalid);
        let comparison = compare_multiset(&expected, &actual, &config);
        assert!(
            matches!(comparison, Err(CompareError::InvalidCellValue { .. })),
            "expected invalid value for {family:?}, got {comparison:?}"
        );
    }
}

#[test]
fn cell_json_requires_canonical_values() -> Result<(), Box<dyn std::error::Error>> {
    assert!(serde_json::from_str::<Cell>(r#"{"kind":"decimal","value":"1.00"}"#).is_err());
    assert!(
        serde_json::from_str::<Cell>(r#"{"kind":"datetime","value":"2026-01-01 08:00:00.1"}"#)
            .is_err()
    );
    assert!(serde_json::to_string(&Cell::Decimal("01".into())).is_err());
    let canonical = Cell::DateTime("2026-01-01 08:00:00.100000".into());
    assert_eq!(
        serde_json::from_str::<Cell>(&serde_json::to_string(&canonical)?)?,
        canonical
    );
    Ok(())
}
