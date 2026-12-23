//! 将数据库驱动返回的原始字节规范化为可比较的 [`Cell`]
//!
//! 规范化消除同一值的书写差异：整数 `1` 与定点数 `1.00` 统一为
//! `Cell::Decimal("1")`，日期时间秒小数统一补足六位，文本与二进制值
//! 原样保留，不做 trim 或大小写折叠，输入不是该类型族的合法书写时，
//! 返回 [`NormalizeError`]，并保留列类型与原始文本用于定位

use crate::{Cell, JudgeConfig, TypeFamily};
use thiserror::Error;

/// 规范化失败的原因
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum NormalizeError {
    /// 浮点数不能直接用于默认判题，因为浮点数具有表示误差，除非使用
    /// CAST 或 ROUND 转成定点小数
    #[error("FLOAT/DOUBLE values require an explicit CAST or ROUND in the problem definition")]
    UnsupportedFloat,
    /// 值不是该类型族的合法书写，保留传入的列类型和原始文本
    #[error("invalid {family:?} value: {value}")]
    InvalidValue { family: TypeFamily, value: String },
}

/// 规范化数据库驱动返回的非 NULL 值
///
/// `raw` 是驱动给出的原始字节；`family` 决定按哪种类型族解释和校验
/// `config` 目前未参与判定，保留给后续按配置放宽或收紧策略（如浮点容差）
///
/// 返回 [`NormalizeError::UnsupportedFloat`] 表示 Float 列的非空值一律拒绝；
/// 返回 [`NormalizeError::InvalidValue`] 表示文本不是该类型族的合法书写
pub fn normalize_cell(
    family: TypeFamily,
    raw: &[u8],
    _config: &JudgeConfig,
) -> Result<Cell, NormalizeError> {
    let text = || {
        std::str::from_utf8(raw).map_err(|_| NormalizeError::InvalidValue {
            family,
            value: "invalid UTF-8".to_owned(),
        })
    };
    match family {
        TypeFamily::Bytes => Ok(Cell::Bytes(raw.to_vec())),
        TypeFamily::Float => Err(NormalizeError::UnsupportedFloat),
        TypeFamily::Integer | TypeFamily::Decimal => {
            norm_decimal(family, text()?).map(Cell::Decimal)
        }
        TypeFamily::Text => Ok(Cell::Text(text()?.to_owned())),
        TypeFamily::Date => norm_date(text()?).map(Cell::Date),
        TypeFamily::DateTime => norm_datetime(text()?).map(Cell::DateTime),
        TypeFamily::Boolean => match text()? {
            value if value == "0" || value.eq_ignore_ascii_case("false") => {
                Ok(Cell::Decimal("0".to_owned()))
            }
            value if value == "1" || value.eq_ignore_ascii_case("true") => {
                Ok(Cell::Decimal("1".to_owned()))
            }
            value => Err(NormalizeError::InvalidValue {
                family,
                value: value.to_owned(),
            }),
        },
        TypeFamily::Unknown => Err(NormalizeError::InvalidValue {
            family,
            value: text()?.to_owned(),
        }),
    }
}

/// 动态 MySQL 行解码器使用的可空版本
///
/// `raw` 为 `None` 时返回 [`Cell::Null`]，否则转交 [`normalize_cell`]
/// 按同样的规则处理一个非空单元格
pub fn normalize_nullable_cell(
    family: TypeFamily,
    raw: Option<&[u8]>,
    config: &JudgeConfig,
) -> Result<Cell, NormalizeError> {
    raw.map_or(Ok(Cell::Null), |value| {
        normalize_cell(family, value, config)
    })
}

pub(crate) fn is_normalized_cell(cell: &Cell) -> bool {
    match cell {
        Cell::Null | Cell::Text(_) | Cell::Bytes(_) => true,
        Cell::Decimal(value) => is_canonical_decimal(value),
        Cell::Date(value) => is_valid_date(value),
        Cell::DateTime(value) => {
            norm_datetime(value).is_ok_and(|normalized| normalized == value.as_str())
        }
    }
}

pub(crate) fn is_normalized_for(family: TypeFamily, cell: &Cell) -> bool {
    match (family, cell) {
        (_, Cell::Null) => true,
        (TypeFamily::Integer, Cell::Decimal(value)) => norm_decimal(TypeFamily::Integer, value)
            .is_ok_and(|normalized| normalized == value.as_str()),
        (TypeFamily::Decimal, Cell::Decimal(value)) => is_canonical_decimal(value),
        (TypeFamily::Boolean, Cell::Decimal(value)) => value == "0" || value == "1",
        (TypeFamily::Text, Cell::Text(_)) | (TypeFamily::Bytes, Cell::Bytes(_)) => true,
        (TypeFamily::Date, Cell::Date(value)) => is_valid_date(value),
        (TypeFamily::DateTime, Cell::DateTime(value)) => {
            norm_datetime(value).is_ok_and(|normalized| normalized == value.as_str())
        }
        _ => false,
    }
}

