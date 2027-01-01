//! Turning what was heard into steps.

use crate::dsp::*;
use crate::lead::{Lead, LeadRows};
use crate::rng::Rng;
use crate::tempo::{FPS, Grid, Onsets, chroma, sample};
use std::collections::{BTreeMap, BTreeSet, HashMap};

const LEFT: u8 = 0;
const DOWN: u8 = 1;
const UP: u8 = 2;
const RIGHT: u8 = 3;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Difficulty {
    Beginner,
    Easy,
    Medium,
    Hard,
    Challenge,
}

struct Style {
    /// Notes per second in a loud section.
    density: f64,
    /// Finest step: 1 whole beats, 2 half beats, 4 quarter beats.
    finest: usize,
    jumps_per_measure: f64,
    /// Share of long sung notes that become holds.
    holds: f64,
    levels: (f64, f64),
}

impl Difficulty {
    pub const ALL: [Difficulty; 5] = [Self::Beginner, Self::Easy, Self::Medium, Self::Hard, Self::Challenge];

    /// The name StepMania uses.
    pub fn name(self) -> &'static str {
        ["Beginner", "Easy", "Medium", "Hard", "Challenge"][self as usize]
    }

    fn style(self) -> Style {
        let (density, finest, jumps_per_measure, holds, levels) = match self {
            Self::Beginner => (0.9, 1, 0.0, 0.5, (1.0, 2.0)),
            Self::Easy => (1.6, 1, 0.12, 0.7, (2.0, 5.0)),
            Self::Medium => (2.7, 2, 0.4, 0.8, (4.0, 8.0)),
            Self::Hard => (4.4, 4, 0.7, 0.8, (6.0, 11.0)),
            Self::Challenge => (6.6, 4, 0.9, 0.8, (8.0, 14.0)),
        };
        Style { density, finest, jumps_per_measure, holds, levels }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum Note {
    #[default]
    None,
    Tap,
    HoldStart,
    HoldEnd,
}

/// The four arrows at one moment: left, down, up, right.
pub type Row = [Note; 4];

#[derive(Clone, Debug)]
pub struct Chart {
    pub difficulty: Difficulty,
    /// The number shown in the game.
    pub level: u32,
    /// Rows with something on them. Divide by `rows_per_beat` to get beats.
    pub rows: BTreeMap<usize, Row>,
    /// 4, or 3 for songs with a triplet feel.
    pub rows_per_beat: usize,
}

impl Chart {
    /// Number of times the player has to step.
    pub fn steps(&self) -> usize {
        self.step_rows().count()
    }

    pub fn step_rows(&self) -> impl Iterator<Item = usize> + '_ {
        self.rows.iter().filter(|(_, r)| r.iter().any(|n| matches!(n, Note::Tap | Note::HoldStart))).map(|(i, _)| *i)
    }
}

/// Everything about the song that the charts are built from.
pub struct Outline {
    sub: usize,
    beats: usize,
    strength: Vec<f64>,
    lead: LeadRows,
    /// Per measure, 0 to 1.
    sung: Vec<f64>,
    pub(crate) energy: Vec<f64>,
    /// Describes each measure's harmony, rhythm and lead, to compare them.
    features: Vec<Vec<f64>>,
    /// The earlier measure each one repeats.
    source: Vec<Option<usize>>,
    /// First and last rows that may hold a note.
    first: usize,
    last: isize,
}

