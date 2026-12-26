//! Builds the model files pg embeds from the published model:
//!
//!   build-model <folder with config.json, tokenizer.json, model.safetensors> <out folder>
//!
//! - `vocab.fst`: every piece of the tokenizer to its id;
//! - `weights.bin`: the matrices as i8 with a scale for each row, the norms
//!   as f32, in the order crates/embed/src/net.rs reads them;
//! - `meta.json`: which model it is, part of every stored vector's origin.
//!
//! What it wrote is opened again and compared with reference vectors.

#![allow(clippy::disallowed_methods, reason = "builds model files; memory is not touched")]

use anyhow::{Context, Result, ensure};
use paragma_embed::{DIM, INNER, LAYERS, Model, VOCAB};
use safetensors::{Dtype, SafeTensors};
use std::path::Path;

fn main() -> Result<()> {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let [from, to] = args.as_slice() else { anyhow::bail!("usage: build-model <model folder> <out folder>") };
    let (from, to) = (Path::new(from), Path::new(to));
    std::fs::create_dir_all(to)?;
    check_config(from)?;

    let vocab = vocab(from)?;
    let weights = weights(from)?;
    let name = from.file_name().context("model folder name")?.to_string_lossy();
    check(&vocab, &weights)?;
    std::fs::write(to.join("vocab.fst"), &vocab)?;
    std::fs::write(to.join("weights.bin"), &weights)?;
    let meta = serde_json::json!({ "source": name, "dim": DIM, "values": "i8" });
    std::fs::write(to.join("meta.json"), format!("{meta}\n"))?;
    for old in ["scales.f32", "scores.f32", "table.bin"] {
        let _ = std::fs::remove_file(to.join(old)); // the model before 1.2.0
    }
    println!("{}: {} MB of weights, {} KB of vocabulary", name, weights.len() / 1_000_000, vocab.len() / 1000);
    Ok(())
}

/// The shape crates/embed was written for.
fn check_config(from: &Path) -> Result<()> {
    let config: serde_json::Value = serde_json::from_slice(&std::fs::read(from.join("config.json"))?)?;
    for (key, want) in [
        ("vocab_size", VOCAB),
        ("hidden_size", DIM),
        ("intermediate_size", INNER),
        ("num_hidden_layers", LAYERS),
        ("num_attention_heads", paragma_embed::HEADS),
        ("local_attention", 128),
        ("global_attn_every_n_layers", 3),
    ] {
        ensure!(config[key].as_u64() == Some(want as u64), "config.json: {key} is {}, not {want}", config[key]);
    }
    ensure!(config["model_type"] == "modernbert" && config["classifier_pooling"] == "mean", "another kind of model");
    Ok(())
}

fn vocab(from: &Path) -> Result<Vec<u8>> {
    let file: serde_json::Value = serde_json::from_slice(&std::fs::read(from.join("tokenizer.json"))?)?;
    let model = &file["model"];
    ensure!(model["type"] == "BPE" && model["byte_fallback"] == true, "another kind of tokenizer");
    let pieces = model["vocab"].as_object().context("tokenizer.json: vocab")?;
    let mut pieces: Vec<(&str, u64)> =
        pieces.iter().map(|(k, id)| Some((k.as_str(), id.as_u64()?))).collect::<Option<_>>().context("piece ids")?;
    pieces.sort_unstable();
    ensure!(pieces.len() == VOCAB, "{} pieces, not {VOCAB}", pieces.len());
    let mut out = fst::MapBuilder::memory();
    for (piece, id) in pieces {
        out.insert(piece, id)?;
    }
    Ok(out.into_inner()?)
}

fn weights(from: &Path) -> Result<Vec<u8>> {
    let file = std::fs::File::open(from.join("model.safetensors"))?;
    // SAFETY: the file was just downloaded and nothing else writes it
    let bytes = unsafe { memmap2::Mmap::map(&file)? };
    let tensors = SafeTensors::deserialize(&bytes)?;
    let read = |name: &str, shape: &[usize]| -> Result<Vec<f32>> {
        let t = tensors.tensor(name).with_context(|| name.to_string())?;
        ensure!(t.dtype() == Dtype::F32 && t.shape() == shape, "{name}: {:?} {:?}", t.dtype(), t.shape());
        Ok(t.data().as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect())
    };
    let mut out = Vec::new();
    let vector = |out: &mut Vec<u8>, name: &str| -> Result<()> {
        out.extend(read(name, &[DIM])?.iter().flat_map(|v| v.to_le_bytes()));
        Ok(())
    };
    let matrix = |out: &mut Vec<u8>, name: &str, rows: usize, width: usize| -> Result<()> {
        let values = read(name, &[rows, width])?;
        let mut small = Vec::with_capacity(values.len());
        for row in values.chunks_exact(width) {
            let top = row.iter().fold(0f32, |m, v| m.max(v.abs()));
            let scale = if top > 0.0 { top / 127.0 } else { 1.0 };
            out.extend(scale.to_le_bytes());
            small.extend(row.iter().map(|v| (v / scale).round() as i8 as u8));
        }
        out.extend(small);
        Ok(())
    };
    matrix(&mut out, "embeddings.tok_embeddings.weight", VOCAB, DIM)?;
    vector(&mut out, "embeddings.norm.weight")?;
    for i in 0..LAYERS {
        let name = |part: &str| format!("layers.{i}.{part}.weight");
        if i > 0 {
            vector(&mut out, &name("attn_norm"))?;
        }
        vector(&mut out, &name("mlp_norm"))?;
        matrix(&mut out, &name("attn.Wqkv"), 3 * DIM, DIM)?;
        matrix(&mut out, &name("attn.Wo"), DIM, DIM)?;
        matrix(&mut out, &name("mlp.Wi"), 2 * INNER, DIM)?;
        matrix(&mut out, &name("mlp.Wo"), DIM, INNER)?;
    }
    vector(&mut out, "final_norm.weight")?;
    Ok(out)
}

/// The similarities ONNX Runtime gives with the published model for the
/// example on its page (f32 weights).
fn check(vocab: &[u8], weights: &[u8]) -> Result<()> {
    let model = Model::new(vocab, weights).context("the files just built do not open")?;
    let texts = [
        "What are the characteristics of sushi?",
        "A warm noodle soup served in broth with sliced toppings.",
        "天ぷらは魚や野菜に衣をつけて揚げた料理です。",
        "Une fine crepe garnie de sucre, de beurre ou de fruits.",
        "A Japanese dish made with vinegared rice, often shaped with seafood, vegetables, or egg.",
    ];
    let ids: Vec<Vec<u32>> = texts.iter().map(|t| model.ids(t, 256)).collect();
    let vectors = model.encode(&ids, 2);
    for (i, want) in [(1, 0.2676f32), (2, 0.2880), (3, 0.3086), (4, 0.4451)] {
        let got: f32 = vectors[0].iter().zip(&vectors[i]).map(|(a, b)| a * b).sum();
        ensure!((got - want).abs() < 0.01, "example {i}: similarity {got:.4}, not {want}");
    }
    Ok(())
}
