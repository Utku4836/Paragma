//! A settings file changed where it changed: the user's order, spaces and
//! line ends around it stay as they wrote them.

use serde::Serialize;
use serde_json::Value;

/// A top-level entry: its name and where it stands in the text, up to the end
/// of its value.
struct Entry {
    key: String,
    start: usize,
    value: usize,
    end: usize,
}

/// `text` (an object, `before` when read) with the top-level values of
/// `after`.
pub fn apply(text: &str, before: &Value, after: &Value) -> String {
    let anew = || format!("{}\n", print(after, "  "));
    let Some(out) = edited(text, before, after) else { return anew() };
    // (never a file that says something else)
    match serde_json::from_str::<Value>(out.trim_start_matches('\u{feff}')) {
        Ok(v) if v == *after => out,
        _ => anew(),
    }
}

fn edited(text: &str, before: &Value, after: &Value) -> Option<String> {
    let (was, now) = (before.as_object()?, after.as_object()?);
    if now.is_empty() {
        return None;
    }
    let all = entries(text)?;
    let first = all.first()?;
    // as far in as the first entry stands on its line
    let indent: String = {
        let line = text[..first.start].rsplit('\n').next()?;
        if !text[..first.start].contains('\n') || !line.chars().all(char::is_whitespace) {
            return None; // all on one line: written anew
        }
        line.to_string()
    };
    let end_of_line = if text.contains("\r\n") { "\r\n" } else { "\n" };
    let value = |v: &Value| print(v, &indent).replace('\n', &format!("{end_of_line}{indent}"));
    let mut out = text.to_string();
    // new ones after the last, then the others from the end on, so that the
    // places found still hold
    let mut more = String::new();
    for (k, v) in now.iter().filter(|(k, _)| !was.contains_key(*k)) {
        more.push_str(&format!(",{end_of_line}{indent}{}: {}", serde_json::to_string(k).ok()?, value(v)));
    }
    out.insert_str(all.last()?.end, &more);
    for (i, e) in all.iter().enumerate().rev() {
        match now.get(&e.key) {
            Some(v) if was.get(&e.key) != Some(v) => out.replace_range(e.value..e.end, &value(v)),
            Some(_) => {}
            // with the comma that belongs to it
            None if i > 0 => out.replace_range(all[i - 1].end..e.end, ""),
            None => out.replace_range(e.start..all.get(1).map_or(e.end, |next| next.start), ""),
        }
    }
    Some(out)
}

fn print(v: &Value, indent: &str) -> String {
    let mut out = Vec::new();
    let form = serde_json::ser::PrettyFormatter::with_indent(indent.as_bytes());
    let done = v.serialize(&mut serde_json::Serializer::with_formatter(&mut out, form));
    match done {
        Ok(()) => String::from_utf8(out).unwrap_or_default(),
        Err(_) => v.to_string(),
    }
}

/// The top-level entries of a JSON object, in their order.
fn entries(text: &str) -> Option<Vec<Entry>> {
    let b = text.as_bytes();
    let blank = |mut i: usize| {
        while b.get(i).is_some_and(u8::is_ascii_whitespace) {
            i += 1;
        }
        i
    };
    // past the string that begins at i
    let string = |mut i: usize| {
        i += 1;
        while let Some(c) = b.get(i) {
            match c {
                b'\\' => i += 2,
                b'"' => return Some(i + 1),
                _ => i += 1,
            }
        }
        None
    };
    let mut i = blank(text.find('{')? + 1);
    let mut out = Vec::new();
    while *b.get(i)? == b'"' {
        let start = i;
        let after = string(i)?;
        let key: String = serde_json::from_str(&text[start..after]).ok()?;
        i = blank(after);
        if *b.get(i)? != b':' {
            return None;
        }
        let value = blank(i + 1);
        let (mut deep, mut end) = (0usize, value);
        i = value;
        loop {
            match *b.get(i)? {
                b'"' => {
                    i = string(i)?;
                    end = i;
                    continue;
                }
                b'{' | b'[' => deep += 1,
                b'}' | b']' if deep > 0 => deep -= 1,
                b'}' | b',' if deep == 0 => break,
                c if c.is_ascii_whitespace() => {
                    i += 1;
                    continue;
                }
                _ => {}
            }
            i += 1;
            end = i;
        }
        out.push(Entry { key, start, value, end });
        if b[i] == b'}' {
            break;
        }
        i = blank(i + 1);
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn only_what_changed_is_written_anew() {
        let text = "{\r\n    \"model\" : \"x\",\r\n    \"list\": [1,2,  3],\r\n\r\n    \"hooks\": {\"a\": [\"}\"]},\r\n    \"z\": {\"deep\": {\"b\":1}}\r\n}\r\n";
        let before: Value = serde_json::from_str(text).unwrap();
        let mut after = before.clone();
        after["hooks"] = json!({"a": ["}"], "Stop": []});
        let out = apply(text, &before, &after);
        assert_eq!(out.split("\"hooks\"").next(), text.split("\"hooks\"").next());
        assert!(
            out.ends_with("\"z\": {\"deep\": {\"b\":1}}\r\n}\r\n") && out.contains("\r\n        \"Stop\""),
            "{out}"
        );
        // and back: a new one, then taken out again
        let mut more = before.clone();
        more["paragma"] = json!({"on": true});
        let with = apply(text, &before, &more);
        assert!(with.starts_with(&text[..text.len() - 5]), "{with}");
        assert_eq!(apply(&with, &more, &before), text);
        for key in ["model", "list", "hooks", "z"] {
            let mut less = before.clone();
            less.as_object_mut().unwrap().shift_remove(key);
            let out = apply(text, &before, &less);
            assert_eq!(serde_json::from_str::<Value>(&out).unwrap(), less);
            assert!(out.contains("\r\n") && !out.contains(&format!("\"{key}\"")), "{out}");
        }
    }

    #[test]
    fn what_has_no_lines_of_its_own_is_written_whole() {
        for text in ["", "{}", "{\"a\":1}", " { } "] {
            let before: Value = serde_json::from_str(text).unwrap_or(json!({}));
            let mut after = before.clone();
            after["hooks"] = json!({"x": [1]});
            assert_eq!(serde_json::from_str::<Value>(&apply(text, &before, &after)).unwrap(), after, "{text}");
        }
    }
}