impl Outline {
    pub fn new(x: &[f32], on: &Onsets, lead: &Lead, grid: &Grid, duration: f64) -> Outline {
        let beats = grid.beats_until(duration) / 4 * 4;
        let mix: Vec<f64> = on.all.iter().zip(&on.low).map(|(a, l)| a.max(0.8 * l).min(1.5)).collect();
        // Straight or swung? Compare energy a third and a quarter into the beat.
        let around =
            |f: f64| mean(&(0..beats).map(|b| sample(&mix, grid.time(b as f64 + f), 0.012)).collect::<Vec<_>>());
        let straight = (around(0.25) + around(0.75)) / 2.0;
        let triplet = (around(1.0 / 3.0) + around(2.0 / 3.0)) / 2.0;
        let sub = if triplet > 1.4 * straight.max(around(0.5)) { 3 } else { 4 };
        let per = 4 * sub;
        let measures = beats / 4;

        let times: Vec<f64> = (0..beats * sub).map(|r| grid.time(r as f64 / sub as f64)).collect();
        let strength: Vec<f64> = times.iter().map(|t| sample(&mix, *t, 0.022)).collect();
        // Loudness per measure, scaled 0 to 1 for this song.
        let frame = |m: usize| ((grid.time(4.0 * m as f64) * FPS).max(0.0) as usize).min(on.loudness.len());
        let loud: Vec<f64> = (0..measures)
            .map(|m| if frame(m + 1) > frame(m) { mean(&on.loudness[frame(m)..frame(m + 1)]) } else { 0.0 })
            .collect();
        let busy: Vec<f64> = strength.chunks(per).map(mean).collect();
        let (top, busiest) = (percentile(&loud, 90.0) + 1e-9, percentile(&busy, 90.0) + 1e-9);
        let energy = loud.iter().zip(&busy).map(|(l, b)| (0.5 * l / top + 0.5 * b / busiest).clamp(0.0, 1.0)).collect();

        // Give the player about 2 s before the first arrow and stop before the audio does.
        let mut first = times.partition_point(|t| *t < 2.0);
        let mut last = times.partition_point(|t| *t < duration - 0.5) as isize - 1;
        let heard = |r: &usize| strength[*r] > 0.15 && loud[r / per] > 0.08 * top;
        if let Some(r) = (0..strength.len()).find(heard) {
            first = first.max(r);
        }
        if let Some(r) = (0..strength.len()).rfind(heard) {
            last = last.min(r as isize);
        }

        let lead = lead.at(&times);
        let sung = lead.clear.chunks(per).map(|c| (mean(c) * 1.6).clamp(0.0, 1.0)).collect();
        let features = describe(x, grid, &strength, &lead.onset, per, measures);
        let source = find_repeats(&features);
        Outline { sub, beats, strength, lead, sung, energy, features, source, first, last }
    }

    /// How much two measures sound the same: 1 is identical, 0 unrelated.
    pub(crate) fn alike(&self, a: usize, b: usize) -> f64 {
        alike(&self.features, a, b)
    }

    pub fn beats(&self) -> usize {
        self.beats
    }

    /// First beat of the loudest eight measures, for the song-select preview.
    pub fn highlight(&self) -> usize {
        let sums: Vec<f64> = self.energy.windows(8).map(|w| w.iter().sum()).collect();
        4 * argmax(if sums.is_empty() { &self.energy } else { &sums })
    }

    pub fn chart(&self, difficulty: Difficulty, grid: &Grid, seed: u32) -> Chart {
        let style = difficulty.style();
        let on = self.choose_rows(&style, grid.bpm);
        let mut rng = Rng::new(seed, difficulty as u32);
        let rows = self.assign_arrows(&on, &style, grid.bpm, &mut rng);
        let mut chart = Chart { difficulty, level: 1, rows, rows_per_beat: self.sub };
        chart.level = level(&chart, &style, grid);
        chart
    }

