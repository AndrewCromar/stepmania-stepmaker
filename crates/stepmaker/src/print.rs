//! Recognising a song from somebody else's file of it, and lining the two up.
//!
//! A [`Print`] says for every moment which pitches got louder than their
//! neighbours, and nothing else. That's enough to tell recordings apart, even
//! after they were squeezed in different ways, but not to hear anything. It's
//! the idea from Haitsma and Kalker, "A Highly Robust Audio Fingerprinting
//! System" (2002).

use crate::audio::Audio;
use crate::dsp::{Fft, hann};
use anyhow::{Context, Result, ensure};
use rayon::prelude::*;

/// Enough for the pitches it listens to.
const RATE: u32 = 5512;
const WINDOW: usize = 2048;
/// Samples between moments in a print.
const HOP: usize = 64;
/// Moments are this many times closer together in the song being lined up.
const FINE: usize = 4;
const BITS: usize = 16;
const LOWEST: f64 = 200.0;
const HIGHEST: f64 = 2200.0;
/// Moments that are looked for together, about 6 seconds.
const BLOCK: usize = 512;
/// Blocks that disagree on more than this aren't worth a look.
const LIKELY: f64 = 0.33;
/// Different songs disagree on a third to a half of everything, and another
/// file of the same recording on less than a tenth.
const SAME: f64 = 0.2;
/// How much better another place has to fit to be worth jumping to, in bits.
const JUMP: u32 = 500;
/// A file that jumps around must fit better, and not jump more than once in this
/// many seconds. Otherwise it's a faster or slower version followed in steps.
const SAME_WITH_JUMPS: f64 = 0.15;
const APART: f64 = 20.0;
/// Seconds of fading when the music goes on after the song has ended.
const FADE: f64 = 4.0;

/// What a song sounds like, without its sound.
#[derive(Clone, Debug, PartialEq)]
pub struct Print {
    pub seconds: f64,
    moments: Vec<u16>,
}

/// From `start` seconds on, the song is what the other file has `skip` seconds later.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Piece {
    pub start: f64,
    pub skip: f64,
}

/// Where a song is in somebody's file.
#[derive(Clone, Debug, PartialEq)]
pub struct Fit {
    seconds: f64,
    pub pieces: Vec<Piece>,
    /// How much of it disagrees: near 0 for the same recording, 0.5 for another song.
    pub off: f64,
}

/// Which of the pitches got louder than their neighbour, every `hop` samples.
fn listen(audio: &Audio, hop: usize) -> Vec<u16> {
    let audio = audio.resampled(RATE);
    // Moments are the middle of what's heard, so the first is at the very start.
    let mut x = vec![0.0; WINDOW / 2];
    x.extend(audio.mono());
    x.resize(x.len() + WINDOW / 2, 0.0);
    let shape = hann(WINDOW);
    let edge = |i: usize| {
        let pitch = LOWEST * (HIGHEST / LOWEST).powf(i as f64 / (BITS + 1) as f64);
        (pitch * WINDOW as f64 / RATE as f64).round() as usize
    };
    let edges: Vec<usize> = (0..BITS + 2).map(edge).collect();
    let count = (x.len() - WINDOW) / hop + 1;
    let loudness = |i: usize, fft: &mut Fft| -> [f64; BITS + 1] {
        for ((to, from), shape) in fft.input.iter_mut().zip(&x[i * hop..]).zip(&shape) {
            *to = *from as f64 * shape;
        }
        fft.run();
        std::array::from_fn(|b| fft.output[edges[b]..edges[b + 1]].iter().map(|c| c.norm_sqr()).sum())
    };
    let bands: Vec<[f64; BITS + 1]> =
        (0..count).into_par_iter().map_init(|| Fft::new(WINDOW), |fft, i| loudness(i, fft)).collect();
    // Compared with the moment before, which is always one HOP away.
    let back = HOP / hop;
    (0..count)
        .map(|i| {
            let (now, before) = (&bands[i], &bands[i.saturating_sub(back)]);
            (0..BITS).fold(0, |bits, b| {
                let louder = now[b] - now[b + 1] - (before[b] - before[b + 1]);
                bits << 1 | (louder > 0.0) as u16
            })
        })
        .collect()
}

/// Put together so that several moments can be compared at once.
fn packed(moments: &[u16]) -> Vec<u64> {
    moments.as_chunks::<4>().0.iter().map(|m| m.iter().fold(0, |all, m| all << 16 | *m as u64)).collect()
}

fn time(moments: f64) -> f64 {
    moments * HOP as f64 / RATE as f64
}

impl Print {
    pub fn of(audio: &Audio) -> Print {
        Print { seconds: audio.seconds(), moments: listen(audio, HOP) }
    }

