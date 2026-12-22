//! The forward pass. Weights are widened to f32 a few rows at a time,
//! multiplied while they are in the cache, and forgotten. With many texts
//! every thread takes its own; for one text the threads share the weights
//! (a short text cut among them would leave each with too little to do) and
//! hand each other what they computed.

use crate::math::{View, add, gate, norm, product, softmax, widen};
use std::ops::Range;
use std::sync::{Barrier, RwLock, RwLockReadGuard};

pub const VOCAB: usize = 256_000;
pub const DIM: usize = 384;
pub const HEADS: usize = 6;
/// The feed-forward's width.
pub const INNER: usize = 1152;
pub const LAYERS: usize = 13;
const _: () = assert!(INNER.is_multiple_of(UNIT) && DIM.is_multiple_of(UNIT));
const HEAD: usize = DIM / HEADS;
/// Every third layer looks at the whole text, the others this far each way.
const NEAR: usize = 64;
const WHOLE_EVERY: usize = 3;
const THETA: f32 = 160_000.0;
/// Rows of weights widened at a time.
const ROWS: usize = 64;
/// Threads share a matrix in runs of this many rows: what the processor
/// multiplies at once.
const UNIT: usize = 16;

/// Rows of i8, each with its scale.
#[derive(Clone, Copy)]
struct Matrix<'a> {
    scales: &'a [u8],
    values: &'a [i8],
    width: usize,
}

impl Matrix<'_> {
    /// Some rows, and of them some columns, as f32.
    fn widen(&self, rows: Range<usize>, columns: Range<usize>, out: &mut Vec<f32>) {
        out.resize(rows.len() * columns.len(), 0.0);
        let scales = self.scales.as_chunks::<4>().0;
        for (row, out) in rows.zip(out.chunks_exact_mut(columns.len())) {
            let values = &self.values[row * self.width..][columns.clone()];
            widen(values, f32::from_le_bytes(scales[row]), out);
        }
    }

    /// x (rows of the matrix's width) through some rows of the matrix.
    fn multiply(&self, x: &[f32], rows: Range<usize>, out: &mut Vec<f32>, wide: &mut Vec<f32>) {
        let (n, all) = (x.len() / self.width, rows.len());
        out.resize(n * all, 0.0);
        for from in (0..all).step_by(ROWS) {
            let to = (from + ROWS).min(all);
            self.widen(rows.start + from..rows.start + to, 0..self.width, wide);
            let x = View { data: x, row: self.width, col: 1 };
            let w = View { data: wide, row: 1, col: self.width };
            product(n, self.width, to - from, 1.0, x, w, false, &mut out[from..], all);
        }
    }
}

struct Layer<'a> {
    /// None in the first layer: the embeddings were normed already.
    attention_norm: Option<Vec<f32>>,
    inner_norm: Vec<f32>,
    /// Queries, keys and values.
    qkv: Matrix<'a>,
    out: Matrix<'a>,
    /// The feed-forward: up to twice its width, and back.
    up: Matrix<'a>,
    down: Matrix<'a>,
}

pub struct Net<'a> {
    pieces: Matrix<'a>,
    first_norm: Vec<f32>,
    layers: Vec<Layer<'a>>,
    last_norm: Vec<f32>,
}

fn floats(bytes: &[u8]) -> Vec<f32> {
    bytes.as_chunks::<4>().0.iter().map(|b| f32::from_le_bytes(*b)).collect()
}

struct Reader<'a>(&'a [u8]);

impl<'a> Reader<'a> {
    fn take(&mut self, n: usize) -> Option<&'a [u8]> {
        let (a, b) = self.0.split_at_checked(n)?;
        self.0 = b;
        Some(a)
    }

    fn vector(&mut self) -> Option<Vec<f32>> {
        Some(floats(self.take(DIM * 4)?))
    }

    fn matrix(&mut self, rows: usize, width: usize) -> Option<Matrix<'a>> {
        let scales = self.take(rows * 4)?;
        let values = self.take(rows * width)?;
        // SAFETY: i8 has the size and alignment of u8, and every value
        let values = unsafe { std::slice::from_raw_parts(values.as_ptr().cast::<i8>(), values.len()) };
        Some(Matrix { scales, values, width })
    }
}