    /// Pick which rows get a note.
    fn choose_rows(&self, style: &Style, bpm: f64) -> Vec<bool> {
        let (sub, per) = (self.sub, 4 * self.sub);
        let mut on = vec![false; self.strength.len()];
        // Sixteenths at very high tempo aren't playable.
        let halves_only = sub == 4 && (style.finest == 2 || 15.0 / bpm < 0.085);
        let allowed = |p: usize| match style.finest {
            1 => p.is_multiple_of(sub),
            _ => !halves_only || p.is_multiple_of(2),
        };
        let room = (0..per).filter(|p| allowed(*p)).count() as f64;
        let pulse = |p: usize| match p {
            0 => 0.45,
            _ if p.is_multiple_of(sub) => 0.3,
            _ if sub == 4 && p % 4 == 2 => 0.1,
            _ => 0.0,
        };
        let cap = style.density * 240.0 / bpm;
        for m in 0..on.len() / per {
            let start = m * per;
            if start + per <= self.first || start as isize > self.last {
                continue;
            }
            if let Some(p) = self.source[m].filter(|p| p * per >= self.first) {
                on.copy_within(p * per..(p + 1) * per, start);
                continue;
            }
            // While someone sings, their rhythm leads and the drums fill in.
            let v = self.sung[m];
            let score: Vec<f64> = (0..per)
                .map(|p| {
                    let heard = (1.0 - 0.6 * v) * self.strength[start + p] + 1.1 * v * self.lead.onset[start + p];
                    // Off-beats need a sound behind them.
                    if !allowed(p) || heard < 0.05 || (heard < 0.16 && p % sub != 0) {
                        return -1.0;
                    }
                    heard + pulse(p) * (1.0 - 0.45 * v)
                })
                .collect();
            let want = round((cap * (0.35 + 0.65 * self.energy[m])).min(room)) as usize;
            let mut order: Vec<usize> = (0..per).collect();
            order.sort_by(|a, b| score[*b].total_cmp(&score[*a]));
            for p in order.into_iter().take(want).filter(|p| score[*p] > 0.0) {
                on[start + p] = true;
            }
        }
        for (r, slot) in on.iter_mut().enumerate() {
            *slot &= r >= self.first && r as isize <= self.last;
        }
        on
    }

