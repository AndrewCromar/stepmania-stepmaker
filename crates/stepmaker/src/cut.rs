//! Making long songs shorter without it sounding like a mistake.

use crate::audio::Audio;
use crate::charts::Outline;
use crate::dsp::{argmax, mean};
use crate::tempo::Grid;

/// Songs up to this many seconds are left as they are.
pub const LONG: f64 = 150.0;
const TARGET: f64 = 120.0;
const RANGE: std::ops::RangeInclusive<f64> = 95.0..=140.0;

/// How a song was shortened. Times are in seconds.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Cut {
    /// Skips from one moment to a later one that continues the same way.
    Skip { from: f64, to: f64 },
    /// Fades out and stops.
    Fade { from: f64, to: f64 },
}

/// Work out the best way to shorten a song, and the beats that remain.
pub(crate) fn plan(outline: &Outline, grid: &Grid, duration: f64) -> Option<(Cut, Grid)> {
    let measures = outline.beats() / 4;
    if duration <= LONG || measures < 24 {
        return None;
    }
    let time = |m: usize| grid.time(4.0 * m as f64);
    let alike = |a: usize, b: usize| outline.alike(a, b);
    // The loudest eight measures that are left, so a cut doesn't lose the best part.
    let peak = |parts: [std::ops::Range<usize>; 2]| {
        let windows = parts.into_iter().flat_map(|p| outline.energy[p].windows(8).map(mean).collect::<Vec<_>>());
        windows.fold(0.0, f64::max)
    };
    let whole = peak([0..measures, 0..0]);

    let mut best: Option<(f64, usize, usize)> = None;
    for p in 8..measures.saturating_sub(12) {
        // Songs move in fours, so skip whole groups of four measures.
        for m in (p + 4..measures - 4).step_by(4) {
            let left = duration - (time(m) - time(p));
            if !RANGE.contains(&left) {
                continue;
            }
            // Either what comes next is what we'd have heard anyway,
            // or what we just heard is what usually leads there.
            let next = mean(&(0..4).map(|i| alike(p + i, m + i)).collect::<Vec<_>>());
            let before = mean(&(1..5).map(|i| alike(p - i, m - i)).collect::<Vec<_>>());
            let same = next.max(before);
            if same < 0.5 {
                continue;
            }
            let lost = whole - peak([0..p, m..measures]);
            let score = same - 0.3 * (left - TARGET).abs() / 25.0 - 1.5 * lost;
            if best.is_none_or(|b| score > b.0) {
                best = Some((score, p, m));
            }
        }
    }
    if let Some((_, p, m)) = best {
        // Whole measures are removed, so the rest stays on the beat.
        let (from, to) = (time(p), time(m));
        let times: Vec<f64> = (0..4 * p)
            .map(|b| grid.time(b as f64))
            .chain((4 * m..outline.beats() + 8).map(|b| grid.time(b as f64) - (to - from)))
            .collect();
        let grid = if grid.is_steady() { grid.clone() } else { Grid::following(&times) };
        return Some((Cut::Skip { from, to }, grid));
    }

    // No good match: stop where one section gives way to the next.
    let ends: Vec<usize> = (12..measures - 4).filter(|m| RANGE.contains(&time(m + 1))).collect();
    let change: Vec<f64> = ends
        .iter()
        .map(|&m| {
            let across = mean(&(0..4).flat_map(|i| (1..5).map(move |j| alike(m + i, m - j))).collect::<Vec<_>>());
            let quieter = mean(&outline.energy[m - 4..m]) - mean(&outline.energy[m..m + 4]);
            quieter - across - 0.3 * (time(m) - TARGET).abs() / 25.0
        })
        .collect();
    let end = *ends.get(argmax(&change))?;
    let measure = time(end + 1) - time(end);
    Some((Cut::Fade { from: time(end) - measure.min(3.0), to: time(end) + measure.min(3.0) }, grid.clone()))
}

impl Cut {
    pub fn apply(&self, audio: &Audio) -> Audio {
        Audio {
            rate: audio.rate,
            left: self.shorten(&audio.left, audio.rate),
            right: self.shorten(&audio.right, audio.rate),
        }
    }

    fn shorten(&self, x: &[f32], rate: u32) -> Vec<f32> {
        let at = |t: f64| ((t.max(0.0) * rate as f64).round() as usize).min(x.len());
        match *self {
            Cut::Skip { from, to } => {
                // Blend over 20 ms, just before the beat so that its hit comes through whole.
                let blend = (0.02 * rate as f64) as usize;
                let (a, b) = (at(from - 0.005), at(to - 0.005));
                let blend = blend.min(a).min(b);
                let mut out = x[..a].to_vec();
                for i in 0..blend {
                    let mix = (i as f32 + 0.5) / blend as f32;
                    let slot = &mut out[a - blend + i];
                    *slot = *slot * (1.0 - mix) + x[b - blend + i] * mix;
                }
                out.extend(&x[b..]);
                out
            }
            Cut::Fade { from, to } => {
                let (a, b) = (at(from), at(to));
                let mut out = x[..b].to_vec();
                for (i, s) in out[a..].iter_mut().enumerate() {
                    let left = 1.0 - i as f32 / (b - a) as f32;
                    *s *= left * left;
                }
                out
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_the_right_samples() {
        let ramp: Vec<f32> = (0..10_000).map(|i| i as f32).collect();
        let audio = Audio { rate: 1000, left: ramp.clone(), right: ramp };
        let skip = Cut::Skip { from: 2.0, to: 6.0 }.apply(&audio);
        assert_eq!(
            (skip.left.len(), skip.left[1900], skip.left[1995], skip.left[5999]),
            (6000, 1900.0, 5995.0, 9999.0)
        );
        let fade = Cut::Fade { from: 3.0, to: 5.0 }.apply(&audio);
        assert_eq!((fade.right.len(), fade.right[2999]), (5000, 2999.0));
        assert!(fade.right[4999] < 0.01 && fade.right[4000] == 1000.0);
        // Times outside the song don't crash.
        Cut::Skip { from: 0.0, to: 99.0 }.apply(&audio);
    }
}
