//! Following the singer, or the lead instrument when nobody sings.

use crate::audio::{Audio, RATE};
use crate::dsp::*;
use crate::tempo::best_path;
use rayon::prelude::*;

const HOP: usize = 512;
const WIN: usize = 2048;
const FPS: f64 = RATE as f64 / HOP as f64;
/// Half-semitone steps from A2 to A5.
const PITCHES: usize = 73;

pub struct Lead {
    /// How strongly a note starts.
    onset: Vec<f64>,
    /// Semitones above A2.
    pitch: Vec<f64>,
    /// How clearly a pitch is sounding, 0 to 1.
    clear: Vec<f64>,
}

/// The lead at each row of the chart grid.
pub struct LeadRows {
    pub onset: Vec<f64>,
    pub pitch: Vec<f64>,
    pub clear: Vec<f64>,
}

impl Lead {
    /// Without an `isolated` vocal track, sound panned to the centre is
    /// favoured, which is where vocals are normally mixed.
    pub fn new(audio: &Audio, isolated: bool) -> Lead {
        let n = (audio.left.len().saturating_sub(WIN) / HOP).max(1);
        let hz = RATE as f64 / WIN as f64;
        let top = (5000.0 / hz).ceil() as usize;
        let window = hann(WIN);
        let edges: Vec<usize> = geomspace(220.0, 5000.0, 21).iter().map(|f| (f / hz).ceil() as usize).collect();
        // Where the first six harmonics of each pitch land.
        let harmonics: Vec<Vec<(usize, f64)>> = (0..PITCHES)
            .map(|p| {
                let f0 = 110.0 * 2f64.powf(p as f64 / 24.0);
                (1..7)
                    .map(|h| (round(f0 * h as f64 / hz).clamp(0, top as isize - 1) as usize, 0.82f64.powi(h - 1)))
                    .collect()
            })
            .collect();

        let fft = Fft::new(WIN);
        let (mut salience, bands): (Vec<Vec<f64>>, Vec<Vec<f64>>) = (0..n)
            .into_par_iter()
            .map_init(
                || (fft.clone(), fft.clone()),
                |(l, r), i| {
                    let start = (i * HOP) as isize - (WIN / 2) as isize;
                    for (fft, x) in [(&mut *l, &audio.left), (&mut *r, &audio.right)] {
                        for (j, w) in window.iter().enumerate() {
                            let s = usize::try_from(start + j as isize).ok().and_then(|p| x.get(p));
                            fft.input[j] = s.copied().unwrap_or(0.0) as f64 * w;
                        }
                        fft.run();
                    }
                    let mag: Vec<f64> = l.output[..top]
                        .iter()
                        .zip(&r.output[..top])
                        .map(|(a, b)| {
                            let mid = (a + b).norm() / 2.0;
                            if isolated {
                                return mid;
                            }
                            let centred = 1.0 - (a - b).norm() / (a.norm() + b.norm() + 1e-9);
                            mid * centred.clamp(0.0, 1.0).powi(2)
                        })
                        .collect();
                    let sal = harmonics.iter().map(|hs| hs.iter().map(|(b, w)| w * mag[*b].sqrt()).sum()).collect();
                    let band = edges.windows(2).map(|e| mean(&mag[e[0]..e[1].max(e[0] + 1).min(top)])).collect();
                    (sal, band)
                },
            )
            .unzip();

        let scale = percentile(&salience.concat(), 99.0) + 1e-9;
        salience.iter_mut().flatten().for_each(|v| *v /= scale);
        // Best smooth path through the pitches: big leaps cost something.
        let path = best_path(&salience, |jump| (jump as f64 * 0.01).min(0.12));

        let level: Vec<f64> = bands.iter().map(|b| mean(b)).collect();
        let loud = percentile(&level, 80.0) + 1e-9;
        let clear: Vec<f64> = (0..n)
            .map(|i| {
                let stands_out = (salience[i][path[i]] - median(&salience[i])) * 2.5;
                stands_out.clamp(0.0, 1.0) * (level[i] / loud * 1.5).clamp(0.0, 1.0)
            })
            .collect();

        let gain = 20.0 / (percentile(&bands.concat(), 99.0) + 1e-9);
        let logs: Vec<Vec<f64>> = bands.iter().map(|b| b.iter().map(|v| (v * gain).ln_1p()).collect()).collect();
        let flux: Vec<f64> = (0..n)
            .map(|i| {
                if i < 2 {
                    return 0.0;
                }
                logs[i].iter().zip(&logs[i - 2]).map(|(a, b)| (a - b).max(0.0)).sum::<f64>() / logs[i].len() as f64
            })
            .collect();
        let flux = above_average(&flux, (0.4 * FPS) as usize | 1);
        let peak = percentile(&flux, 99.0) + 1e-9;
        let onset = (0..n)
            .map(|i| {
                // A new sung note often shows as a pitch change without a volume attack.
                let leap = if i < 3 { 0 } else { path[i].abs_diff(path[i - 3]).min(6) };
                (flux[i] / peak + 0.35 * leap as f64 / 6.0 * clear[i]).clamp(0.0, 1.5)
            })
            .collect();
        Lead { onset, pitch: path.iter().map(|p| *p as f64 * 0.5).collect(), clear }
    }

    pub fn at(&self, times: &[f64]) -> LeadRows {
        let last = self.onset.len() as isize - 1;
        let look = |v: &[f64], t: f64, range: std::ops::Range<isize>| -> Vec<f64> {
            let c = round(t * FPS);
            range.map(|o| v[(c + o).clamp(0, last) as usize]).collect()
        };
        LeadRows {
            onset: times.iter().map(|t| max(&look(&self.onset, *t, -2..3))).collect(),
            pitch: times.iter().map(|t| median(&look(&self.pitch, *t, 1..7))).collect(),
            clear: times.iter().map(|t| mean(&look(&self.clear, *t, 0..7))).collect(),
        }
    }
}
