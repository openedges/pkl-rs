//! Pkl ParserNodes constructors, distinct from schema tag resolution.
use super::*;
use crate::vm::primitives::string_parse;
fn foreign(class: &str, message: PklString) -> RuntimeError {
    parse_error(PklString::from(class).concat(&": ".into()).concat(&message))
}
fn int_error(digits: &[u16], negative: bool, radix: i64) -> RuntimeError {
    let sign = if negative { "-" } else { "" };
    let suffix = if radix == 10 {
        String::new()
    } else {
        format!(" under radix {radix}")
    };
    let message = PklString::from(format!("For input string: \"{sign}"))
        .concat(&PklString::from_utf16(digits.to_vec()))
        .concat(&format!("\"{suffix}").into());
    foreign("java.lang.NumberFormatException", message)
}
fn digit(u: u16, radix: i64) -> Option<i64> {
    let n = match u {
        0x30..=0x39 => i64::from(u - 0x30),
        0x41..=0x5a => i64::from(u - 0x41 + 10),
        0x61..=0x7a => i64::from(u - 0x61 + 10),
        0xff21..=0xff3a => i64::from(u - 0xff21 + 10),
        0xff41..=0xff5a => i64::from(u - 0xff41 + 10),
        _ => string_parse::decimal_digit(u)?,
    };
    (n < radix).then_some(n)
}
fn float_error(units: &[u16]) -> RuntimeError {
    // FloatingDecimal trims UTF-16 code units <= U+0020 before
    // choosing its empty-input or invalid-input diagnostic.
    let start = units.iter().position(|&u| u > 0x20).unwrap_or(units.len());
    let end = units
        .iter()
        .rposition(|&u| u > 0x20)
        .map_or(start, |i| i + 1);
    let message = if start == end {
        "empty String".into()
    } else {
        PklString::from("For input string: \"")
            .concat(&PklString::from_utf16(units[start..end].to_vec()))
            .concat(&"\"".into())
    };
    foreign("java.lang.NumberFormatException", message)
}
fn integer(value: &Text, mode: Mode) -> Result<Value, RuntimeError> {
    let filtered;
    let mut units = value.units();
    if units.contains(&0x5f) {
        filtered = units
            .iter()
            .copied()
            .filter(|u| *u != 0x5f)
            .collect::<Vec<_>>();
        units = &filtered;
    }
    let Some(first) = units.first() else {
        return Err(foreign(
            "java.lang.StringIndexOutOfBoundsException",
            "Index 0 out of bounds for length 0".into(),
        ));
    };
    let negative = *first == 0x2d;
    let mut offset = usize::from(negative || *first == 0x2b);
    if units.contains(&0x3a) {
        let mut value = 0i64;
        let mut digits = &units[offset..];
        while let Some(rest) = digits.strip_suffix(&[0x3a]) {
            digits = rest;
        }
        if digits.is_empty() {
            return Ok(Value::Int(0.into()));
        }
        for part in digits.split(|u| *u == 0x3a) {
            let part_text = PklString::from_utf16(part.to_vec());
            let segment = string_parse::integer(&part_text).ok_or_else(|| {
                foreign(
                    "java.lang.NumberFormatException",
                    PklString::from("For input string: \"")
                        .concat(&part_text)
                        .concat(&"\"".into()),
                )
            })?;
            let segment = if negative {
                segment.wrapping_neg()
            } else {
                segment
            };
            value = value
                .checked_mul(60)
                .and_then(|n| n.checked_add(segment))
                .ok_or_else(|| {
                    // VmSafeMath maps either checked multiply/add failure to
                    // VmExceptionBuilder.evalError("integerOverflow"). The
                    // constructor catches that RuntimeException and preserves
                    // its raw class/message in YamlEngineException's hint.
                    foreign(
                        "org.pkl.core.runtime.VmEvalException",
                        "integerOverflow".into(),
                    )
                })?;
        }
        return Ok(Value::Int(value.into()));
    }
    if offset >= units.len() {
        return Err(foreign(
            "java.lang.StringIndexOutOfBoundsException",
            format!("Index {offset} out of bounds for length {}", units.len()).into(),
        ));
    }
    let mut radix = 10i64;
    if units[offset] == 0x30 && units.len() > offset + 1 {
        match units[offset + 1] {
            0x62 => {
                radix = 2;
                offset += 2;
            }
            0x6f => {
                radix = 8;
                offset += 2;
            }
            0x78 => {
                radix = 16;
                offset += 2;
            }
            _ if mode != Mode::Yaml12 => {
                radix = 8;
                offset += 1;
            }
            _ => (),
        }
    }
    // Long.parseLong receives the sign with the digits, after the radix prefix.
    // Accumulate negatively so i64::MIN never needs a positive intermediate.
    let digits = &units[offset..];
    let invalid = || int_error(digits, negative, radix);
    let (negative, digits) = match digits {
        [0x2d, tail @ ..] if !negative => (true, tail),
        [0x2b, tail @ ..] if !negative => (false, tail),
        _ => (negative, digits),
    };
    if digits.is_empty() {
        return Err(invalid());
    }
    let mut result = 0i64;
    for &unit in digits {
        let n = digit(unit, radix).ok_or_else(invalid)?;
        result = result
            .checked_mul(radix)
            .and_then(|v| v.checked_sub(n))
            .ok_or_else(invalid)?;
    }
    if !negative {
        result = result.checked_neg().ok_or_else(invalid)?;
    }
    Ok(Value::Int(result.into()))
}
fn floating(value: &Text) -> Result<Value, RuntimeError> {
    let cleaned = PklString::from_utf16(
        value
            .units()
            .iter()
            .copied()
            .filter(|u| *u != 0x5f)
            .collect::<Vec<_>>(),
    );
    let special = match cleaned.as_str() {
        Some(".") => Some(0.0),
        Some(".nan" | ".NaN" | ".NAN") => Some(f64::NAN),
        Some(".inf" | ".Inf" | ".INF" | "+.inf" | "+.Inf" | "+.INF") => Some(f64::INFINITY),
        Some("-.inf" | "-.Inf" | "-.INF") => Some(f64::NEG_INFINITY),
        _ => None,
    };
    if let Some(v) = special {
        return Ok(Value::Float(v.into()));
    }
    let units = cleaned.encode_utf16().collect::<Vec<_>>();
    if units.contains(&0x3a) {
        let negative = units.first() == Some(&0x2d);
        let offset = usize::from(negative || units.first() == Some(&0x2b));
        let mut result = 0.0;
        let mut parts = units[offset..].split(|u| *u == 0x3a).collect::<Vec<_>>();
        while parts.last().is_some_and(|p| p.is_empty()) {
            parts.pop();
        }
        for part in parts {
            let segment = string_parse::float(&PklString::from_utf16(part.to_vec()))
                .ok_or_else(|| float_error(part))?;
            result = result * 60.0 + segment;
        }
        return Ok(Value::Float(
            (if negative { -result } else { result }).into(),
        ));
    }
    string_parse::float(&cleaned)
        .map(|v| Value::Float(v.into()))
        .ok_or_else(|| float_error(&units))
}
pub(super) fn construct(tag: &Text, value: &Text, mode: Mode) -> Result<Value, RuntimeError> {
    if tag.is_ascii("tag:yaml.org,2002:str") || tag.is_ascii("tag:yaml.org,2002:timestamp") {
        return Ok(Value::String(text(value)));
    }
    if tag.is_ascii("tag:yaml.org,2002:int") {
        return integer(value, mode);
    }
    if tag.is_ascii("tag:yaml.org,2002:bool") {
        return Ok(Value::Bool(
            [
                "true", "True", "TRUE", "on", "On", "ON", "y", "Y", "yes", "Yes", "YES",
            ]
            .iter()
            .any(|s| value.is_ascii(s)),
        ));
    }
    if tag.is_ascii("tag:yaml.org,2002:float") {
        return floating(value);
    }
    if tag.is_ascii("tag:yaml.org,2002:null") {
        return Ok(Value::Null);
    }
    if tag.is_ascii("tag:yaml.org,2002:binary") {
        let encoded = PklString::from_utf16(
            value
                .units()
                .iter()
                .copied()
                .filter(|u| !matches!(u, 0x09..=0x0d | 0x20))
                .collect::<Vec<_>>(),
        );
        return resources::decode_base64(&encoded)
            .map(|bytes| Value::Bytes(bytes.into()))
            .map_err(|m| foreign("java.lang.IllegalArgumentException", m.into()));
    }
    if tag.is_ascii("tag:yaml.org,2002:seq") {
        return Err(constructor_node_cast("ScalarNode", "SequenceNode"));
    }
    if tag.is_ascii("tag:yaml.org,2002:map") || tag.is_ascii("tag:yaml.org,2002:set") {
        return Err(constructor_node_cast("ScalarNode", "MappingNode"));
    }
    Err(constructor_node_cast("ScalarNode", "ScalarNode"))
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn constructors_preserve_schema_and_raw_scalar_distinctions() {
        assert_eq!(
            integer(&Text::from("012"), Mode::Compat).unwrap(),
            Value::Int(10.into())
        );
        assert_eq!(
            integer(&Text::from("012"), Mode::Yaml12).unwrap(),
            Value::Int(12.into())
        );
        assert_eq!(
            construct(
                &Text::from("tag:yaml.org,2002:bool"),
                &Text::from("unexpected"),
                Mode::Yaml12
            )
            .unwrap(),
            Value::Bool(false)
        );
        assert_eq!(
            construct(
                &Text::from("tag:yaml.org,2002:str"),
                &Text::from_units(vec![0xd800]),
                Mode::Yaml12
            )
            .unwrap(),
            Value::String(PklString::from_utf16(vec![0xd800]))
        );
        let error = integer(&Text::from("9223372036854775808"), Mode::Compat).unwrap_err();
        assert_eq!(
            error.hint,
            Some(
                "java.lang.NumberFormatException: For input string: \"9223372036854775808\"".into()
            )
        );
    }
}
