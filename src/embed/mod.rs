//! Text to meaning vectors with the model pg ships (crates/embed). Its files,
//! built by tools/build-model, are compiled into the binary and read in
//! place: nothing is loaded or kept running, a question takes tens of
//! milliseconds. What is stored is computed in the background (store.rs).

pub mod store;

use paragma_embed::Model;
use std::sync::OnceLock;

static VOCAB: &[u8] = include_bytes!("../../model/vocab.fst");
static WEIGHTS: &[u8] = include_bytes!("../../model/weights.bin");
static META: &str = include_str!("../../model/meta.json");

/// Tokens of a stored text that are read: a long section's first half page.
const STORED: usize = 512;
/// Tokens of a question.
const ASKED: usize = 128;

fn model() -> &'static Model<'static> {
    static M: OnceLock<Model<'static>> = OnceLock::new();
    M.get_or_init(|| Model::new(VOCAB, WEIGHTS).expect("model files"))
}

/// Which model the vectors come from: part of every stored one's key.
fn fingerprint() -> &'static str {
    META.trim()
}

fn cores() -> usize {
    std::thread::available_parallelism().map_or(2, |n| n.get())
}

/// A question's vector, unit length (all zeros for an empty text). The last
/// one is kept: one command asks notes and code the same.
pub fn ask(text: &str) -> Vec<f32> {
    thread_local!(static LAST: std::cell::RefCell<(String, Vec<f32>)> = Default::default());
    if text.trim().is_empty() {
        return vec![0.0; paragma_embed::DIM];
    }
    LAST.with_borrow_mut(|last| {
        if last.0 != text {
            // words all in capitals are read as shouting, not as the word
            let said = match text.chars().any(char::is_lowercase) {
                true => text.to_string(),
                false => text.replace('İ', "i").to_lowercase(),
            };
            let ids = [model().ids(&said, ASKED)];
            *last = (text.to_string(), model().encode(&ids, cores().min(8)).pop().unwrap_or_default());
        }
        last.1.clone()
    })
}

/// The vectors of texts to store, on `threads` cores.
fn read(texts: &[&str], threads: usize) -> Vec<Vec<f32>> {
    let ids: Vec<Vec<u32>> = texts.iter().map(|t| model().ids(t, STORED)).collect();
    model().encode(&ids, threads)
}

/// Cosine similarity of two unit vectors.
pub fn similarity(a: &[f32], b: &[f32]) -> f32 {
    a.iter().zip(b).map(|(x, y)| x * y).sum()
}

/// Compare directly to a borrowed database blob. Preserve the original
/// f32 accumulation order, even when the blob is only partially present.
pub fn similarity_le(query: &[f32], bytes: &[u8]) -> f32 {
    query.iter().zip(bytes.as_chunks::<4>().0).map(|(x, chunk)| x * f32::from_le_bytes(*chunk)).sum()
}

/// The nearest rows without sorting every vector in the project.
pub fn top_rows(scored: &mut Vec<(i64, f32)>, limit: usize) {
    // Preserve SQLite rowid scan order on ties, including the cutoff.
    let cmp = |a: &(i64, f32), b: &(i64, f32)| b.1.total_cmp(&a.1).then_with(|| a.0.cmp(&b.0));
    if scored.len() > limit {
        scored.select_nth_unstable_by(limit, cmp);
        scored.truncate(limit);
    }
    scored.sort_unstable_by(cmp);
}

/// Vectors are stored as little-endian f32 bytes.
pub fn to_bytes(v: &[f32]) -> Vec<u8> {
    v.iter().flat_map(|f| f.to_le_bytes()).collect()
}

pub fn from_bytes(b: &[u8]) -> Vec<f32> {
    b.as_chunks::<4>().0.iter().map(|c| f32::from_le_bytes(*c)).collect()
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/embed/mod.rs"]
mod tests;

#[cfg(test)]
mod borrowed {
    use super::*;
    use proptest::prelude::*;

    proptest! {
        #[test]
        fn same_order_with_truncated_or_unequal_vectors(
            bytes in prop::collection::vec(any::<u8>(), 0..513),
            query in prop::collection::vec(-1.0_f32..1.0, 0..129),
        ) {
            let copied = similarity(&query, &from_bytes(&bytes));
            let borrowed = similarity_le(&query, &bytes);
            prop_assert!(copied.to_bits() == borrowed.to_bits() || (copied.is_nan() && borrowed.is_nan()));
        }
    }
}