fn is_canonical_decimal(value: &str) -> bool {
    norm_decimal(TypeFamily::Decimal, value).is_ok_and(|normalized| normalized == value)
}

/// 对 Decimal 和 Integer 规范化
///
/// 书写规则：允许首尾空白和一个前置正负号；整数部分至少有一位十进制
/// 数字；`Integer` 拒绝带小数点的输入，`Decimal` 写出小数点时必须在其后
/// 提供数字，规范化结果去整数部分前导零、去小数部分尾随零；`0` 与其
/// 负零写法统一为 `"0"`，正号不保留
fn norm_decimal(family: TypeFamily, raw: &str) -> Result<String, NormalizeError> {
    let invalid = || NormalizeError::InvalidValue {
        family,
        value: raw.to_owned(),
    };
    let digits = |part: &str| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_digit());
    let value = raw.trim();
    let (sign, unsigned) = match value.as_bytes().first() {
        Some(b'+') => ("", &value[1..]),
        Some(b'-') => ("-", &value[1..]),
        _ => ("", value),
    };
    let (integer, fractional) = match unsigned.split_once('.') {
        None => (unsigned, ""),
        Some((integer, fraction)) if family == TypeFamily::Decimal && digits(fraction) => {
            (integer, fraction)
        }
        Some(_) => return Err(invalid()),
    };
    if !digits(integer) {
        return Err(invalid());
    }

    let integer = integer.trim_start_matches('0');
    let integer = if integer.is_empty() { "0" } else { integer };
    let fractional = fractional.trim_end_matches('0');
    if fractional.is_empty() {
        return if sign.is_empty() || integer == "0" {
            Ok(integer.to_owned())
        } else {
            Ok(format!("{sign}{integer}"))
        };
    }

    Ok(format!("{sign}{integer}.{fractional}"))
}

/// 规范化 `Date`，检查日期是否符合 `YYYY-MM-DD` 格式
/// 校验通过时原样返回，失败时返回 [`NormalizeError::InvalidValue`]
fn norm_date(raw: &str) -> Result<String, NormalizeError> {
    if is_valid_date(raw) {
        Ok(raw.to_owned())
    } else {
        Err(NormalizeError::InvalidValue {
            family: TypeFamily::Date,
            value: raw.to_owned(),
        })
    }
}

/// 校验 `YYYY-MM-DD` 日期文本
///
/// 三段宽度固定为 4-2-2 且全为数字；按公历规则校验月份天数与闰年，
/// 年或日为零视为无效，该判定独立于 MySQL 会话的 `sql_mode`
fn is_valid_date(raw: &str) -> bool {
    let Some((year, month_and_day)) = raw.split_once('-') else {
        return false;
    };
    let Some((month, day)) = month_and_day.split_once('-') else {
        return false;
    };
    if day.contains('-')
        || year.len() != 4
        || month.len() != 2
        || day.len() != 2
        || ![year, month, day]
            .into_iter()
            .all(|part| part.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return false;
    }
    let (Ok(year), Ok(month), Ok(day)) =
        (year.parse::<u16>(), month.parse::<u8>(), day.parse::<u8>())
    else {
        return false;
    };
    let days_in_month = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if year % 400 == 0 || (year % 4 == 0 && year % 100 != 0) => 29,
        2 => 28,
        _ => 0,
    };
    year != 0 && day != 0 && day <= days_in_month
}

/// 对 datetime 规范化
///
/// 把日期时间文本统一成 `YYYY-MM-DD HH:MM:SS.ffffff`，其中 ffffff 是
/// 固定六位的秒小数，缺位在右侧补零，日期部分按 [`is_valid_date`] 校验；
/// 小时、分钟、秒分别限制在 23、59、59 以内，秒小数接受 1 至 6 位数字
fn norm_datetime(raw: &str) -> Result<String, NormalizeError> {
    let (date, time) = raw
        .split_once(' ')
        .ok_or_else(|| NormalizeError::InvalidValue {
            family: TypeFamily::DateTime,
            value: raw.to_owned(),
        })?;
    if !is_valid_date(date) {
        return Err(NormalizeError::InvalidValue {
            family: TypeFamily::DateTime,
            value: raw.to_owned(),
        });
    }
    let mut time_parts = time.split(':');
    let hour = time_parts.next().unwrap_or_default();
    let minute = time_parts.next().unwrap_or_default();
    let seconds = time_parts.next().unwrap_or_default();
    if time_parts.next().is_some()
        || hour.len() != 2
        || minute.len() != 2
        || !hour.bytes().all(|byte| byte.is_ascii_digit())
        || !minute.bytes().all(|byte| byte.is_ascii_digit())
        || !within(hour, 23)
        || !within(minute, 59)
    {
        return Err(NormalizeError::InvalidValue {
            family: TypeFamily::DateTime,
            value: raw.to_owned(),
        });
    }
    let (second, fraction) = seconds.split_once('.').unwrap_or((seconds, "000000"));
    if second.len() != 2
        || !second.bytes().all(|byte| byte.is_ascii_digit())
        || !(1..=6).contains(&fraction.len())
        || !fraction.bytes().all(|byte| byte.is_ascii_digit())
        || !within(second, 59)
    {
        return Err(NormalizeError::InvalidValue {
            family: TypeFamily::DateTime,
            value: raw.to_owned(),
        });
    }
    Ok(format!("{date} {hour}:{minute}:{second}.{:0<6}", fraction))
}

