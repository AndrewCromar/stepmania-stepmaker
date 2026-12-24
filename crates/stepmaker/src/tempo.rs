//! Finding the beat.

use crate::audio::RATE;
use crate::dsp::*;
use crate::{Settings, Speed};
use rayon::prelude::*;
use realfft::num_complex::Complex;
use std::f64::consts::TAU;

const HOP: usize = 256;
const WIN: usize = 1024;
/// Onset frames per second.
pub const FPS: f64 = RATE as f64 / HOP as f64;

/// How strongly something starts at each moment.
pub struct Onsets {
    pub all: Vec<f64>,
    /// Bass and kick drum only.
    pub low: Vec<f64>,
    pub loudness: Vec<f64>,
}

impl Onsets {
    pub fn new(x: &[f32]) -> Onsets {
        let n = (x.len() + WIN / 2) / HOP;
        let window = hann(WIN);
        let hz = RATE as f64 / WIN as f64;
        let mut edges = vec![0.0, 60.0, 120.0, 180.0, 250.0];
        edges.extend(geomspace(330.0, 16000.0, 28));
        let bands: Vec<(usize, usize)> = edges
            .windows(2)
            .map(|e| ((e[0] / hz).ceil() as usize, (e[1] / hz).ceil() as usize))
            .filter(|(a, b)| b > a)
            .collect();
        let n_low = bands.iter().filter(|(a, _)| (*a as f64) * hz < 180.0).count();

        let fft = Fft::new(WIN);
        let frames: Vec<(Vec<f64>, f64)> = (0..n)
            .into_par_iter()
            .map_init(
                || fft.clone(),
                |fft, i| {
                    let start = (i * HOP) as isize - (WIN / 2) as isize;
                    let mut power = 0.0;
                    for (j, w) in window.iter().enumerate() {
                        let s = usize::try_from(start + j as isize).ok().and_then(|p| x.get(p)).copied();
                        let v = s.unwrap_or(0.0) as f64 * w;
                        fft.input[j] = v;
                        power += v * v;
                    }
                    fft.run();
                    let level = |&(a, b): &(usize, usize)| {
                        fft.output[a..b].iter().map(|c| c.norm()).sum::<f64>() / (b - a) as f64
                    };
                    (bands.iter().map(level).collect(), (power / WIN as f64).sqrt())
                },
            )
            .collect();

        let all: Vec<f64> = frames.iter().flat_map(|f| f.0.iter().copied()).collect();
        let gain = 30.0 / (percentile(&all, 99.0) + 1e-9);
        let spec: Vec<Vec<f64>> = frames.iter().map(|f| f.0.iter().map(|v| (v * gain).ln_1p()).collect()).collect();
        let flux = |count: usize| -> Vec<f64> {
            let rise = (0..n)
                .map(|i| {
                    if i < 2 {
                        return 0.0;
                    }
                    (0..count).map(|b| (spec[i][b] - spec[i - 2][b]).max(0.0)).sum::<f64>() / count as f64
                })
                .collect::<Vec<_>>();
            let e = above_average(&rise, (FPS * 0.5) as usize | 1);
            let top = percentile(&e, 99.5) + 1e-9;
            e.iter().map(|v| v / top).collect()
        };
        Onsets { all: flux(bands.len()), low: flux(n_low), loudness: frames.iter().map(|f| f.1).collect() }
    }

    fn both(&self) -> Vec<f64> {
        self.all.iter().zip(&self.low).map(|(a, b)| a + b).collect()
    }
}

/// Peak of `env` within `tol` seconds of `time`.
pub fn sample(env: &[f64], time: f64, tol: f64) -> f64 {
    let (c, r) = (round(time * FPS), (tol * FPS) as isize);
    let last = env.len() as isize - 1;
    (c - r..=c + r).map(|i| env[i.clamp(0, last) as usize]).fold(f64::NEG_INFINITY, f64::max)
}