impl<'a> Net<'a> {
    pub fn new(bytes: &'a [u8]) -> Option<Net<'a>> {
        let mut r = Reader(bytes);
        let pieces = r.matrix(VOCAB, DIM)?;
        let first_norm = r.vector()?;
        let mut layers = Vec::with_capacity(LAYERS);
        for i in 0..LAYERS {
            layers.push(Layer {
                attention_norm: if i == 0 { None } else { Some(r.vector()?) },
                inner_norm: r.vector()?,
                qkv: r.matrix(3 * DIM, DIM)?,
                out: r.matrix(DIM, DIM)?,
                up: r.matrix(2 * INNER, DIM)?,
                down: r.matrix(DIM, INNER)?,
            });
        }
        let last_norm = r.vector()?;
        r.0.is_empty().then_some(Net { pieces, first_norm, layers, last_norm })
    }
}

/// Threads that work on the same texts, each on its share of every matrix.
struct Team {
    size: usize,
    barrier: Barrier,
    /// What each hands to the others, in turns: a slow reader of one turn
    /// is done before that turn's place is written again.
    hands: [Vec<RwLock<Vec<f32>>>; 2],
}

impl Team {
    fn new(size: usize) -> Team {
        let places = || (0..size).map(|_| RwLock::default()).collect();
        Team { size, barrier: Barrier::new(size), hands: [places(), places()] }
    }

    /// The share of `all` things that is thread `me`'s, cut at whole `unit`s.
    fn mine(&self, me: usize, all: usize, unit: usize) -> Range<usize> {
        let units = all / unit;
        units * me / self.size * unit..units * (me + 1) / self.size * unit
    }
}

/// One thread of a team.
struct Member<'t> {
    team: &'t Team,
    me: usize,
    turn: usize,
}

impl Member<'_> {
    fn mine(&self, all: usize, unit: usize) -> Range<usize> {
        self.team.mine(self.me, all, unit)
    }

    /// Hands `part` over and gives every part to `take`, with whose it is.
    fn exchange(&mut self, part: &mut Vec<f32>, mut take: impl FnMut(usize, &[f32])) {
        if self.team.size == 1 {
            return take(0, part);
        }
        let hands = &self.team.hands[self.turn % 2];
        std::mem::swap(part, &mut *hands[self.me].write().unwrap_or_else(std::sync::PoisonError::into_inner));
        self.team.barrier.wait();
        for (who, hand) in hands.iter().enumerate() {
            let part: RwLockReadGuard<Vec<f32>> = hand.read().unwrap_or_else(std::sync::PoisonError::into_inner);
            take(who, &part);
        }
        self.turn += 1;
    }

    /// The columns every thread computed, side by side: rows of `width`.
    fn gather(&mut self, part: &mut Vec<f32>, width: usize, unit: usize, out: &mut Vec<f32>) {
        let team = self.team;
        if team.size == 1 {
            return std::mem::swap(part, out);
        }
        self.exchange(part, |who, part| {
            let columns = team.mine(who, width, unit);
            if columns.is_empty() {
                return;
            }
            out.resize(part.len() / columns.len() * width, 0.0);
            for (to, from) in out.chunks_exact_mut(width).zip(part.chunks_exact(columns.len())) {
                to[columns.clone()].copy_from_slice(from);
            }
        });
    }
}

/// What a thread writes over and over.
#[derive(Default)]
struct Buffers {
    wide: Vec<f32>,
    normed: Vec<f32>,
    /// A thread's share of what `whole` holds complete.
    part: Vec<f32>,
    whole: Vec<f32>,
    up: Vec<f32>,
    gates: Vec<f32>,
    scores: Vec<f32>,
}