    /// Alternate feet without crossing over. Arrows rise and fall with the
    /// melody, and repeated sections reuse their steps.
    fn assign_arrows(&self, on: &[bool], style: &Style, bpm: f64, rng: &mut Rng) -> BTreeMap<usize, Row> {
        const FAR: usize = 99;
        let (sub, per) = (self.sub, 4 * self.sub);
        let idx: Vec<usize> = (0..on.len()).filter(|r| on[*r]).collect();
        let gap_after = |i: usize| idx.get(i + 1).map_or(FAR, |n| n - idx[i]);
        let gap_before = |i: usize| if i == 0 { FAR } else { idx[i] - idx[i - 1] };

        let mut accents: Vec<(usize, f64)> = (0..idx.len())
            .filter(|i| idx[*i].is_multiple_of(sub) && 2 * gap_before(*i).min(gap_after(*i)) >= sub)
            .map(|i| (idx[i], self.strength[idx[i]] + if idx[i].is_multiple_of(per) { 0.3 } else { 0.0 }))
            .collect();
        accents.sort_by(|a, b| b.1.total_cmp(&a.1));
        let used = idx.iter().map(|r| r / per).collect::<BTreeSet<_>>().len();
        let count = ((style.jumps_per_measure * used as f64) as usize).min(idx.len() / 4);
        let jumps: BTreeSet<usize> = accents.iter().take(count).map(|a| a.0).collect();

        /// One step: its arrows, and which foot. Jumps use both.
        #[derive(Clone)]
        struct Step {
            cols: Vec<u8>,
            foot: Option<usize>,
        }
        let mirror = |c: u8| [RIGHT, DOWN, UP, LEFT][c as usize];
        let mut made: HashMap<usize, Step> = HashMap::new();
        let mut at = [LEFT, RIGHT];
        let mut foot = 0;
        let mut flip = false;
        let mut copying = false;
        let mut last_pitch: Option<f64> = None;
        let mut previous: Vec<u8> = vec![];
        let mut history: Vec<u8> = vec![];
        for (i, &r) in idx.iter().enumerate() {
            let source = self.source[r / per];
            let pitch = (self.lead.clear[r] > 0.25).then_some(self.lead.pitch[r]);
            let step_up = pitch.zip(last_pitch).map_or(0.0, |(now, before)| now - before);

            let mut step = None;
            if let Some(old) = source.and_then(|m| made.get(&(m * per + r % per))) {
                let before = if i == 0 { None } else { Some(self.source[idx[i - 1] / per]) };
                let follows = match (before, source) {
                    (None, _) => true,
                    (Some(b), s) => b == s || b.map_or(-1, |b| b as isize) == s.unwrap() as isize - 1,
                };
                if !copying || !follows {
                    // Start of a copied stretch: mirror it if that keeps feet alternating.
                    flip = old.foot.is_some_and(|f| f != foot);
                }
                let cols: Vec<u8> = old.cols.iter().map(|c| if flip { mirror(*c) } else { *c }).collect();
                let f = old.foot.map(|f| if flip { 1 - f } else { f });
                if f.is_none_or(|f| f == foot && cols[0] != at[1 - foot]) {
                    step = Some(Step { cols, foot: f });
                }
            }
            copying = step.is_some();
            let step = step.unwrap_or_else(|| {
                if jumps.contains(&r) {
                    let pairs = if step_up > 0.0 {
                        [[LEFT, RIGHT], [LEFT, RIGHT], [LEFT, UP], [UP, RIGHT]]
                    } else {
                        [[LEFT, RIGHT], [LEFT, RIGHT], [LEFT, DOWN], [DOWN, RIGHT]]
                    };
                    let mut cols = pairs[rng.below(4)];
                    if previous == cols {
                        cols = if cols == [LEFT, RIGHT] { [DOWN, UP] } else { [LEFT, RIGHT] };
                    }
                    return Step { cols: cols.to_vec(), foot: None };
                }
                let home = [LEFT, RIGHT][foot];
                let mut weights = [(home, 1.0), (UP, 0.8), (DOWN, 0.8)];
                if step_up >= 1.0 {
                    weights[1].1 *= 4.0;
                    weights[2].1 *= 0.4;
                } else if step_up <= -1.0 {
                    weights[2].1 *= 4.0;
                    weights[1].1 *= 0.4;
                } else {
                    weights[0].1 *= 1.6;
                }
                let recent = &history[history.len().saturating_sub(4)..];
                for (c, w) in &mut weights {
                    if *c == at[1 - foot] {
                        *w = if gap_before(i) < 2 * sub { 0.0 } else { 0.05 };
                    }
                    *w *= 0.5f64.powi(recent.iter().filter(|h| *h == c).count() as i32);
                }
                let pick = rng.weighted(&weights.map(|(_, w)| w.powf(1.5)));
                Step { cols: vec![weights[pick].0], foot: Some(foot) }
            });
            match step.foot {
                None => at = [step.cols[0], step.cols[1]],
                Some(f) => {
                    at[f] = step.cols[0];
                    foot = 1 - f;
                }
            }
            last_pitch = pitch.or(last_pitch);
            previous.clone_from(&step.cols);
            history.extend(&step.cols);
            made.insert(r, step);
        }

        // Holds go where the voice actually sustains into a gap.
        let long = (1.5 * sub as f64).max(0.65 * bpm / 60.0 * sub as f64);
        let mut sustained: Vec<(f64, usize, usize)> = (0..idx.len())
            .filter(|i| gap_after(*i) < FAR)
            .map(|i| (idx[i], gap_after(i).min(per + 1)))
            .filter(|(_, gap)| *gap as f64 >= long)
            .map(|(r, gap)| (mean(&self.lead.clear[r..(r + gap).min(on.len())]), r, gap))
            .collect();
        sustained.sort_by(|a, b| b.0.total_cmp(&a.0).then(b.1.cmp(&a.1)));
        let most = (style.holds * sustained.len() as f64).min(0.15 * idx.len() as f64) as usize;
        let holds: HashMap<usize, usize> =
            sustained.iter().take(most).filter(|s| s.0 > 0.3).map(|s| (s.1, s.2 - (sub / 2).max(1))).collect();

        let mut rows: BTreeMap<usize, Row> = BTreeMap::new();
        for (r, step) in &made {
            for &c in &step.cols {
                match holds.get(r) {
                    Some(length) => {
                        rows.entry(*r).or_default()[c as usize] = Note::HoldStart;
                        rows.entry(r + length).or_default()[c as usize] = Note::HoldEnd;
                    }
                    None => rows.entry(*r).or_default()[c as usize] = Note::Tap,
                }
            }
        }
        rows
    }
}