/// Strength of one frequency (in Hz) in `env`.
fn comb(env: &[f64], freq: f64) -> f64 {
    let turn = Complex::from_polar(1.0, -TAU * freq / FPS);
    let mut sum = Complex::new(0.0, 0.0);
    for (k, block) in env.chunks(1024).enumerate() {
        let mut spin = Complex::from_polar(1.0, -TAU * freq * (k * 1024) as f64 / FPS);
        for v in block {
            sum += spin * v;
            spin *= turn;
        }
    }
    sum.norm()
}

fn find_bpm(on: &Onsets) -> f64 {
    let mut mix: Vec<f64> = on.all.iter().zip(&on.low).map(|(a, b)| a + 0.7 * b).collect();
    let avg = mean(&mix);
    mix.iter_mut().for_each(|v| *v -= avg);
    let size = (mix.len() * 4).next_power_of_two();
    let mut fft = Fft::new(size);
    fft.input[..mix.len()].copy_from_slice(&mix);
    fft.run();
    let spectrum: Vec<f64> = fft.output.iter().map(|c| c.norm()).collect();
    let at = |f: f64| {
        let pos = f * size as f64 / FPS;
        let i = pos as usize;
        spectrum[i] + (spectrum[i + 1] - spectrum[i]) * pos.fract()
    };
    let (lo, hi) = (85.0, 215.0);
    let bpms: Vec<f64> = (0..((hi - lo) / 0.05_f64).ceil() as usize).map(|i| lo + i as f64 * 0.05).collect();
    let score: Vec<f64> = bpms
        .iter()
        .map(|bpm| {
            let f = bpm / 60.0;
            let s = at(f) + 0.6 * at(2.0 * f) + 0.4 * at(4.0 * f) + 0.3 * at(f / 2.0) + 0.3 * at(f / 4.0);
            s * (-0.5 * ((bpm / 132.0).log2() / 0.7).powi(2)).exp()
        })
        .collect();
    let mut best = bpms[argmax(&score)];
    if best > 180.0 {
        // Truly fast songs have a driving low end; otherwise it's half that.
        let avg = mean(&on.low);
        let low: Vec<f64> = on.low.iter().map(|v| v - avg).collect();
        if comb(&low, best / 30.0) < 2.5 * comb(&low, best / 120.0) {
            best /= 2.0;
        }
    }
    let fit = |bpm: f64| comb(&mix, bpm / 60.0) + 0.6 * comb(&mix, bpm / 30.0);
    let fine: Vec<f64> = (0..150).map(|i| best - 0.3 + i as f64 * 0.004).collect();
    let s: Vec<f64> = fine.par_iter().map(|b| fit(*b)).collect();
    let bpm = fine[argmax(&s)];
    // Most produced music has a whole-number tempo; take it when it fits as well.
    let near = bpm.round_ties_even();
    if (near - bpm).abs() < 0.15 && fit(near) > 0.985 * max(&s) { near } else { bpm }
}

/// Time in `[0, period)` at which beats fall.
fn find_phase(on: &Onsets, period: f64) -> f64 {
    const BINS: usize = 96;
    let fold = |env: &[f64]| {
        let (mut sum, mut count) = ([0.0; BINS], [0.0; BINS]);
        for (i, v) in env.iter().enumerate() {
            let b = ((i as f64 / FPS) % period / period * BINS as f64) as usize % BINS;
            sum[b] += v;
            count[b] += 1.0;
        }
        (0..BINS).map(move |b| sum[b] / f64::max(count[b], 1.0))
    };
    let prof: Vec<f64> = fold(&on.all).zip(fold(&on.low)).map(|(a, l)| a + 1.2 * l).collect();
    let wrap = |i: isize| prof[i.rem_euclid(BINS as isize) as usize];
    let smooth: Vec<f64> = (0..BINS as isize)
        .map(|i| wrap(i) + 0.5 * (wrap(i - 1) + wrap(i + 1)) + 0.25 * (wrap(i - 2) + wrap(i + 2)))
        .collect();
    let (c, floor) = (argmax(&smooth) as isize, median(&prof));
    let (mut total, mut weight) = (0.0, 0.0);
    for i in c - 3..=c + 3 {
        let w = (wrap(i) - floor).max(0.0) + 1e-9;
        total += (i as f64 + 0.5) * w;
        weight += w;
    }
    (total / weight / BINS as f64 * period).rem_euclid(period)
}

