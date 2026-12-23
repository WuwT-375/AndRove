//! Format translator parameters without converting the whole Luau argument
//! table to JSON. Numeric indices and dictionary keys must stay distinct.
use super::*;
use mlua::{Error, Result, Table};

fn number(n: f64, spec: &str, locale: &str) -> Result<String> {
    match spec {
        "int" => Ok(format!("{:.0}", n.round())),
        "hex" => Ok(format!("{:x}", n.round() as i64)),
        "HEX" => Ok(format!("{:X}", n.round() as i64)),
        "fixed" | "num" => {
            let locale = locale.to_ascii_lowercase();
            let (decimal, group) = match locale.split('-').next().unwrap_or("") {
                _ if matches!(locale.as_str(), "es-mx" | "es-us" | "es-419") => ('.', ','),
                "fr" => (',', '\u{202f}'),
                "ru" | "pl" | "sv" | "fi" | "cs" | "hu" | "uk" | "nb" => (',', '\u{a0}'),
                "es" | "de" | "it" | "pt" | "tr" | "id" | "vi" | "da" | "nl" | "el" | "ro" => {
                    (',', '.')
                }
                _ => ('.', ','),
            };
            let fixed = format!("{:.2}", n.abs());
            let (digits, fraction) = fixed
                .split_once('.')
                .ok_or_else(|| Error::runtime("Invalid number"))?;
            let mut result = String::new();
            if n.is_sign_negative() {
                result.push('-');
            }
            for (i, digit) in digits.bytes().enumerate() {
                if spec == "num" && i > 0 && (digits.len() - i) % 3 == 0 {
                    result.push(group);
                }
                result.push(digit as char);
            }
            result.push(decimal);
            result.push_str(fraction);
            Ok(result)
        }
        "datetime" | "iso8601" | "shortdate" | "shorttime" | "shortdatetime" => {
            crate::rust_host::temporal::translation_time(n, spec, locale)
        }
        _ => Err(Error::runtime("Unknown translation format")),
    }
}

pub(super) fn fill(
    lua: &Lua,
    template: &str,
    args: Option<&Table>,
    locale: &str,
    mut translate: impl FnMut(&str) -> String,
) -> Result<String> {
    let mut out = String::with_capacity(template.len().min(65536));
    let mut rest = template;
    let mut numbered = None;
    while let Some(open) = rest.find('{') {
        let after = &rest[open + 1..];
        let Some(close) = after.find('}') else {
            break;
        };
        let token = &after[..close];
        let (name, spec) = token.split_once(':').unwrap_or((token, ""));
        let missing = || Error::runtime(format!("Missing or invalid translation parameter {name}"));
        let args = args.ok_or_else(missing)?;
        let index = name.parse::<usize>().ok();
        if numbered
            .replace(index.is_some())
            .is_some_and(|n| n != index.is_some())
        {
            return Err(missing());
        }
        let value: Value = match index {
            Some(i) if i > 0 && i <= args.raw_len() => args.raw_get(i)?,
            Some(_) => return Err(missing()),
            None => args.raw_get(name)?,
        };
        let text = match (spec, value) {
            ("translate", Value::String(s)) => translate(&s.to_str()?),
            ("translate", _) => return Err(missing()),
            ("", Value::Boolean(b)) => b.to_string(),
            ("", v) => lua
                .coerce_string(v)?
                .ok_or_else(missing)?
                .to_str()?
                .to_string(),
            (_, Value::Integer(i)) => number(i as f64, spec, locale)?,
            (_, Value::Number(n)) if n.is_finite() => number(n, spec, locale)?,
            _ => return Err(missing()),
        };
        if out.len() + open + text.len() > 1024 * 1024 {
            return Err(Error::runtime("Formatted translation too large"));
        }
        out.push_str(&rest[..open]);
        out.push_str(&text);
        rest = &after[close + 1..];
    }
    if out.len() + rest.len() > 1024 * 1024 {
        return Err(Error::runtime("Formatted translation too large"));
    }
    out.push_str(rest);
    Ok(out)
}