    /// Find this song in a file. `None` if it's a different song or recording.
    ///
    /// The file may start earlier or later, and there may be more or less of
    /// it in the middle, like in a music video or a song that was shortened.
    pub fn find_in(&self, audio: &Audio) -> Option<Fit> {
        let fine = listen(audio, HOP / FINE);
        let theirs: Vec<u16> = fine.iter().step_by(FINE).copied().collect();
        // In fine steps, so a place can be between two moments.
        let wrong = |i: usize, skip: isize| -> u32 {
            let at = (i * FINE) as isize + skip;
            let other = usize::try_from(at).ok().and_then(|at| fine.get(at));
            other.map_or(BITS as u32 / 2, |o| (self.moments[i] ^ o).count_ones())
        };
        let mut skips = self.likely_places(&theirs);
        for skip in &mut skips {
            *skip *= FINE as isize;
        }
        let path = self.best_path(&skips, &wrong)?;

        // Then the exact place of every piece.
        let mut pieces = Vec::new();
        let mut total = 0;
        for (i, &(start, skip)) in path.iter().enumerate() {
            let end = path.get(i + 1).map_or(self.moments.len(), |p| p.0);
            let sum = |skip: isize| (start..end).map(|i| wrong(i, skip)).sum::<u32>();
            let near: Vec<(isize, u32)> = (-6..=6).map(|d| (skip + d, sum(skip + d))).collect();
            let best = (0..near.len()).min_by_key(|i| near[*i].1)?;
            total += near[best].1;
            let mut exact = near[best].0 as f64;
            if best > 0 && best + 1 < near.len() {
                let [a, b, c] = [0, 1, 2].map(|i| near[best - 1 + i].1 as f64);
                if a + c > 2.0 * b {
                    exact += 0.5 * (a - c) / (a + c - 2.0 * b);
                }
            }
            pieces.push(Piece { start: time(start as f64), skip: time(exact / FINE as f64) });
        }
        pieces[0].start = 0.0;
        let off = total as f64 / (self.moments.len() * BITS) as f64;
        let jumps = (pieces.len() - 1) as f64;
        let limit = if jumps > 0.0 { SAME_WITH_JUMPS } else { SAME };
        (off < limit && jumps * APART <= self.seconds).then_some(Fit { seconds: self.seconds, pieces, off })
    }

    /// How much later in `theirs` blocks of this song are. Only what fits somewhere.
    fn likely_places(&self, theirs: &[u16]) -> Vec<isize> {
        // One row for every way the moments can fall into groups.
        let rows: Vec<Vec<u64>> = (0..4).map(|s| packed(theirs.get(s..).unwrap_or(&[]))).collect();
        let starts: Vec<usize> = (0..self.moments.len().saturating_sub(BLOCK / 2)).step_by(BLOCK / 2).collect();
        let mut places: Vec<isize> = starts
            .into_par_iter()
            .filter_map(|start| {
                let end = (start + BLOCK).min(self.moments.len());
                let block = &packed(&self.moments[start..end]);
                let all = rows.iter().enumerate().flat_map(|(shift, row)| {
                    row.windows(block.len()).enumerate().map(move |(i, there)| {
                        let wrong = there.iter().zip(block).map(|(a, b)| (a ^ b).count_ones()).sum::<u32>();
                        (wrong, i * 4 + shift)
                    })
                });
                let (wrong, at) = all.min()?;
                let fits = (wrong as f64) < LIKELY * (block.len() * 64) as f64;
                fits.then_some(at as isize - start as isize)
            })
            .collect();
        // The ones most blocks agree on.
        places.sort();
        let mut common: Vec<(isize, u32)> = Vec::new();
        for skip in places {
            match common.last_mut() {
                Some(last) if skip.abs_diff(last.0) <= 2 => last.1 += 1,
                _ => common.push((skip, 1)),
            }
        }
        common.sort_by_key(|c| std::cmp::Reverse(c.1));
        common.into_iter().take(12).map(|c| c.0).collect()
    }

    /// Follow the song through the file, jumping only when that fits much better.
    /// Gives the first moment of every piece and how much later it is.
    fn best_path(&self, skips: &[isize], wrong: &(impl Fn(usize, isize) -> u32 + Sync)) -> Option<Vec<(usize, isize)>> {
        let mut costs = vec![0; skips.len()];
        let mut from: Vec<Vec<usize>> = Vec::with_capacity(self.moments.len());
        for i in 0..self.moments.len() {
            let best = (0..skips.len()).min_by_key(|s| costs[*s])?;
            let jump = costs[best] + JUMP;
            from.push((0..skips.len()).map(|s| if costs[s] <= jump { s } else { best }).collect());
            for (cost, skip) in costs.iter_mut().zip(skips) {
                *cost = (*cost).min(jump) + wrong(i, *skip);
            }
        }
        let mut at = (0..skips.len()).min_by_key(|s| costs[*s])?;
        let mut path = Vec::new();
        for i in (0..self.moments.len()).rev() {
            let before = from[i][at];
            if before != at || i == 0 {
                path.push((i, skips[at]));
            }
            at = before;
        }
        path.reverse();
        Some(path)
    }