/// Maps beats to seconds.
#[derive(Clone, Debug)]
pub struct Grid {
    pub bpm: f64,
    /// When beat 0 would fall at a perfectly steady tempo.
    pub start: f64,
    /// Beats, and how many seconds each strays from the steady tempo.
    bends: Option<(Vec<f64>, Vec<f64>)>,
}

impl Grid {
    pub fn steady(bpm: f64, start: f64) -> Grid {
        Grid { bpm, start, bends: None }
    }

    /// A grid whose beats fall at exactly these times.
    pub(crate) fn following(times: &[f64]) -> Grid {
        let period = median(&times.windows(2).map(|w| w[1] - w[0]).collect::<Vec<_>>());
        let beats: Vec<f64> = (0..times.len()).map(|k| k as f64).collect();
        let bends = times.iter().zip(&beats).map(|(t, k)| t - (times[0] + k * period)).collect();
        Grid { bpm: 60.0 / period, start: times[0], bends: Some((beats, bends)) }
    }

    pub fn time(&self, beat: f64) -> f64 {
        let bend = self.bends.as_ref().map_or(0.0, |(b, d)| interp(beat, b, d));
        self.start + beat * 60.0 / self.bpm + bend
    }

    /// Make beat 0 the one that is now beat `by`.
    pub(crate) fn shift(&mut self, by: f64) {
        self.start += by * 60.0 / self.bpm;
        if let Some((beats, _)) = &mut self.bends {
            beats.iter_mut().for_each(|b| *b -= by);
        }
    }

    fn set_speed(&mut self, speed: Speed) {
        let factor = match speed {
            Speed::Half => 0.5,
            Speed::AsDetected => return,
            Speed::Double => 2.0,
        };
        self.bpm *= factor;
        if let Some((beats, _)) = &mut self.bends {
            beats.iter_mut().for_each(|b| *b *= factor);
        }
    }

    pub fn is_steady(&self) -> bool {
        self.bends.is_none()
    }

    /// Whole beats between the start and `seconds`.
    pub fn beats_until(&self, seconds: f64) -> usize {
        ((seconds - self.start) * self.bpm / 60.0).max(0.0) as usize
    }

    /// (beat, BPM) changes for the chart file.
    pub fn bpm_changes(&self, beats: usize) -> Vec<(f64, f64)> {
        if self.is_steady() {
            return vec![(0.0, self.bpm)];
        }
        (0..beats + 7).map(|b| (b as f64, 60.0 / (self.time(b as f64 + 1.0) - self.time(b as f64)))).collect()
    }

    fn beat_times(&self, n: usize) -> Vec<f64> {
        (0..n).map(|b| self.time(b as f64)).collect()
    }
}

/// How the tempo was worked out, for telling the user.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tempo {
    Steady,
    /// Slowly slides, so small BPM changes were added.
    Drifts,
    /// Really changes, so the beat was followed throughout.
    Changes,
}

/// Track how far beats slide from a constant grid.
fn measure_drift(mix: &[f64], bpm: f64, start: f64, duration: f64) -> (Vec<f64>, Vec<f64>) {
    let period = 60.0 / bpm;
    let offsets: Vec<f64> = (-9..10).map(|i| i as f64 / 64.0 * period).collect();
    let (mut beats, mut devs, mut slide) = (vec![], vec![], 0.0);
    let last = mix.len() as isize - 1;
    let total = ((duration - start) / period) as usize;
    for b in (0..total.saturating_sub(16)).step_by(8) {
        let s: Vec<f64> = offsets
            .iter()
            .map(|o| {
                (0..16)
                    .map(|k| {
                        let t = start + (b + k) as f64 * period + slide + o;
                        mix[round(t * FPS).clamp(0, last) as usize]
                    })
                    .sum::<f64>()
                    / 16.0
            })
            .collect();
        let s = smooth(&s, &[0.25, 0.5, 1.0, 0.5, 0.25]);
        if max(&s) > 1.6 * median(&s) + 0.05 {
            slide += offsets[argmax(&s)] * 0.9;
            beats.push(b as f64 + 8.0);
            devs.push(slide);
        }
    }
    (beats, devs)
}

