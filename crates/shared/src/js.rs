//! [Claude] Small helpers that read JSON values the way the JavaScript of the TypeScript version read them, because
//! [Claude] voice Claude and Claude Code send loosely typed JSON, and the replies must stay the same.

use serde_json::Value;

/// [Claude] Returns `value` as text the way `String(value ?? '')` gives it in JavaScript: nothing for a missing value
/// [Claude] or null, the text itself for a string, and the JSON text for anything else.
pub fn text(value: Option<&Value>) -> String {
    match value {
        None | Some(Value::Null) => String::new(),
        Some(Value::String(s)) => s.clone(),
        Some(Value::Number(n)) => number_text(n),
        Some(Value::Bool(b)) => b.to_string(),
        Some(other) => other.to_string(),
    }
}

/// [Claude] Returns a number as JavaScript writes it: a whole number without a fraction.
pub fn number_text(n: &serde_json::Number) -> String {
    if let Some(f) = n.as_f64()
        && n.is_f64()
        && f.fract() == 0.0
        && f.abs() < 1e15
    {
        return format!("{}", f as i64);
    }
    n.to_string()
}

/// [Claude] Returns the string in `value`, or an empty string when it is not a string (`typeof v === 'string' ? v :
/// [Claude] ''`).
pub fn string_or_empty(value: Option<&Value>) -> &str {
    value.and_then(Value::as_str).unwrap_or("")
}

/// [Claude] Returns `s` with every run of whitespace replaced by one space, trimmed (`s.replace(/\s+/g, ' ').trim()`).
pub fn one_line(s: &str) -> String {
    s.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// [Claude] Returns `s` without any whitespace (`s.replace(/\s+/g, '')`).
pub fn without_whitespace(s: &str) -> String {
    s.chars().filter(|c| !c.is_whitespace()).collect()
}

/// [Claude] Returns the first `n` characters of `s` (`s.slice(0, n)`).
/// [Claude] JavaScript counts UTF-16 code units where this counts characters, which differs only for characters outside
/// [Claude] the Basic Multilingual Plane, such as emoji.
pub fn take_chars(s: &str, n: usize) -> String {
    s.chars().take(n).collect()
}

/// [Claude] Returns the last `n` characters of `s` (`s.slice(-n)`).
pub fn last_chars(s: &str, n: usize) -> String {
    let count = s.chars().count();
    s.chars().skip(count.saturating_sub(n)).collect()
}

/// [Claude] Returns the number of characters of `s`.
pub fn char_count(s: &str) -> usize {
    s.chars().count()
}