    /// As text, for in a file.
    pub fn to_text(&self) -> String {
        encode(&self.moments.iter().flat_map(|m| m.to_le_bytes()).collect::<Vec<_>>())
    }

    pub fn from_text(text: &str, seconds: f64) -> Result<Print> {
        let bytes = decode(text)?;
        let moments: Vec<u16> = bytes.as_chunks::<2>().0.iter().map(|b| u16::from_le_bytes(*b)).collect();
        let expected = seconds * RATE as f64 / HOP as f64;
        // A whole song is under an hour.
        let fine = seconds > 0.0 && seconds < 3600.0 && (moments.len() as f64 - expected).abs() < 20.0;
        ensure!(fine, "what the song sounds like is damaged");
        Ok(Print { seconds, moments })
    }
}

impl Fit {
    /// The song as it was when its notes were made, from somebody's own file.
    pub fn apply(&self, audio: &Audio) -> Audio {
        let rate = audio.rate as f64;
        let length = (self.seconds * rate).round() as usize;
        let blend = (0.02 * rate) as usize;
        let last = self.pieces.last().map_or(0.0, |p| p.skip);
        let goes_on = audio.seconds() - last - self.seconds > 3.0;
        let fade = ((FADE * rate) as usize).min(length);
        let make = |x: &[f32]| -> Vec<f32> {
            let get = |i: isize| usize::try_from(i).ok().and_then(|i| x.get(i)).copied().unwrap_or(0.0);
            let mut out = Vec::with_capacity(length);
            let mut before = None;
            for (i, piece) in self.pieces.iter().enumerate() {
                let start = (piece.start * rate).round() as usize;
                let end = self.pieces.get(i + 1).map_or(length, |p| (p.start * rate).round() as usize).min(length);
                let skip = (piece.skip * rate).round() as isize;
                for at in start..end {
                    let mut value = get(at as isize + skip);
                    if let Some(old) = before.filter(|_| at - start < blend) {
                        let mix = (at - start) as f32 / blend as f32;
                        value = value * mix + get(at as isize + old) * (1.0 - mix);
                    }
                    out.push(value);
                }
                before = Some(skip);
            }
            if goes_on {
                for (i, value) in out[length - fade..].iter_mut().enumerate() {
                    let left = 1.0 - i as f32 / fade as f32;
                    *value *= left * left;
                }
            }
            out
        };
        Audio { rate: audio.rate, left: make(&audio.left), right: make(&audio.right) }
    }
}

const LETTERS: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

/// Bytes as base64.
pub fn encode(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for three in bytes.chunks(3) {
        let all = (0..3).fold(0, |all, i| all << 8 | three.get(i).copied().unwrap_or(0) as usize);
        for i in 0..4 {
            text.push(if i <= three.len() { LETTERS[all >> (18 - 6 * i) & 63] as char } else { '=' });
        }
    }
    text
}

