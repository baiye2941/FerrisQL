//! 驱动值规范化

use crate::{Cell, JudgeConfig, Row, TypeFamily};
use thiserror::Error;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum NormalizeError {
    #[error("FLOAT/DOUBLE values require an explicit CAST or ROUND in the problem definition")]
    UnsupportedFloat, // 浮点数不能直接用于默认判题, 因为浮点数具有表示误差, 除非使用 CAST 或 ROUND 转成定点小数
    #[error("invalid {family:?} value: {value}")]
    InvalidValue { family: TypeFamily, value: String },
}

// 规范化数据库驱动返回的非 NULL 值。
pub fn normalize_cell(
    family: TypeFamily,
    raw: &[u8],
    _config: &JudgeConfig,
) -> Result<Cell, NormalizeError> {
    match family {
        TypeFamily::Bytes => Ok(Cell::Bytes(raw.to_vec())),
        TypeFamily::Float => Err(NormalizeError::UnsupportedFloat),
        TypeFamily::Integer
        | TypeFamily::Decimal
        | TypeFamily::Text
        | TypeFamily::Date
        | TypeFamily::DateTime
        | TypeFamily::Boolean
        | TypeFamily::Unknown => {
            let value = std::str::from_utf8(raw).map_err(|_| NormalizeError::InvalidValue {
                family,
                value: "invalid UTF-8".to_owned(),
            })?;

            match family {
                TypeFamily::Integer | TypeFamily::Decimal => norm_decimal(value).map(Cell::Decimal),
                TypeFamily::Text => Ok(Cell::Text(value.to_owned())),
                TypeFamily::Date => norm_date(value).map(Cell::Date),
                TypeFamily::DateTime => norm_datetime(value).map(Cell::DateTime),
                TypeFamily::Boolean => match value.to_ascii_lowercase().as_str() {
                    "0" | "false" => Ok(Cell::Decimal("0".to_owned())),
                    "1" | "true" => Ok(Cell::Decimal("1".to_owned())),
                    _ => Err(NormalizeError::InvalidValue {
                        family,
                        value: value.to_owned(),
                    }),
                },
                TypeFamily::Unknown => Err(NormalizeError::InvalidValue {
                    family,
                    value: value.to_owned(),
                }),
                TypeFamily::Bytes | TypeFamily::Float => unreachable!(), // 不应该走到这个分支, 因为外层已经处理过！！走到直接 Panic
            }
        }
    }
}

// 动态 MySQL 行解码器使用的可空版本
// normalize_nullable_cell 负责处理一个 Cell
pub fn normalize_nullable_cell(
    family: TypeFamily,
    raw: Option<&[u8]>,
    config: &JudgeConfig,
) -> Result<Cell, NormalizeError> {
    raw.map_or(Ok(Cell::Null), |value| {
        normalize_cell(family, value, config)
    })
}

// 先对 Cell 进行规范化, 然后组装为 Row
pub fn normalize_row(cells: Vec<Cell>) -> Row {
    Row::new(cells)
}

// 对 Decimal 和 Integer 规范化
pub(crate) fn norm_decimal(raw: &str) -> Result<String, NormalizeError> {
    let value = raw.trim();
    if value.is_empty() {
        return Err(NormalizeError::InvalidValue {
            family: TypeFamily::Decimal,
            value: raw.to_owned(), // 原始输入
        });
    }

    // 分离 符号 和 数字
    let (sign, unsigned) = match value.as_bytes()[0] {
        b'+' => ("", &value[1..]),
        b'-' => ("-", &value[1..]),
        _ => ("", value),
    };
    let mut pieces = unsigned.split('.');
    let integer = pieces.next().unwrap_or_default();
    let fractional = pieces.next().unwrap_or_default();
    if pieces.next().is_some()
        || integer.is_empty()
        || !integer.bytes().all(|byte| byte.is_ascii_digit())
        || !fractional.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(NormalizeError::InvalidValue {
            family: TypeFamily::Decimal,
            value: raw.to_owned(),
        });
    }

    let integer = integer.trim_start_matches('0');
    let integer = if integer.is_empty() { "0" } else { integer }; // 本来就是 0 时, 去零后要返回一个 0
    let fractional = fractional.trim_end_matches('0');
    let magnitude = if fractional.is_empty() {
        integer.to_owned()
    } else {
        format!("{integer}.{fractional}")
    };

    if magnitude == "0" {
        Ok("0".to_owned())
    } else {
        Ok(format!("{sign}{magnitude}")) // 加回符号
    }
}

