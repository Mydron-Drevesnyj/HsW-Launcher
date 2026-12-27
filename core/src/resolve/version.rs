// Fabric compares a variable number of numeric components (missing parts are
// zero). Build labels do not participate in precedence. An empty pre-release
// is meaningful, e.g. the lower bound ~26.4- used by Fabric API.
use super::Result;
use std::cmp::Ordering;
#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd)]
enum Part {
    Number(u64),
    Text(String),
}
#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd)]
enum Suffix {
    Pre(Vec<Part>),
    Final,
}
#[derive(Debug, Clone, Eq, PartialEq, Ord, PartialOrd)]
pub(super) struct Version(Vec<u32>, Suffix);

pub(super) fn parse(raw: &str) -> Result<Version> {
    let err = || format!("unsupported version: {raw}");
    let text = raw.split_once('+').map_or(raw, |p| p.0);
    let (num, pre) = text
        .split_once('-')
        .map_or((text, None), |(n, p)| (n, Some(p)));
    let mut parts = Vec::new();
    for s in num.split('.') {
        if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
            return Err(err());
        }
        parts.push(s.parse().map_err(|_| err())?);
    }
    while parts.last() == Some(&0) {
        parts.pop();
    }
    let suffix = match pre {
        None => Suffix::Final,
        Some("") => Suffix::Pre(vec![]),
        Some(p) => {
            let mut tokens = vec![];
            for t in p.split('.') {
                if t.is_empty() || !t.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-') {
                    return Err(err());
                }
                tokens.push(if t.bytes().all(|b| b.is_ascii_digit()) {
                    Part::Number(t.parse().map_err(|_| err())?)
                } else {
                    Part::Text(t.into())
                });
            }
            Suffix::Pre(tokens)
        }
    };
    Ok(Version(parts, suffix))
}
fn term(actual: &str, t: &str) -> Result<bool> {
    if matches!(t, "*" | "x" | "X") {
        return Ok(true);
    }
    let op = [">=", "<=", ">", "<", "=", "~", "^"]
        .into_iter()
        .find(|o| t.starts_with(o))
        .unwrap_or("");
    let wanted = &t[op.len()..];
    let err = || format!("unsupported Fabric constraint: {t}");
    let fields: Vec<_> = wanted.split('.').collect();
    if let Some(i) = fields.iter().position(|f| matches!(*f, "x" | "X" | "*")) {
        if !matches!(op, "" | "=")
            || !(1..=2).contains(&i)
            || fields[i..].iter().any(|f| !matches!(*f, "x" | "X" | "*"))
        {
            return Err(err());
        }
        let prefix = parse(&fields[..i].join("."))?;
        let v = parse(actual)?;
        return Ok((0..i)
            .all(|n| v.0.get(n).copied().unwrap_or(0) == prefix.0.get(n).copied().unwrap_or(0)));
    }
    if wanted.is_empty()
        || wanted.contains([
            '|', ',', '!', '*', '<', '>', '=', '~', '^', '[', ']', '(', ')',
        ])
    {
        return Err(err());
    }
    let (Ok(v), Ok(w)) = (parse(actual), parse(wanted)) else {
        if matches!(op, "" | "=")
            && wanted
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b".+-_".contains(&b))
        {
            return Ok(actual == wanted);
        }
        return Err(err());
    };
    let cmp = v.cmp(&w);
    Ok(match op {
        ">=" => v >= w,
        "<=" => v <= w,
        ">" => v > w,
        "<" => v < w,
        "~" | "^" => {
            v >= w
                && (0..if op == "~" { 2 } else { 1 })
                    .all(|i| v.0.get(i).copied().unwrap_or(0) == w.0.get(i).copied().unwrap_or(0))
        }
        _ => cmp == Ordering::Equal,
    })
}
pub(crate) fn matches(actual: &str, choices: &[String]) -> Result<bool> {
    if choices.is_empty() {
        return Err("empty Fabric alternatives".into());
    }
    let mut any = false;
    for choice in choices {
        if choice.trim().is_empty() {
            return Err("empty Fabric constraint".into());
        }
        let mut all = true;
        for t in choice.split_whitespace() {
            all &= term(actual, t)?;
        }
        any |= all;
    }
    Ok(any)
}