pub fn decode(text: &str) -> Result<Vec<u8>> {
    let text = text.trim_end_matches('=').as_bytes();
    let mut bytes = Vec::with_capacity(text.len() * 3 / 4);
    for four in text.chunks(4) {
        ensure!(four.len() > 1, "the data is damaged");
        let mut all = 0;
        for i in 0..4 {
            let value = match four.get(i) {
                Some(letter) => LETTERS.iter().position(|l| l == letter).context("the data is damaged")?,
                None => 0,
            };
            all = all << 6 | value as u32;
        }
        bytes.extend(&all.to_be_bytes()[1..four.len()]);
    }
    Ok(bytes)
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::rng::Rng;

    /// Notes that never repeat, so every moment can only be itself.
    pub(crate) fn tune(seconds: f64, seed: u32) -> Audio {
        let rate = 22_050;
        let mut rng = Rng::new(seed, 1);
        let mut left = vec![0.0; (seconds * rate as f64) as usize];
        let mut at = 0;
        while at < left.len() {
            let length = 2000 + rng.below(6000);
            for _ in 0..3 {
                let pitch = 200.0 * 2f32.powf(rng.below(40) as f32 / 12.0);
                for i in 0..length.min(left.len() - at) {
                    let t = i as f32 / rate as f32;
                    left[at + i] += 0.2 * (t * pitch * std::f32::consts::TAU).sin() * (-t * 6.0).exp();
                }
            }
            at += length;
        }
        Audio { rate, right: left.clone(), left }
    }

    fn part(audio: &Audio, from: f64, to: f64) -> Audio {
        let cut = |x: &[f32]| x[(from * audio.rate as f64) as usize..(to * audio.rate as f64) as usize].to_vec();
        Audio { rate: audio.rate, left: cut(&audio.left), right: cut(&audio.right) }
    }

    /// How many ms the sound of two songs is apart around a moment.
    fn apart(a: &Audio, b: &Audio, when: f64) -> f64 {
        let (at, rate) = ((when * a.rate as f64) as isize, a.rate as f64);
        let score =
            |d: isize| (0..4000).map(|i| a.left[(at + i) as usize] * b.left[(at + i + d) as usize]).sum::<f32>();
        let best = (-600..600).max_by(|x, y| score(*x).total_cmp(&score(*y))).unwrap();
        best as f64 / rate * 1000.0
    }

    #[test]
    fn lines_up_a_file_that_starts_elsewhere() {
        let whole = tune(60.0, 1);
        let song = part(&whole, 7.3217, 50.0);
        let fit = Print::of(&song).find_in(&whole).unwrap();
        assert_eq!(fit.pieces.len(), 1);
        assert!((fit.pieces[0].skip - 7.3217).abs() < 0.003, "{fit:?}");
        let again = fit.apply(&whole);
        assert!((again.seconds() - song.seconds()).abs() < 0.001);
        assert!(apart(&song, &again, 20.0).abs() < 3.0);

        // And the other way round, when the start is missing.
        let fit = Print::of(&whole).find_in(&part(&whole, 2.0, 60.0)).unwrap();
        assert!((fit.pieces[0].skip + 2.0).abs() < 0.003, "{fit:?}");
    }

    #[test]
    fn finds_where_a_song_was_cut() {
        let whole = tune(90.0, 2);
        let (a, b) = (part(&whole, 0.0, 30.0), part(&whole, 55.0, 90.0));
        let song = Audio { rate: a.rate, left: [a.left, b.left].concat(), right: [a.right, b.right].concat() };
        let fit = Print::of(&song).find_in(&whole).unwrap();
        assert_eq!(fit.pieces.len(), 2, "{fit:?}");
        assert!((fit.pieces[1].start - 30.0).abs() < 0.3 && (fit.pieces[1].skip - 25.0).abs() < 0.003, "{fit:?}");
        let again = fit.apply(&whole);
        for when in [10.0, 29.0, 31.0, 60.0] {
            assert!(apart(&song, &again, when).abs() < 3.0, "at {when}");
        }
    }

    #[test]
    fn fades_out_when_the_file_goes_on() {
        let whole = tune(60.0, 3);
        let again = Print::of(&part(&whole, 0.0, 40.0)).find_in(&whole).unwrap().apply(&whole);
        let loudest = |from, to| part(&again, from, to).left.iter().fold(0.0f32, |a, b| a.max(b.abs()));
        assert!(loudest(39.5, 39.9) < 0.1 * loudest(30.0, 35.0));
    }

    #[test]
    fn knows_another_song() {
        assert_eq!(Print::of(&tune(40.0, 4)).find_in(&tune(40.0, 5)), None);
        // Single tones on the same beat are as alike as songs get.
        let beeps = |first: usize| {
            let tone = |i: usize| {
                let (beat, t) = (i / 11_025, (i % 11_025) as f32 / 44_100.0);
                let pitch = first as f32 * 2f32.powf(((beat * beat * 7 + beat * first) % 24) as f32 / 12.0);
                0.5 * (t * pitch * std::f32::consts::TAU).sin() * (-t * 8.0).exp()
            };
            let left: Vec<f32> = (0..44_100 * 30).map(tone).collect();
            Audio { rate: 44_100, right: left.clone(), left }
        };
        assert_eq!(Print::of(&beeps(300)).find_in(&beeps(470)), None);
        // The same song a bit faster has to be refused, because the notes would drift.
        let song = tune(60.0, 7);
        let fast = Audio { rate: song.rate * 103 / 100, ..song.clone() };
        assert_eq!(Print::of(&song).find_in(&fast), None);
        let silence = Audio { rate: 44_100, left: vec![0.0; 44_100], right: vec![0.0; 44_100] };
        assert_eq!(Print::of(&tune(40.0, 4)).find_in(&silence), None);
    }

    #[test]
    fn survives_being_text() {
        let print = Print::of(&tune(20.0, 6));
        assert_eq!(Print::from_text(&print.to_text(), print.seconds).unwrap(), print);
        assert!(Print::from_text(&print.to_text(), 40.0).is_err());
        assert!(Print::from_text("?", 1.0).is_err());
        assert_eq!((encode(b"Ma"), encode(b"Man")), ("TWE=".into(), "TWFu".into()));
        assert_eq!(decode("TWE=").unwrap(), b"Ma");
    }
}
