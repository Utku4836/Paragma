//! The model's tokenizer: byte-pair encoding over a vocabulary where every
//! split of a piece is a merge and a lower id merges first, so the pieces
//! alone say how a word is cut. The same ids as the model's own tokenizer.

use std::collections::HashMap;

const START: u32 = 2;
const END: u32 = 1;
const UNKNOWN: u32 = 3;
/// How a space is written in the pieces; every word starts with one.
const SPACE: char = '\u{2581}';
/// Bytes of a word cut at once: a longer run without a space (a picture in
/// base64, a minified file) goes in parts.
const LONGEST: usize = 256;

pub struct Tokenizer<'a> {
    pieces: fst::Map<&'a [u8]>,
    /// The piece of each byte, for characters no piece has.
    bytes: [u32; 256],
}

/// Pieces found in the text before it is cut into words: line ends, tabs
/// and simple tags.
fn whole(text: &str) -> Option<&str> {
    let run = |c: u8, most: usize| text.bytes().take(most).take_while(|b| *b == c).count();
    match text.as_bytes().first()? {
        b'\n' => Some(&text[..run(b'\n', 31)]),
        b'\t' => Some(run(b'\t', 31)).filter(|n| *n > 1).map(|n| &text[..n]),
        b'<' => {
            let end = text.bytes().take(16).position(|b| b == b'>')?;
            let name = text[1..end].trim_start_matches('/');
            const TAGS: &[&str] = &[
                "table",
                "caption",
                "thead",
                "tbody",
                "tfoot",
                "tr",
                "th",
                "td",
                "h1",
                "h2",
                "h3",
                "h4",
                "h5",
                "h6",
                "blockquote",
                "strong",
                "em",
                "b",
                "i",
                "u",
                "s",
                "sub",
                "sup",
                "code",
            ];
            (end - 1 - name.len() < 2 && TAGS.contains(&name)).then(|| &text[..=end])
        }
        _ => None,
    }
}

impl<'a> Tokenizer<'a> {
    pub fn new(vocab: &'a [u8]) -> Option<Tokenizer<'a>> {
        let pieces = fst::Map::new(vocab).ok()?;
        let mut bytes = [UNKNOWN; 256];
        for (b, id) in bytes.iter_mut().enumerate() {
            if let Some(piece) = pieces.get(format!("<0x{b:02X}>")) {
                *id = piece as u32;
            }
        }
        Some(Tokenizer { pieces, bytes })
    }

    fn piece(&self, text: &str) -> Option<u32> {
        self.pieces.get(text).map(|id| id as u32)
    }

    pub fn ids(&self, text: &str, max: usize) -> Vec<u32> {
        let mut out = vec![START];
        let mut seen = HashMap::new();
        let mut from = 0;
        let mut at = 0;
        while at < text.len() && out.len() < max {
            // only these characters start a whole piece
            let Some(next) = text[at..].find(['\n', '\t', '<']) else { break };
            at += next;
            match whole(&text[at..]).and_then(|w| Some((w, self.piece(w)?))) {
                Some((w, id)) => {
                    self.words(&text[from..at], max, &mut seen, &mut out);
                    out.push(id);
                    at += w.len();
                    from = at;
                }
                None => at += 1,
            }
        }
        self.words(&text[from..], max, &mut seen, &mut out);
        out.truncate(max.saturating_sub(1).max(1));
        out.push(END);
        out
    }

    /// Text between whole pieces, word by word.
    fn words(&self, text: &str, max: usize, seen: &mut HashMap<String, Vec<u32>>, out: &mut Vec<u32>) {
        if text.is_empty() {
            return;
        }
        let mut words = text.split([' ', SPACE]);
        // a text that starts with a space has no empty word before it
        if text.starts_with([' ', SPACE]) {
            words.next();
        }
        for word in words {
            if out.len() >= max {
                return;
            }
            let word = format!("{SPACE}{word}");
            if let Some(ids) = seen.get(&word) {
                out.extend(ids);
                continue;
            }
            let ids = self.word(&word);
            out.extend(&ids);
            seen.insert(word, ids);
        }
    }

    fn word(&self, word: &str) -> Vec<u32> {
        let mut out = Vec::new();
        let mut rest = word;
        while !rest.is_empty() {
            let mut end = rest.len().min(LONGEST);
            while !rest.is_char_boundary(end) {
                end -= 1;
            }
            self.part(&rest[..end], &mut out);
            rest = &rest[end..];
        }
        out
    }

    fn part(&self, word: &str, out: &mut Vec<u32>) {
        struct Piece {
            start: usize,
            end: usize,
            /// None: a character the model has no piece for.
            id: Option<u32>,
            /// What it makes with the next one.
            joined: Option<u32>,
        }
        let mut pieces: Vec<Piece> = word
            .char_indices()
            .map(|(start, c)| {
                let end = start + c.len_utf8();
                Piece { start, end, id: self.piece(&word[start..end]), joined: None }
            })
            .collect();
        let join = |pieces: &[Piece], i: usize| -> Option<u32> {
            let (a, b) = (pieces.get(i)?, pieces.get(i + 1)?);
            a.id.and(b.id)?;
            self.piece(&word[a.start..b.end])
        };
        for i in 0..pieces.len() {
            pieces[i].joined = join(&pieces, i);
        }
        // the first of the lowest ids
        while let Some((id, i)) = pieces.iter().enumerate().filter_map(|(i, p)| Some((p.joined?, i))).min() {
            pieces[i].end = pieces[i + 1].end;
            pieces[i].id = Some(id);
            pieces.remove(i + 1);
            pieces[i].joined = join(&pieces, i);
            if i > 0 {
                pieces[i - 1].joined = join(&pieces, i - 1);
            }
        }
        for p in pieces {
            match p.id {
                Some(id) => out.push(id),
                None => out.extend(word.as_bytes()[p.start..p.end].iter().map(|b| self.bytes[usize::from(*b)])),
            }
        }
    }
}
