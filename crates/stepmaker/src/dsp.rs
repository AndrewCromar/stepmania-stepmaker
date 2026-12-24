//! Small numeric helpers.

use realfft::{RealFftPlanner, RealToComplex, num_complex::Complex};
use std::sync::Arc;

/// Index of the largest value; the first one on ties.
pub fn argmax(v: &[f64]) -> usize {
    let mut best = 0;
    for (i, x) in v.iter().enumerate() {
        if *x > v[best] {
            best = i;
        }
    }
    best
}

pub fn max(v: &[f64]) -> f64 {
    v.iter().copied().fold(f64::NEG_INFINITY, f64::max)
}

pub fn mean(v: &[f64]) -> f64 {
    if v.is_empty() { 0.0 } else { v.iter().sum::<f64>() / v.len() as f64 }
}

/// Percentile with linear interpolation between neighbours.
pub fn percentile(v: &[f64], q: f64) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    let mut v = v.to_vec();
    let pos = q / 100.0 * (v.len() - 1) as f64;
    let (_, lo, rest) = v.select_nth_unstable_by(pos as usize, f64::total_cmp);
    let hi = rest.iter().copied().fold(f64::INFINITY, f64::min);
    if rest.is_empty() { *lo } else { *lo + (hi - *lo) * pos.fract() }
}

pub fn median(v: &[f64]) -> f64 {
    percentile(v, 50.0)
}

/// Centred convolution with a short odd-length symmetric kernel, zero outside.
pub fn smooth(v: &[f64], kernel: &[f64]) -> Vec<f64> {
    let half = kernel.len() / 2;
    (0..v.len())
        .map(|i| {
            kernel
                .iter()
                .enumerate()
                .filter_map(|(j, k)| (i + j).checked_sub(half).and_then(|p| v.get(p)).map(|x| x * k))
                .sum()
        })
        .collect()
}

/// Subtract the average over a window of `w` (odd) and keep what sticks out.
pub fn above_average(v: &[f64], w: usize) -> Vec<f64> {
    let mut sum = vec![0.0; v.len() + 1];
    for (i, x) in v.iter().enumerate() {
        sum[i + 1] = sum[i] + x;
    }
    let half = w / 2;
    v.iter()
        .enumerate()
        .map(|(i, x)| {
            let around = sum[(i + half + 1).min(v.len())] - sum[i.saturating_sub(half)];
            (x - around / w as f64).max(0.0)
        })
        .collect()
}

/// Linear interpolation through points sorted by `xs`, flat beyond the ends.
pub fn interp(x: f64, xs: &[f64], ys: &[f64]) -> f64 {
    let i = xs.partition_point(|p| *p <= x);
    if i == 0 {
        ys[0]
    } else if i == xs.len() {
        ys[i - 1]
    } else {
        ys[i - 1] + (ys[i] - ys[i - 1]) * (x - xs[i - 1]) / (xs[i] - xs[i - 1])
    }
}

pub fn hann(n: usize) -> Vec<f64> {
    let step = std::f64::consts::TAU / (n.max(2) - 1) as f64;
    (0..n).map(|i| 0.5 - 0.5 * (step * i as f64).cos()).collect()
}

/// Spaced evenly on a log scale, both ends included.
pub fn geomspace(a: f64, b: f64, n: usize) -> Vec<f64> {
    (0..n).map(|i| a * (b / a).powf(i as f64 / (n - 1) as f64)).collect()
}

/// A forward real FFT of fixed size with its buffers. Clone one per thread.
#[derive(Clone)]
pub struct Fft {
    plan: Arc<dyn RealToComplex<f64>>,
    pub input: Vec<f64>,
    pub output: Vec<Complex<f64>>,
    scratch: Vec<Complex<f64>>,
}

impl Fft {
    pub fn new(size: usize) -> Self {
        let plan = RealFftPlanner::new().plan_fft_forward(size);
        Fft { input: plan.make_input_vec(), output: plan.make_output_vec(), scratch: plan.make_scratch_vec(), plan }
    }

    /// Transform `input`, which is overwritten, into `output`.
    pub fn run(&mut self) {
        self.plan
            .process_with_scratch(&mut self.input, &mut self.output, &mut self.scratch)
            .expect("buffers were made by the plan");
    }
}

/// Nearest whole number; halves go to the even one.
pub fn round(x: f64) -> isize {
    x.round_ties_even() as isize
}