/// A drifting grid, if the song has one.
fn find_drift(mix: &[f64], bpm: f64, start: f64, duration: f64) -> Option<Grid> {
    let (mut beats, mut devs) = measure_drift(mix, bpm, start, duration);
    let n = devs.len();
    if n <= 4 {
        return None;
    }
    // Extend the first and last trends so the song's ends stay in sync.
    let (head, tail) = ((devs[2] - devs[0]) / 2.0, (devs[n - 1] - devs[n - 3]) / 2.0);
    let (b0, d0, b1, d1) = (beats[0], devs[0], beats[n - 1], devs[n - 1]);
    beats.splice(0..0, [b0 - 16.0, b0 - 8.0]);
    devs.splice(0..0, [d0 - 2.0 * head, d0 - head]);
    beats.extend([b1 + 8.0, b1 + 16.0]);
    devs.extend([d1 + tail, d1 + 2.0 * tail]);
    let last = devs.len() - 1;
    let smooth: Vec<f64> =
        (0..=last).map(|i| (devs[i.saturating_sub(1)] + devs[i] + devs[(i + 1).min(last)]) / 3.0).collect();
    if percentile(&smooth, 95.0) - percentile(&smooth, 5.0) <= 0.030 {
        return None;
    }
    // Only believe the drift if following it really lands on more hits.
    let steady = Grid::steady(bpm, start);
    let bent = Grid { bends: Some((beats, smooth)), ..steady.clone() };
    let n = steady.beats_until(duration);
    let hits = |g: &Grid| mean(&g.beat_times(n).iter().map(|t| sample(mix, *t, 0.012)).collect::<Vec<_>>());
    (hits(&bent) >= 1.1 * hits(&steady)).then_some(bent)
}

/// Beat times for songs whose tempo really changes.
fn track_beats(mix: &[f64], bpm: f64) -> Vec<f64> {
    const STEPS: usize = 145;
    let n = mix.len();
    // Local tempo every second, as a smooth path that may jump at a cost.
    let tempos: Vec<f64> = (0..STEPS).map(|i| bpm * 2f64.powf(-0.6 + 1.2 * i as f64 / (STEPS - 1) as f64)).collect();
    let span = (8.0 * FPS) as usize;
    let every = FPS as usize;
    let window = hann(span);
    let rows: Vec<Vec<f64>> = (0..n)
        .step_by(every)
        .collect::<Vec<_>>()
        .par_iter()
        .map(|&c| {
            let mut seg: Vec<f64> = (0..span)
                .map(|j| (c + j).checked_sub(span / 2).and_then(|p| mix.get(p)).copied().unwrap_or(0.0))
                .collect();
            let avg = mean(&seg);
            seg.iter_mut().zip(&window).for_each(|(v, w)| *v = (*v - avg) * w);
            let fit: Vec<f64> = tempos
                .iter()
                .map(|t| comb(&seg, t / 60.0) + 0.6 * comb(&seg, t / 30.0) + 0.4 * comb(&seg, t / 15.0))
                .collect();
            let top = max(&fit) + 1e-9;
            fit.iter().zip(&tempos).map(|(v, t)| v / top * (-0.5 * ((t / bpm).log2() / 0.5).powi(2)).exp()).collect()
        })
        .collect();
    let path = best_path(&rows, |jump| (jump as f64 * 0.06).min(0.8));
    let seconds: Vec<f64> = (0..path.len()).map(|i| (i * every) as f64).collect();
    let frames: Vec<f64> = path.iter().map(|p| 60.0 / tempos[*p] * FPS).collect();
    let period: Vec<f64> = (0..n).map(|i| interp(i as f64, &seconds, &frames)).collect();

    // Best chain of beats at that tempo.
    let hit = smooth(mix, &[0.25, 0.5, 1.0, 0.5, 0.25]);
    let avg = mean(&hit);
    let spread = (hit.iter().map(|v| (v - avg).powi(2)).sum::<f64>() / n as f64).sqrt() + 1e-9;
    let mut score: Vec<f64> = hit.iter().map(|v| v / spread).collect();
    let mut prev = vec![usize::MAX; n];
    for i in (max(&period) * 1.5) as usize + 1..n {
        let p = period[i];
        let (mut best, mut from) = (f64::NEG_INFINITY, 0);
        for lag in (p * 0.7) as usize..=(p * 1.4) as usize {
            let v = score[i - lag] - 60.0 * (lag as f64 / p).log2().powi(2);
            if v > best {
                (best, from) = (v, i - lag);
            }
        }
        score[i] += best;
        prev[i] = from;
    }
    let tail = n - period[n - 1] as usize;
    let mut i = tail + argmax(&score[tail..]);
    let mut beats = vec![];
    while i != usize::MAX {
        beats.push(i as f64 / FPS);
        i = prev[i];
    }
    beats.reverse();
    // Iron out jitter with a short local line fit.
    (0..beats.len())
        .map(|i| {
            let (a, b) = (i.saturating_sub(3), (i + 4).min(beats.len()));
            let xs: Vec<f64> = (a..b).map(|k| k as f64 - i as f64).collect();
            let (mx, my) = (mean(&xs), mean(&beats[a..b]));
            let top: f64 = xs.iter().zip(&beats[a..b]).map(|(x, y)| (x - mx) * (y - my)).sum();
            let bottom: f64 = xs.iter().map(|x| (x - mx).powi(2)).sum();
            if bottom > 0.0 { my - top / bottom * mx } else { my }
        })
        .collect()
}