// 对 Date 规范化, 检查日期字符串是否长成 YYYY-MM-DD 的样子
fn norm_date(raw: &str) -> Result<String, NormalizeError> {
    let parts: Vec<_> = raw.split('-').collect();
    if parts.len() != 3
        || parts[0].len() != 4
        || parts[1].len() != 2
        || parts[2].len() != 2
        || !parts
            .iter()
            .all(|part| part.bytes().all(|byte| byte.is_ascii_digit()))
    {
        return Err(NormalizeError::InvalidValue {
            family: TypeFamily::Date,
            value: raw.to_owned(),
        });
    }
    Ok(raw.to_owned())
}

// 对 datetime 规范化
// 把日期时间文本统一成 YYYY-MM-DD HH:MM:SS.ffffff, 其中 ffffff 是固定六位的秒小数
fn norm_datetime(raw: &str) -> Result<String, NormalizeError> {
    let (date, time) = raw
        .split_once(' ')
        .ok_or_else(|| NormalizeError::InvalidValue {
            family: TypeFamily::DateTime,
            value: raw.to_owned(),
        })?;
    let date = norm_date(date)?;
    let mut time_parts = time.split(':');
    let hour = time_parts.next().unwrap_or_default();
    let minute = time_parts.next().unwrap_or_default();
    let seconds = time_parts.next().unwrap_or_default();
    if time_parts.next().is_some()
        || hour.len() != 2
        || minute.len() != 2
        || !hour.bytes().all(|byte| byte.is_ascii_digit())
        || !minute.bytes().all(|byte| byte.is_ascii_digit())
    {
        return Err(NormalizeError::InvalidValue {
            family: TypeFamily::DateTime,
            value: raw.to_owned(),
        });
    }
    let (second, fraction) = seconds.split_once('.').unwrap_or((seconds, ""));
    if second.len() != 2
        || !second.bytes().all(|byte| byte.is_ascii_digit())
        || !fraction.bytes().all(|byte| byte.is_ascii_digit())
        || fraction.len() > 6
    {
        return Err(NormalizeError::InvalidValue {
            family: TypeFamily::DateTime,
            value: raw.to_owned(),
        });
    }
    Ok(format!("{date} {hour}:{minute}:{second}.{:0<6}", fraction))
}

// 单元测试
#[cfg(test)]
mod tests {
    use super::*;

    // 判题器 使用默认配置
    fn config() -> JudgeConfig {
        JudgeConfig::default()
    }

    //  001.00 变成 1，-0.000 变成 0. 去掉多余的零，也不保留负零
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
    }

    // "abc" 和 "abc " 的结果不同, "abc" 和 "ABC" 的结果也不同, 规范化不应抹掉这些文本差异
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

    // None 得到 Ok(Cell::Null); Cell::Null 不等于文本 "NULL", 也不等于空字符串
    #[test]
    fn null_is_not_text_null_or_empty() {
        assert_eq!(
            normalize_nullable_cell(TypeFamily::Text, None, &config()),
            Ok(Cell::Null)
        );
        assert_ne!(Cell::Null, Cell::Text("NULL".to_owned()));
        assert_ne!(Cell::Null, Cell::Text(String::new()));
    }

    // 秒小数 .1 在右边补零成 .100000, 固定为六位, 仍然表示同一个时间
    #[test]
    fn datetime_is_padded_to_microseconds() {
        assert_eq!(
            normalize_cell(TypeFamily::DateTime, b"2026-01-01 08:00:00.1", &config()),
            Ok(Cell::DateTime("2026-01-01 08:00:00.100000".to_owned()))
        );
    }

    // 对 TypeFamily::Float 输入 1.5 时, 返回 Err(NormalizeError::UnsupportedFloat). 这个测试没有配置任何浮点策略
    #[test]
    fn float_is_rejected_without_an_explicit_policy() {
        assert_eq!(
            normalize_cell(TypeFamily::Float, b"1.5", &config()),
            Err(NormalizeError::UnsupportedFloat)
        );
    }

    // 即使 [0xff, 0x00, 0x80] 不是合法 UTF-8, 也应原样得到 Cell::Bytes, 因为二进制数据不需要按文本解释
    #[test]
    fn binary_values_are_not_required_to_be_utf8() {
        assert_eq!(
            normalize_cell(TypeFamily::Bytes, &[0xff, 0x00, 0x80], &config()),
            Ok(Cell::Bytes(vec![0xff, 0x00, 0x80]))
        );
    }
}