impl Net<'_> {
    pub fn encode(&self, texts: &[Vec<u32>], threads: usize) -> Vec<Vec<f32>> {
        let mut out = vec![vec![0f32; DIM]; texts.len()];
        let mut some: Vec<usize> = (0..texts.len()).filter(|i| !texts[*i].is_empty()).collect();
        let threads = threads.clamp(1, 64);
        let groups = if some.len() >= threads { threads } else { 1 };
        // the longest first, each to the group with the least to do
        some.sort_by_key(|i| std::cmp::Reverse(texts[*i].len()));
        let mut work: Vec<(usize, Vec<usize>)> = vec![(0, Vec::new()); groups];
        for text in some {
            if let Some(group) = work.iter_mut().min_by_key(|g| g.0) {
                group.0 += texts[text].len();
                group.1.push(text);
            }
        }
        let team = Team::new(threads / groups);
        std::thread::scope(|scope| {
            let jobs: Vec<_> = work
                .iter()
                .flat_map(|(_, group)| (0..team.size).map(move |me| (group, me)))
                .map(|(group, me)| {
                    let team = &team;
                    scope.spawn(move || self.run(texts, group, Member { team, me, turn: 0 }))
                })
                .collect();
            for (job, which) in jobs.into_iter().zip(0..) {
                let sums = job.join().unwrap_or_default();
                if which % team.size == 0 {
                    for (text, sum) in work[which / team.size].1.iter().zip(sums) {
                        out[*text] = sum;
                    }
                }
            }
        });
        for v in &mut out {
            let length = v.iter().map(|x| x * x).sum::<f32>().sqrt();
            if length > 0.0 {
                v.iter_mut().for_each(|x| *x /= length);
            }
        }
        out
    }

    /// One thread's work on a group of texts: the sum of each one's tokens.
    fn run(&self, texts: &[Vec<u32>], group: &[usize], mut member: Member) -> Vec<Vec<f32>> {
        // all the tokens one after another, and where each text starts
        let mut x = Vec::new();
        let mut starts = vec![0];
        let mut row = Vec::new();
        for text in group {
            for id in &texts[*text] {
                let id = (*id as usize).min(VOCAB - 1);
                self.pieces.widen(id..id + 1, 0..DIM, &mut row);
                x.extend_from_slice(&row);
            }
            starts.push(x.len() / DIM);
        }
        norm(&mut x, &self.first_norm);
        let longest = starts.windows(2).map(|at| at[1] - at[0]).max().unwrap_or(0);
        let turns = turns(longest);
        let mut b = Buffers::default();
        for (l, layer) in self.layers.iter().enumerate() {
            b.normed.clone_from(&x);
            if let Some(weight) = &layer.attention_norm {
                norm(&mut b.normed, weight);
            }
            layer.qkv.multiply(&b.normed, member.mine(3 * DIM, UNIT), &mut b.part, &mut b.wide);
            member.gather(&mut b.part, 3 * DIM, UNIT, &mut b.whole);
            // each head's place among the thread's own
            let heads = member.mine(HEADS, 1);
            b.part.clear();
            b.part.resize(x.len() / DIM * heads.len() * HEAD, 0.0);
            for at in starts.windows(2) {
                let qkv = &mut b.whole[at[0] * 3 * DIM..at[1] * 3 * DIM];
                turn(qkv, &turns);
                let seen = &mut b.part[at[0] * heads.len() * HEAD..at[1] * heads.len() * HEAD];
                attend(qkv, heads.clone(), l % WHOLE_EVERY == 0, seen, &mut b.scores);
            }
            member.gather(&mut b.part, DIM, HEAD, &mut b.whole);
            layer.out.multiply(&b.whole, member.mine(DIM, UNIT), &mut b.part, &mut b.wide);
            member.gather(&mut b.part, DIM, UNIT, &mut b.whole);
            add(&mut x, &b.whole);
            layer.feed_forward(&x, member.mine(INNER, UNIT), &mut b);
            member.exchange(&mut b.part, |_, part| add(&mut x, part));
        }
        norm(&mut x, &self.last_norm);
        let sum = |x: &[f32]| {
            let mut sum = vec![0f32; DIM];
            x.as_chunks::<DIM>().0.iter().for_each(|row| add(&mut sum, row));
            sum
        };
        starts.windows(2).map(|at| sum(&x[at[0] * DIM..at[1] * DIM])).collect()
    }
}

