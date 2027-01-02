//! Understanding a query: what kind it is and which words to search for.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum QueryKind {
    /// An error message: exact words matter most.
    ErrorLine,
    /// A file path or a code name.
    Code,
    /// A question or a sentence: meaning matters most.
    Sentence,
    /// A few topic words.
    Words,
}

pub fn classify(q: &str) -> QueryKind {
    let lower = q.to_lowercase();
    let error_marks = [
        "error",
        "panic",
        "fail",
        "exception",
        "traceback",
        "mismatch",
        "undefined",
        "cannot",
        "expected",
        "locked",
        "denied",
        "not found",
        "timeout",
        "timed out",
        "refused",
    ];
    // "...returns an error" in a task or a code signature is not an error line
    let code_words = ["func ", "fn ", "def ", "function ", "class ", "->"].iter().any(|w| lower.contains(w));
    let n = q.split_whitespace().count();
    let turkish_diagnostic = ["hata:", "istisna:", "zaman aşımına uğradı"].iter().any(|m| lower.contains(m));
    let marked =
        (turkish_diagnostic || error_marks.iter().any(|m| lower.contains(m))) && (3..=14).contains(&n) && !code_words;
    // a place in code (file.go:12) is what error lines carry
    if !crate::testrun::parse::locations(q).is_empty() || marked {
        return QueryKind::ErrorLine;
    }
    let words = n;
    let codey = q.contains('/') || q.contains("::") || q.contains('#') || q.contains('_') || has_camel_case(q);
    if words <= 2 && codey {
        return QueryKind::Code;
    }
    if words >= 4 { QueryKind::Sentence } else { QueryKind::Words }
}

fn has_camel_case(s: &str) -> bool {
    s.split_whitespace().any(|w| {
        let mut chars = w.chars();
        chars.next().is_some() && w.chars().skip(1).any(|c| c.is_uppercase()) && w.chars().any(|c| c.is_lowercase())
    })
}

/// Words that carry no topic, in English and Turkish. (Without them what memory has
/// nothing on came back with notes that share an "is" or an "on": of 16 such
/// questions 2, and no more right ones of 155.)
const STOP_WORDS: &[&str] = &[
    "a", "an", "the", "and", "or", "of", "to", "in", "on", "at", "for", "with", "by", "from", "is", "are", "was",
    "were", "be", "been", "do", "does", "did", "how", "what", "which", "when", "where", "why", "who", "can", "could",
    "should", "would", "will", "we", "you", "it", "its", "this", "that", "these", "those", "our", "my", "your",
    "their", "there", "get", "has", "have", "had", "not", "no", "as", "if", "then", "than", "so", "about", "into",
    "after", "before", "any", "some", "all", "ve", "ile", "bir", "bu", "şu", "da", "de", "mi", "mı", "mu", "mü", "ne",
    "nasıl", "neden", "hangi", "hangisi", "için", "gibi", "daha", "çok", "en", "kaç", "nerede", "ya", "veya", "ama",
    "sonra", "önce", "içinde", "olan", "olarak",
];

/// The words to search for: the query's words that carry a topic, lower
/// case, code names also split into their parts (ErrRefundWindow -> err
/// refund window).
pub fn words(q: &str) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let mut add = |w: &str| {
        // Dotted capital I lowercases with a combining mark; SQLite and
        // the literal glossary use its ordinary lowercase spelling.
        let w = if w.contains('İ') { w.replace('İ', "i").to_lowercase() } else { w.to_lowercase() };
        if w.chars().count() >= 2 && !STOP_WORDS.contains(&w.as_str()) && !out.contains(&w) {
            out.push(w);
        }
    };
    for token in q.split(|c: char| !c.is_alphanumeric() && c != '_') {
        if token.is_empty() {
            continue;
        }
        add(token);
        let parts = split_code_name(token);
        if parts.len() > 1 {
            for p in &parts {
                add(p);
            }
        }
    }
    out
}

/// "ErrRefundWindow" -> [Err, Refund, Window]; "user_id" -> [user, id].
fn split_code_name(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    for part in s.split('_') {
        let mut cur = String::new();
        let mut chars = part.chars().peekable();
        let mut prev_lower = false;
        while let Some(c) = chars.next() {
            let next_lower = chars.peek().is_some_and(|n| n.is_lowercase());
            if c.is_uppercase() && !cur.is_empty() && (prev_lower || next_lower) {
                out.push(std::mem::take(&mut cur));
            }
            cur.push(c);
            prev_lower = c.is_lowercase();
        }
        if !cur.is_empty() {
            out.push(cur);
        }
    }
    out
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/search/query.rs"]
mod tests;