/// 判断两位以内的数字段是否在 `[0, max]` 范围内
fn within(part: &str, max: u8) -> bool {
    part.parse::<u8>().is_ok_and(|value| value <= max)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config() -> JudgeConfig {
        JudgeConfig::default()
    }

    #[test]
    fn decimal_scale_and_negative_zero_are_normalized() {
        assert_eq!(
            normalize_cell(TypeFamily::Decimal, b"001.00", &config()),
            Ok(Cell::Decimal("1".to_owned()))
        );
        assert_eq!(
            normalize_cell(TypeFamily::Decimal, b"-0.000", &config()),
            Ok(Cell::Decimal("0".to_owned()))
        );
        assert_eq!(
            normalize_cell(TypeFamily::Decimal, b" -000.0100 ", &config()),
            Ok(Cell::Decimal("-0.01".to_owned()))
        );
    }

    #[test]
    fn text_is_exact_and_not_trimmed() {
        assert_ne!(
            normalize_cell(TypeFamily::Text, b"abc", &config()),
            normalize_cell(TypeFamily::Text, b"abc ", &config())
        );
        assert_ne!(
            normalize_cell(TypeFamily::Text, b"abc", &config()),
            normalize_cell(TypeFamily::Text, b"ABC", &config())
        );
    }

    #[test]
    fn null_is_not_text_null_or_empty() {
        assert_eq!(
            normalize_nullable_cell(TypeFamily::Text, None, &config()),
            Ok(Cell::Null)
        );
        assert_ne!(Cell::Null, Cell::Text("NULL".to_owned()));
        assert_ne!(Cell::Null, Cell::Text(String::new()));
    }

    #[test]
    fn datetime_is_padded_to_microseconds() {
        assert_eq!(
            normalize_cell(TypeFamily::DateTime, b"2026-01-01 08:00:00.1", &config()),
            Ok(Cell::DateTime("2026-01-01 08:00:00.100000".to_owned()))
        );
    }

    #[test]
    fn float_is_rejected_without_an_explicit_policy() {
        assert_eq!(
            normalize_cell(TypeFamily::Float, b"1.5", &config()),
            Err(NormalizeError::UnsupportedFloat)
        );
    }

    #[test]
    fn binary_values_are_not_required_to_be_utf8() {
        assert_eq!(
            normalize_cell(TypeFamily::Bytes, &[0xff, 0x00, 0x80], &config()),
            Ok(Cell::Bytes(vec![0xff, 0x00, 0x80]))
        );
    }

    #[test]
    fn impossible_calendar_and_time_values_are_rejected() {
        for date in [
            "0000-01-01",
            "2026-00-01",
            "2026-01-00",
            "2026-13-45",
            "2026-02-29",
            "2026-04-31",
        ] {
            assert!(
                normalize_cell(TypeFamily::Date, date.as_bytes(), &config()).is_err(),
                "expected invalid date {date} to be rejected"
            );
        }
        assert!(normalize_cell(TypeFamily::DateTime, b"2026-01-01 99:99:99", &config()).is_err());
        assert!(matches!(
            normalize_cell(TypeFamily::DateTime, b"2026-02-31 12:00:00", &config()),
            Err(NormalizeError::InvalidValue {
                family: TypeFamily::DateTime,
                ..
            })
        ));
    }

    #[test]
    fn valid_leap_days_are_accepted() {
        for date in ["2000-02-29", "2024-02-29"] {
            assert!(
                normalize_cell(TypeFamily::Date, date.as_bytes(), &config()).is_ok(),
                "expected valid leap day {date} to be accepted"
            );
        }
        assert!(normalize_cell(TypeFamily::Date, b"1900-02-29", &config()).is_err());
    }
}
