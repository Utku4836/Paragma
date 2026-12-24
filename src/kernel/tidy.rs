//! The tidying expert: what in the notes could be kept better, each with the
//! command that does it. pg only says; the agent decides and does. No
//! limits of size: what is found is what the notes mean, by their vectors.
//!
//! - two notes that say nearly the same: read both, keep one;
//! - a note whose parts are about unrelated things: one note per topic;
//! - a folder holding one note: the note where its neighbours are.

/// A note as the expert sees it: its pieces (by heading) with their
/// meaning vectors.
#[derive(Clone, Debug)]
pub struct NoteFacts {
    pub id: String,
    /// Path in the project, without ".md".
    pub path: String,
    pub pieces: Vec<(String, Vec<f32>)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum Tidy {
    /// Two notes nearly the same.
    Same { a: String, b: String },
    /// A note about several unrelated topics: its headings.
    Topics { id: String, headings: Vec<String> },
    /// A folder with only this note in it.
    Alone { folder: String, id: String, path: String },
}

/// Two notes this close in meaning say nearly the same.
pub const SAME: f32 = 0.92;
/// A note's parts this far apart on average are about different things.
/// Measured: sections on unrelated things (a database, fonts, shipping)
/// 0.22; sections that are sides of one topic (a refund's window, amount and
/// method) 0.48 and above.
pub const APART: f32 = 0.30;
/// Parts needed before a note can be about several topics.
pub const PARTS: usize = 3;

impl Tidy {
    /// What to do, with the commands.
    pub fn text(&self) -> String {
        match self {
            Tidy::Same { a, b } => format!(
                "{a} and {b} are about the same thing: pg read {a}, pg read {b}; one note (pg rm the other), or titles that say how they differ"
            ),
            Tidy::Topics { id, headings } => format!(
                "{id} holds {} topics ({}): one note each, pg write <folder>/<topic> \"...\", then pg rm {id}",
                headings.len(),
                headings.join(", ")
            ),
            Tidy::Alone { folder, id, path } => {
                let parent = folder.rsplit_once('/').map(|(p, _)| format!("{p}/")).unwrap_or_default();
                let name = path.rsplit('/').next().unwrap_or(path);
                format!(
                    "{folder}/ holds one note ({id}): a folder is a topic, each of its subjects its own note there (pg write {folder}/<subject> \"...\"); not a topic: pg mv {path} {parent}{name}"
                )
            }
        }
    }
}

fn mean(vectors: &[&Vec<f32>]) -> Vec<f32> {
    let Some(first) = vectors.first() else { return Vec::new() };
    let mut m = vec![0.0f32; first.len()];
    for v in vectors {
        for (x, y) in m.iter_mut().zip(v.iter()) {
            *x += y;
        }
    }
    let norm = m.iter().map(|x| x * x).sum::<f32>().sqrt();
    if norm > 0.0 {
        m.iter_mut().for_each(|x| *x /= norm);
    }
    m
}

fn similarity(a: &[f32], b: &[f32]) -> f32 {
    if a.len() != b.len() || a.is_empty() {
        return 0.0;
    }
    crate::embed::similarity(a, b)
}

/// How alike a note's headed parts are, on average (None: fewer than
/// `PARTS`): low, they are about different things.
pub fn spread(pieces: &[(String, Vec<f32>)]) -> Option<f32> {
    if pieces.len() < PARTS {
        return None;
    }
    let parts: Vec<&(String, Vec<f32>)> = pieces.iter().filter(|p| !p.0.is_empty()).collect();
    if parts.len() < PARTS {
        return None;
    }
    let mut sum = 0.0;
    let mut pairs = 0;
    for i in 0..parts.len() {
        for j in i + 1..parts.len() {
            sum += similarity(&parts[i].1, &parts[j].1);
            pairs += 1;
        }
    }
    if pairs > 0 { Some(sum / pairs as f32) } else { None }
}

/// Compute the same upper triangle, but score several notes at once.
/// Each lane still accumulates its own f32 products in dimension order:
/// a horizontal SIMD reduction, fast-math or quantisation could move a
/// score across SAME. Only the current tile and its matches need storage.
fn matching(whole: &[Vec<f32>], mut emit: impl FnMut(usize, usize)) {
    const LANES: usize = 16;
    let Some(dim) = whole.iter().find(|v| !v.is_empty()).map(Vec::len) else { return };
    if whole.len() < LANES * 2 || whole.iter().any(|v| !v.is_empty() && v.len() != dim) {
        // Tiny inputs and non-uniform dimensions retain the scalar path.
        for (i, v) in whole.iter().enumerate() {
            for (j, other) in whole.iter().enumerate().skip(i + 1) {
                if similarity(v, other) >= SAME {
                    emit(i, j);
                }
            }
        }
        return;
    }
    let mut tile = vec![[0.0; LANES]; dim];
    let mut matches: [Vec<usize>; LANES] = std::array::from_fn(|_| Vec::new());
    for (block, notes) in whole.chunks(LANES).enumerate() {
        let start = block * LANES;
        for (lane, v) in notes.iter().enumerate() {
            for (d, column) in tile.iter_mut().enumerate() {
                column[lane] = v.get(d).copied().unwrap_or_default();
            }
        }
        for (j, other) in whole.iter().enumerate().skip(start + 1) {
            if other.is_empty() {
                continue;
            }
            let mut scores = [0.0f32; LANES];
            for (column, &y) in tile.iter().zip(other) {
                for k in 0..LANES {
                    scores[k] += column[k] * y;
                }
            }
            for k in 0..notes.len().min(j - start) {
                if scores[k] >= SAME {
                    matches[k].push(j);
                }
            }
        }
        // Preserve the original (i, j) order, including ties across tiles.
        for (lane, hits) in matches.iter_mut().enumerate() {
            for j in hits.drain(..) {
                emit(start + lane, j);
            }
        }
    }
}

pub fn tidy(notes: &[NoteFacts]) -> Vec<Tidy> {
    let mut out = Vec::new();
    // nearly the same: the whole of each note, compared
    let whole: Vec<Vec<f32>> = notes.iter().map(|n| mean(&n.pieces.iter().map(|p| &p.1).collect::<Vec<_>>())).collect();
    matching(&whole, |i, j| out.push(Tidy::Same { a: notes[i].id.clone(), b: notes[j].id.clone() }));
    // several topics: parts that are, on average, about different things
    for n in notes {
        if spread(&n.pieces).is_some_and(|s| s < APART) {
            let mut headings: Vec<String> = n.pieces.iter().filter(|p| !p.0.is_empty()).map(|p| p.0.clone()).collect();
            headings.dedup();
            out.push(Tidy::Topics { id: n.id.clone(), headings });
        }
    }
    // a folder with one note
    let mut folders: std::collections::BTreeMap<&str, Vec<&NoteFacts>> = std::collections::BTreeMap::new();
    for n in notes {
        if let Some((folder, _)) = n.path.rsplit_once('/') {
            folders.entry(folder).or_default().push(n);
        }
    }
    // a folder that holds folders is not alone
    let parents: std::collections::HashSet<&str> =
        folders.keys().filter_map(|f| f.rsplit_once('/').map(|(p, _)| p)).collect();
    for (folder, list) in &folders {
        // a project's skills folder is a place of its own: its categories
        // may hold one skill each
        let skills = folder.split('/').next().is_some_and(|top| top.ends_with("-skills"));
        if let [n] = list.as_slice()
            && !parents.contains(folder)
            && !skills
        {
            out.push(Tidy::Alone { folder: folder.to_string(), id: n.id.clone(), path: n.path.clone() });
        }
    }
    out
}

#[cfg(all(test, paragma_local))]
#[rustfmt::skip]
#[path = "../../unit/src/kernel/tidy.rs"]
mod tests;

#[cfg(test)]
mod pairing {
    use super::*;