impl Layer<'_> {
    /// Into `part`: what some of the inner width adds, going up, gated and
    /// down again.
    fn feed_forward(&self, x: &[f32], inner: Range<usize>, b: &mut Buffers) {
        let n = x.len() / DIM;
        b.normed.clear();
        b.normed.extend_from_slice(x);
        norm(&mut b.normed, &self.inner_norm);
        b.part.clear();
        b.part.resize(n * DIM, 0.0);
        for from in inner.clone().step_by(ROWS) {
            let to = (from + ROWS).min(inner.end);
            let some = to - from;
            for (out, first) in [(&mut b.up, 0), (&mut b.gates, INNER)] {
                self.up.widen(first + from..first + to, 0..DIM, &mut b.wide);
                out.resize(n * some, 0.0);
                let x = View { data: &b.normed, row: DIM, col: 1 };
                product(n, DIM, some, 1.0, x, View { data: &b.wide, row: 1, col: DIM }, false, out, some);
            }
            gate(&mut b.up, &b.gates);
            self.down.widen(0..DIM, from..to, &mut b.wide);
            let gated = View { data: &b.up, row: some, col: 1 };
            product(n, some, DIM, 1.0, gated, View { data: &b.wide, row: 1, col: some }, true, &mut b.part, DIM);
        }
    }
}

/// What each token of one text takes from the others, for some heads.
fn attend(qkv: &[f32], heads: Range<usize>, whole: bool, seen: &mut [f32], scores: &mut Vec<f32>) {
    let n = qkv.len() / (3 * DIM);
    let width = heads.len() * HEAD;
    scores.resize(n * n, 0.0);
    let scale = 1.0 / (HEAD as f32).sqrt();
    for (place, head) in heads.enumerate() {
        let q = View { data: &qkv[head * HEAD..], row: 3 * DIM, col: 1 };
        let k = View { data: &qkv[DIM + head * HEAD..], row: 1, col: 3 * DIM };
        product(n, HEAD, n, scale, q, k, false, scores, n);
        for (at, row) in scores.chunks_exact_mut(n).enumerate() {
            let (from, to) = if whole { (0, n) } else { (at.saturating_sub(NEAR), (at + NEAR + 1).min(n)) };
            row[..from].fill(0.0);
            row[to..].fill(0.0);
            softmax(&mut row[from..to]);
        }
        let v = View { data: &qkv[2 * DIM + head * HEAD..], row: 3 * DIM, col: 1 };
        product(n, n, HEAD, 1.0, View { data: scores, row: n, col: 1 }, v, false, &mut seen[place * HEAD..], width);
    }
}

/// How far each position turns each pair of a head (cosine and sine).
fn turns(tokens: usize) -> Vec<(f32, f32)> {
    let half = HEAD / 2;
    (0..tokens)
        .flat_map(|at| (0..half).map(move |k| at as f32 / THETA.powf(k as f32 / half as f32)))
        .map(|angle| (angle.cos(), angle.sin()))
        .collect()
}

/// Turns queries and keys by where their token stands.
fn turn(qkv: &mut [f32], turns: &[(f32, f32)]) {
    let half = HEAD / 2;
    for (row, turns) in qkv.as_chunks_mut::<{ 3 * DIM }>().0.iter_mut().zip(turns.chunks_exact(half)) {
        for head in row[..2 * DIM].as_chunks_mut::<HEAD>().0 {
            let (a, b) = head.split_at_mut(half);
            for ((a, b), (cos, sin)) in a.iter_mut().zip(b).zip(turns) {
                (*a, *b) = (*a * cos - *b * sin, *b * cos + *a * sin);
            }
        }
    }
}