/// Numbers that say what each measure sounds like.
fn describe(x: &[f32], grid: &Grid, strength: &[f64], lead: &[f64], per: usize, measures: usize) -> Vec<Vec<f64>> {
    let when: Vec<f64> = (0..=measures * 4).map(|b| grid.time(b as f64)).collect();
    let harmony: Vec<Vec<f64>> = chroma(x, &when).chunks(4).map(|c| c.concat()).collect();
    let rows = |v: &[f64]| -> Vec<Vec<f64>> { v.chunks(per).map(<[f64]>::to_vec).collect() };
    // Compare each measure by how it differs from the song's average measure.
    let unit = |mut f: Vec<Vec<f64>>, weight: f64| {
        for c in 0..f[0].len() {
            let avg = f.iter().map(|r| r[c]).sum::<f64>() / f.len() as f64;
            f.iter_mut().for_each(|r| r[c] -= avg);
        }
        for r in &mut f {
            let norm = r.iter().map(|v| v * v).sum::<f64>().sqrt() + 1e-9;
            r.iter_mut().for_each(|v| *v *= weight / norm);
        }
        f
    };
    let (h, s, l) = (unit(harmony, 1.2), unit(rows(strength), 1.0), unit(rows(lead), 0.8));
    let mut features: Vec<Vec<f64>> = (0..measures).map(|m| [&h[m][..], &s[m], &l[m]].concat()).collect();
    for f in &mut features {
        let norm = f.iter().map(|v| v * v).sum::<f64>().sqrt() + 1e-9;
        f.iter_mut().for_each(|v| *v /= norm);
    }
    features
}

fn alike(features: &[Vec<f64>], a: usize, b: usize) -> f64 {
    features[a].iter().zip(&features[b]).map(|(p, q)| p * q).sum()
}

/// For each measure, the earlier measure it repeats.
fn find_repeats(features: &[Vec<f64>]) -> Vec<Option<usize>> {
    let (measures, alike) = (features.len(), |a, b| alike(features, a, b));
    let mut source: Vec<Option<usize>> = vec![None; measures];
    let mut m = 4;
    while m < measures {
        // Judge runs of four measures, so one lucky match doesn't count.
        let run = 4.min(measures - m);
        let fit: Vec<f64> = (0..m - 3)
            .map(|p| {
                let same = (0..run).map(|i| alike(m + i, p + i)).sum::<f64>() / run as f64;
                // Songs repeat in fours.
                if (m - p) % 4 == 0 { same } else { same - 0.12 }
            })
            .collect();
        let mut p = argmax(&fit);
        let start = m;
        if fit[p] >= 0.5 {
            while m < measures && alike(m, p) > 0.35 {
                source[m] = source[p].or(Some(p));
                m += 1;
                p += 1;
            }
        }
        if m == start {
            m += 1;
        }
    }
    source
}

/// Rough difficulty number from the busiest stretches.
fn level(chart: &Chart, style: &Style, grid: &Grid) -> u32 {
    let times: Vec<f64> = chart.step_rows().map(|r| grid.time(r as f64 / chart.rows_per_beat as f64)).collect();
    if times.len() < 2 {
        return 1;
    }
    let rate: Vec<f64> = times
        .iter()
        .enumerate()
        .map(|(i, a)| times[i..].iter().take_while(|t| **t < a + 5.0).count() as f64 / 5.0)
        .collect();
    let (lo, hi) = style.levels;
    (1.45 * percentile(&rate, 90.0) + 0.7).round_ties_even().clamp(lo, hi) as u32
}
