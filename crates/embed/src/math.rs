//! The sums that are not matrix products. Each is written once and compiled
//! twice on x86-64: for any processor, and for those with AVX and FMA.

/// Calls `$name` compiled for this processor.
macro_rules! fast {
    ($(#[$doc:meta])* pub fn $name:ident($($arg:ident: $t:ty),*) $body:block) => {
        $(#[$doc])*
        pub fn $name($($arg: $t),*) {
            #[inline(always)]
            fn any($($arg: $t),*) $body
            #[cfg(target_arch = "x86_64")]
            {
                #[target_feature(enable = "avx,fma")]
                fn wide($($arg: $t),*) {
                    any($($arg),*)
                }
                if std::arch::is_x86_feature_detected!("avx") && std::arch::is_x86_feature_detected!("fma") {
                    // SAFETY: both features were just found
                    return unsafe { wide($($arg),*) };
                }
            }
            any($($arg),*)
        }
    };
}

/// e to the x, within a few parts in ten million.
#[inline(always)]
fn exp(x: f32) -> f32 {
    let x = x.clamp(-87.0, 88.0);
    // to the nearest whole number, without a call
    const HALF_WAY: f32 = 12_582_912.0;
    let k = (x * std::f32::consts::LOG2_E + HALF_WAY) - HALF_WAY;
    let r = x - k * 0.693_359_4 + k * 2.121_944_4e-4;
    let p = 1.0
        + r * (1.0 + r * (0.5 + r * (0.166_666_67 + r * (0.041_666_66 + r * (0.008_333_33 + r * 0.001_388_888_9)))));
    f32::from_bits((((k as i32) + 127) << 23) as u32) * p
}

/// x times the normal distribution's share below x (GELU, with erf from
/// Abramowitz and Stegun 7.1.26).
#[inline(always)]
fn gelu(x: f32) -> f32 {
    let z = x.abs() * std::f32::consts::FRAC_1_SQRT_2;
    let t = 1.0 / (1.0 + 0.327_591_1 * z);
    let poly = (((1.061_405_4 * t - 1.453_152_1) * t + 1.421_413_8) * t - 0.284_496_74) * t + 0.254_829_6;
    let erf = 1.0 - poly * t * exp(-z * z);
    0.5 * x * (1.0 + erf.copysign(x))
}

fast! {
    /// A row of i8 back to f32.
    pub fn widen(row: &[i8], scale: f32, out: &mut [f32]) {
        for (x, q) in out.iter_mut().zip(row) {
            *x = f32::from(*q) * scale;
        }
    }
}

fast! {
    /// Layer norm without a bias, row by row.
    pub fn norm(x: &mut [f32], weight: &[f32]) {
        const LANES: usize = 8;
        let width = weight.len();
        for row in x.chunks_exact_mut(width) {
            let mut sum = [0f32; LANES];
            for part in row.as_chunks::<LANES>().0 {
                for (s, v) in sum.iter_mut().zip(part) {
                    *s += v;
                }
            }
            let mean = sum.iter().sum::<f32>() / width as f32;
            let mut square = [0f32; LANES];
            for part in row.as_chunks::<LANES>().0 {
                for (s, v) in square.iter_mut().zip(part) {
                    *s += (v - mean) * (v - mean);
                }
            }
            let scale = 1.0 / (square.iter().sum::<f32>() / width as f32 + 1e-5).sqrt();
            for (v, w) in row.iter_mut().zip(weight) {
                *v = (*v - mean) * scale * w;
            }
        }
    }
}

fast! {
    /// The gated half of the feed-forward: gelu(x) * gate, in place.
    pub fn gate(x: &mut [f32], gate: &[f32]) {
        for (x, g) in x.iter_mut().zip(gate) {
            *x = gelu(*x) * g;
        }
    }
}

fast! {
    /// The scores of one token over the others, made to sum to one.
    pub fn softmax(row: &mut [f32]) {
        let top = row.iter().copied().fold(f32::MIN, f32::max);
        for v in row.iter_mut() {
            *v = exp(*v - top);
        }
        let scale = 1.0 / row.iter().sum::<f32>();
        for v in row.iter_mut() {
            *v *= scale;
        }
    }
}

fast! {
    pub fn add(x: &mut [f32], y: &[f32]) {
        for (a, b) in x.iter_mut().zip(y) {
            *a += b;
        }
    }
}

/// A matrix in rows: the first value, how far apart rows and values are.
#[derive(Clone, Copy)]
pub struct View<'a> {
    pub data: &'a [f32],
    pub row: usize,
    pub col: usize,
}

impl View<'_> {
    fn holds(&self, rows: usize, cols: usize) -> bool {
        rows == 0 || cols == 0 || (rows - 1) * self.row + (cols - 1) * self.col < self.data.len()
    }
}

/// out = scale * a (n x k) * b (k x m), added to what is there when `more`;
/// `out` in rows `stride` apart.
#[allow(clippy::too_many_arguments)]
pub fn product(n: usize, k: usize, m: usize, scale: f32, a: View, b: View, more: bool, out: &mut [f32], stride: usize) {
    if n == 0 || k == 0 || m == 0 {
        return;
    }
    assert!(a.holds(n, k) && b.holds(k, m) && m <= stride && (n - 1) * stride + m <= out.len());
    // SAFETY: every index the product reads or writes was just checked, and
    // `out` is borrowed alone
    unsafe {
        matrixmultiply::sgemm(
            n,
            k,
            m,
            scale,
            a.data.as_ptr(),
            a.row as isize,
            a.col as isize,
            b.data.as_ptr(),
            b.row as isize,
            b.col as isize,
            if more { 1.0 } else { 0.0 },
            out.as_mut_ptr(),
            stride as isize,
            1,
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exp_and_gelu_are_close() {
        for i in -800..800 {
            let x = i as f32 / 10.0;
            assert!((exp(x) as f64 / (x as f64).exp() - 1.0).abs() < 1e-6, "exp({x})");
        }
        for (x, y) in [(0.0, 0.0), (1.0, 0.841_344_7), (-1.0, -0.158_655_25), (3.0, 2.995_950_2), (-6.0, 0.0)] {
            assert!((gelu(x) - y).abs() < 1e-6, "gelu({x}) = {}", gelu(x));
        }
    }

    #[test]
    fn a_product_out_of_bounds_is_refused() {
        let v = [0f32; 6];
        let view = View { data: &v, row: 3, col: 1 };
        let mut out = [0f32; 4];
        assert!(std::panic::catch_unwind(move || product(3, 3, 1, 1.0, view, view, false, &mut out, 1)).is_err());
    }
}