/// Highest-scoring path through `rows`, where changing index costs something.
pub fn best_path(rows: &[Vec<f64>], cost: impl Fn(usize) -> f64) -> Vec<usize> {
    let width = rows[0].len();
    let costs: Vec<f64> = (0..width).map(cost).collect();
    let mut acc = rows[0].clone();
    let mut back: Vec<Vec<u16>> = Vec::with_capacity(rows.len());
    for row in &rows[1..] {
        let mut from = vec![0u16; width];
        let next = (0..width)
            .map(|j| {
                let (mut best, mut at) = (f64::NEG_INFINITY, 0);
                for (i, a) in acc.iter().enumerate() {
                    let v = a - costs[i.abs_diff(j)];
                    if v > best {
                        (best, at) = (v, i);
                    }
                }
                from[j] = at as u16;
                best + row[j]
            })
            .collect();
        acc = next;
        back.push(from);
    }
    let mut path = vec![argmax(&acc)];
    for from in back.iter().rev() {
        path.push(from[path[path.len() - 1]] as usize);
    }
    path.reverse();
    path
}

/// Share of 16-beat stretches whose hits sit clearly on the beat.
pub fn on_beat(mix: &[f64], times: &[f64]) -> f64 {
    let frames: Vec<usize> = times
        .iter()
        .map(|t| round(t * FPS))
        .filter(|c| *c > 12 && *c < mix.len() as isize - 13)
        .map(|c| c as usize)
        .collect();
    let good: Vec<f64> = frames
        .as_chunks::<16>()
        .0
        .iter()
        .map(|c| {
            let prof: Vec<f64> = (0..25).map(|o| c.iter().map(|f| mix[f + o - 12]).sum::<f64>() / 16.0).collect();
            let centred = argmax(&prof).abs_diff(12) <= 3 && max(&prof) > 1.5 * median(&prof);
            centred as u8 as f64
        })
        .collect();
    mean(&good)
}

