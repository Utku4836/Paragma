//! Text to meaning vectors, on the CPU: the tokenizer and the forward pass
//! of the one model pg ships (a ModernBERT encoder of 13 layers and 384
//! dimensions, mean pooled). The weights are read in place from the bytes
//! given; one layer at a time is widened to f32, so a vector costs a few
//! megabytes of memory and nothing stays behind.

mod math;
mod net;
mod tokenize;

pub use net::{DIM, HEADS, INNER, LAYERS, VOCAB};

/// The model over its two files: `vocab`, an fst of every piece to its id,
/// and `weights`, as tools/build-model writes them.
pub struct Model<'a> {
    tokens: tokenize::Tokenizer<'a>,
    net: net::Net<'a>,
}

impl<'a> Model<'a> {
    /// None when the bytes are not this model's files.
    pub fn new(vocab: &'a [u8], weights: &'a [u8]) -> Option<Model<'a>> {
        Some(Model { tokens: tokenize::Tokenizer::new(vocab)?, net: net::Net::new(weights)? })
    }

    /// A text's token ids with the start and end marks, cut to `max`.
    pub fn ids(&self, text: &str, max: usize) -> Vec<u32> {
        self.tokens.ids(text, max)
    }

    /// One unit vector for each text, in order.
    pub fn encode(&self, texts: &[Vec<u32>], threads: usize) -> Vec<Vec<f32>> {
        self.net.encode(texts, threads)
    }
}