    fn check(rows: &[Vec<f32>]) {
        let mut expected = Vec::new();
        for i in 0..rows.len() {
            for j in (i + 1)..rows.len() {
                if similarity(&rows[i], &rows[j]) >= SAME {
                    expected.push((i, j));
                }
            }
        }
        let mut got = Vec::new();
        matching(rows, |i, j| got.push((i, j)));
        assert_eq!(got, expected);
    }

    #[test]
    fn spread_averages_only_pairs_of_headed_parts() {
        let mut parts =
            vec![(String::new(), vec![9.0, 9.0]), ("First".into(), vec![1.0, 0.0]), ("Second".into(), vec![1.0, 0.0])];
        assert_eq!(spread(&parts), None);
        parts.push(("Third".into(), vec![0.0, 1.0]));
        assert_eq!(spread(&parts), Some(1.0 / 3.0));
    }

    #[test]
    fn tile_boundaries_and_mixed_dimensions_match_the_scalar_order() {
        for n in [0, 1, 15, 16, 17, 31, 32, 33, 47, 48, 63, 64, 65, 97] {
            let mut rows = Vec::new();
            for i in 0..n {
                let mut v = vec![0f32; 17];
                v[i % 9] = 1.0;
                if i % 7 == 0 {
                    v.clear();
                }
                rows.push(v);
            }
            check(&rows);
            rows.push(vec![1.0]);
            rows.push(vec![1.0]);
            check(&rows);
        }
        check(&vec![vec![]; 128]);
    }

    #[test]
    fn every_lane_respects_the_exact_threshold() {
        let mut rows = vec![vec![1., 0.]; 48];
        for x in [SAME.next_down(), SAME, SAME.next_up(), f32::NAN, -1.0] {
            rows.push(vec![x, (1.0 - x * x).sqrt()]);
        }
        check(&rows);
        let mut state = 8273u32;
        let random = || {
            state = state.wrapping_mul(1664525).wrapping_add(1013904223);
            (state as i32) as f32 / i32::MAX as f32
        };
        let mut rng = std::iter::repeat_with(random);
        let base: Vec<_> = rng.by_ref().take(256).collect();
        let notes: Vec<_> = (0..64)
            .map(|_| {
                let noisy: Vec<_> = base.iter().zip(&mut rng).map(|(&x, y)| x + y * 0.275).collect();
                mean(&[&noisy])
            })
            .collect();
        check(&notes);
    }
}