/// Energy of the twelve notes of the scale between consecutive times.
pub fn chroma(x: &[f32], when: &[f64]) -> Vec<[f64; 12]> {
    const SIZE: usize = 16384;
    let hz = RATE as f64 / SIZE as f64;
    let bins: Vec<(usize, usize)> = (0..SIZE / 2 + 1)
        .map(|i| (i, i as f64 * hz))
        .filter(|(_, f)| *f > 80.0 && *f < 2000.0)
        .map(|(i, f)| (i, round(12.0 * (f / 440.0).log2()).rem_euclid(12) as usize))
        .collect();
    let fft = Fft::new(SIZE);
    when.par_windows(2)
        .map_init(
            || fft.clone(),
            |fft, w| {
                let at = |t: f64| ((t * RATE as f64).max(0.0) as usize).min(x.len());
                let (a, b) = (at(w[0]), at(w[1]));
                let seg = &x[a.min(b)..b.min(a + SIZE)];
                let mut out = [0.0; 12];
                if seg.len() > 1 {
                    fft.input.fill(0.0);
                    for ((slot, s), w) in fft.input.iter_mut().zip(seg).zip(hann(seg.len())) {
                        *slot = *s as f64 * w;
                    }
                    fft.run();
                    for (i, note) in &bins {
                        out[*note] += fft.output[*i].norm();
                    }
                    let norm = out.iter().map(|v| v * v).sum::<f64>().sqrt() + 1e-9;
                    out.iter_mut().for_each(|v| *v /= norm);
                }
                out
            },
        )
        .collect()
}

/// Work out the beat grid, with any corrections from `settings`.
pub fn find_grid(x: &[f32], on: &Onsets, duration: f64, settings: &Settings) -> (Grid, Tempo) {
    let fixed = settings.bpm.is_some();
    let bpm = settings.bpm.unwrap_or_else(|| find_bpm(on));
    if let Some(start) = settings.first_beat {
        let mut grid = Grid::steady(bpm, start);
        grid.set_speed(settings.speed);
        return (grid, Tempo::Steady);
    }
    let mix = on.both();
    // Averaged over the whole song this is accurate to a few ms.
    let mut grid = Grid::steady(bpm, find_phase(on, 60.0 / bpm));
    let mut tempo = Tempo::Steady;
    if !fixed {
        if let Some(bent) = find_drift(&mix, bpm, grid.start, duration) {
            (grid, tempo) = (bent, Tempo::Drifts);
        }
        let now = on_beat(&mix, &grid.beat_times(grid.beats_until(duration)));
        if now < 0.85 {
            let found = track_beats(&mix, bpm);
            if found.len() > 32 && on_beat(&mix, &found) > now + 0.1 {
                grid = Grid::following(&found);
                tempo = Tempo::Changes;
            }
        }
    }
    if settings.speed == Speed::Half {
        // Keep whichever half of the beats has the stronger bass.
        let bass = |from: usize| {
            let times = (from..grid.beats_until(duration)).step_by(2).map(|b| grid.time(b as f64));
            mean(&times.map(|t| sample(&on.low, t, 0.022)).collect::<Vec<_>>())
        };
        if bass(1) > bass(0) {
            grid.shift(1.0);
        }
    }
    grid.set_speed(settings.speed);
    // Pick which beat of four starts the measure: chords change and the bass
    // hits there. (Overall loudness misleads: snares sit on beats 2 and 4.)
    let n = grid.beats_until(duration).saturating_sub(1);
    let when = grid.beat_times(n + 1);
    let notes = chroma(x, &when);
    let change: Vec<f64> = (0..n)
        .map(|i| if i == 0 { 0.0 } else { 1.0 - notes[i].iter().zip(&notes[i - 1]).map(|(a, b)| a * b).sum::<f64>() })
        .collect();
    let bass: Vec<f64> = when[..n].iter().map(|t| sample(&on.low, *t, 0.022)).collect();
    let every4 =
        |v: &[f64], i: usize| mean(&v.iter().skip(i).step_by(4).copied().collect::<Vec<_>>()) / (mean(v) + 1e-9);
    let score: Vec<f64> = (0..4).map(|i| every4(&change, i) + every4(&bass, i)).collect();
    grid.shift(argmax(&score) as f64);
    (grid, tempo)
}
