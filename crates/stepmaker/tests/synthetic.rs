//! End-to-end checks on synthesised songs whose timing is known exactly.

use std::f64::consts::TAU;
use stepmaker::*;

const RATE: u32 = 48_000;

struct Synth {
    bpm: f64,
    start: f64,
    seconds: f64,
    swing: bool,
    drift: f64,
}

impl Default for Synth {
    fn default() -> Self {
        Synth { bpm: 128.0, start: 0.37, seconds: 60.0, swing: false, drift: 0.0 }
    }
}

impl Synth {
    fn beats(&self) -> usize {
        ((self.seconds - self.start - 2.0) * self.bpm / 60.0) as usize / 4 * 4
    }

    fn when(&self, beat: f64) -> f64 {
        self.start + beat * 60.0 / self.bpm + self.drift * (TAU * beat / self.beats() as f64).sin()
    }

    /// Drums and chords.
    fn audio(&self) -> Audio {
        let rate = RATE as f64;
        let mut out = vec![0f64; ((self.seconds + 1.0) * rate) as usize];
        let mut noise = 1u32;
        let mut hiss = move || {
            noise = noise.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            noise as f64 / u32::MAX as f64 * 2.0 - 1.0
        };
        let mut put = |beat: f64, length: f64, decay: f64, sound: &mut dyn FnMut(f64) -> f64| {
            let at = (self.when(beat) * rate).round() as usize;
            for (i, slot) in out.iter_mut().skip(at).take((length * rate) as usize).enumerate() {
                let t = i as f64 / rate;
                *slot += sound(t) * (-t * decay).exp();
            }
        };
        let chords = [[220.0, 262.0, 330.0], [175.0, 220.0, 262.0], [262.0, 330.0, 392.0], [196.0, 247.0, 294.0]];
        for b in 0..self.beats() {
            let (beat, measure) = (b as f64, b / 4);
            let quiet = measure % 16 < 4;
            if b % 2 == 0 || !quiet {
                let volume = if b % 4 == 0 { 0.9 } else { 0.68 };
                put(beat, 0.18, 18.0, &mut |t| volume * (TAU * (50.0 * t + 2.0 * (1.0 - (-t * 30.0).exp()))).sin());
            }
            if b % 2 == 1 && !quiet {
                put(beat, 0.14, 28.0, &mut |_| 0.8 * hiss());
            }
            let hats: &[f64] = if self.swing { &[1.0 / 3.0, 2.0 / 3.0] } else { &[0.25, 0.5, 0.75] };
            for f in hats {
                let mut before = 0.0;
                put(beat + f, 0.04, 90.0, &mut |_| {
                    let now = hiss();
                    0.35 * (now - std::mem::replace(&mut before, now))
                });
            }
            if b % 4 == 0 {
                for hz in chords[measure % 4] {
                    put(beat, 240.0 / self.bpm, 3.0, &mut |t| {
                        let tone: f64 = (1..4).map(|k| (TAU * hz * k as f64 * t).sin() / k as f64).sum();
                        0.12 * tone * (t * 200.0).min(1.0)
                    });
                }
            }
        }
        let peak = out.iter().fold(0f64, |m, v| m.max(v.abs()));
        let left: Vec<f32> = out.iter().map(|v| (0.5 * v / peak) as f32).collect();
        Audio { rate: RATE, right: left.clone(), left }
    }

    /// Analyse the song and check every beat and every chart.
    fn check(&self, worst_ms: f64) -> Song {
        let song = Song::analyse(&self.audio(), &Settings::default()).unwrap();
        let truth: Vec<f64> = (0..self.beats()).map(|b| self.when(b as f64)).collect();
        let mine: Vec<f64> = (0..song.beats())
            .map(|b| song.grid.time(b as f64))
            .filter(|t| *t > truth[0] - 0.05 && *t < truth[truth.len() - 1])
            .collect();
        assert!(mine.len() as f64 > 0.85 * truth.len() as f64, "found {} of {} beats", mine.len(), truth.len());
        for t in mine {
            let error = truth.iter().map(|b| (b - t).abs()).fold(f64::MAX, f64::min) * 1000.0;
            assert!(error < worst_ms, "beat at {t:.3} s is {error:.1} ms off");
        }
        for difficulty in Difficulty::ALL {
            let chart = song.chart(difficulty, 7);
            assert!(chart.steps() > 20, "{difficulty:?} is nearly empty");
            let mut held = [false; 4];
            for (row, notes) in &chart.rows {
                let pressed = notes.iter().filter(|n| matches!(n, Note::Tap | Note::HoldStart)).count();
                assert!(pressed <= 2, "{difficulty:?} row {row} needs {pressed} feet");
                for (held, note) in held.iter_mut().zip(notes) {
                    match note {
                        Note::None => {}
                        Note::HoldEnd => assert!(std::mem::take(held), "{difficulty:?} row {row}: hold never began"),
                        _ => {
                            assert!(!*held, "{difficulty:?} row {row}: note inside a hold");
                            *held = *note == Note::HoldStart;
                        }
                    }
                }
            }
            assert_eq!(held, [false; 4], "{difficulty:?} hold never ends");
        }
        song
    }
}

#[test]
fn steady_song() {
    let synth = Synth::default();
    let song = synth.check(5.0);
    assert_eq!((song.grid.bpm, song.tempo), (128.0, Tempo::Steady));
    let off = (0..8).map(|m| (synth.when(4.0 * m as f64) - song.grid.time(0.0)).abs()).fold(f64::MAX, f64::min);
    assert!(off < 0.005, "measures start on the wrong beat");
}

#[test]
fn fast_song() {
    Synth { bpm: 174.0, start: 1.913, ..Default::default() }.check(5.0);
}

#[test]
fn slow_song_is_not_doubled() {
    let song = Synth { bpm: 93.5, start: 0.2, ..Default::default() }.check(5.0);
    assert!((song.grid.bpm - 93.5).abs() < 0.1);
}

#[test]
fn triplet_feel() {
    let song = Synth { bpm: 140.0, start: 0.5, swing: true, ..Default::default() }.check(5.0);
    assert_eq!(song.chart(Difficulty::Hard, 0).rows_per_beat, 3);
}

#[test]
fn drifting_tempo() {
    let song = Synth { bpm: 120.0, start: 0.8, seconds: 150.0, drift: 0.12, ..Default::default() }.check(60.0);
    assert_ne!(song.tempo, Tempo::Steady);
}

#[test]
fn settings_override_the_guess() {
    let audio = Synth::default().audio();
    let settings = Settings { bpm: Some(64.0), first_beat: Some(0.5), nudge_ms: 20.0, ..Default::default() };
    let song = Song::analyse(&audio, &settings).unwrap();
    assert_eq!(song.grid.bpm, 64.0);
    assert!((song.grid.time(0.0) - 0.52).abs() < 1e-9);
}

#[test]
fn unusable_audio_is_an_error_not_a_crash() {
    let silence = |seconds: usize| {
        let left = vec![0f32; seconds * RATE as usize];
        Audio { rate: RATE, right: left.clone(), left }
    };
    assert!(Song::analyse(&silence(5), &Settings::default()).is_err());
    let _ = Song::analyse(&silence(30), &Settings::default());
}

#[test]
fn makes_a_complete_song_folder() {
    let dir = std::env::temp_dir().join(format!("stepmaker-test-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let source = dir.join("03 - Some Band - One; Two.ogg");
    Synth { seconds: 30.0, ..Default::default() }.audio().write_ogg(&source).unwrap();
    let tags = Tags::read(&source);
    assert_eq!((tags.artist.as_str(), tags.title.as_str()), ("Some Band", "One; Two"));

    let made = make_song(&source, &dir.join("Pack"), &tags, &Settings::default()).unwrap();
    assert_eq!(made.folder, dir.join("Pack/Some Band - One; Two"));
    let sm = std::fs::read_to_string(made.folder.join("song.sm")).unwrap();
    assert!(sm.contains("#TITLE:One\\; Two;") && sm.contains("#BPMS:0.000=128.000000;"));
    assert_eq!(sm.matches("#NOTES:").count(), 5);
    let copy = Audio::open(&made.folder.join("song.ogg")).unwrap();

    // Covers from the user's own files are used as they are.
    let tags = Tags { cover: Some((vec![1, 2, 3], "png")), ..tags };
    let made = make_song(&source, &dir.join("Pack"), &tags, &Settings::default()).unwrap();
    let sm = std::fs::read_to_string(made.folder.join("song.sm")).unwrap();
    assert!(sm.contains("#BANNER:cover.png;") && sm.contains("#BACKGROUND:cover.png;"));
    assert_eq!(std::fs::read(made.folder.join("cover.png")).unwrap(), [1, 2, 3]);
    assert!(!made.folder.join("banner.jpg").exists());
    assert!((copy.seconds() - 31.0).abs() < 0.01);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn half_and_double_speed_keep_the_beat() {
    let synth = Synth { bpm: 120.0, start: 0.8, seconds: 150.0, drift: 0.12, ..Default::default() };
    let audio = synth.audio();
    let normal = Song::analyse(&audio, &Settings::default()).unwrap();
    for (speed, factor) in [(Speed::Half, 0.5), (Speed::Double, 2.0)] {
        let song = Song::analyse(&audio, &Settings { speed, ..Default::default() }).unwrap();
        assert!((song.grid.bpm / normal.grid.bpm - factor).abs() < 1e-9);
        for b in 8..100 {
            let t = song.grid.time(b as f64 * factor.max(1.0));
            let error = (0..400).map(|k| (normal.grid.time(k as f64) - t).abs()).fold(f64::MAX, f64::min);
            assert!(error < 1e-6, "{speed:?} beat {b} left the original grid by {error} s");
        }
    }
    let shifted = Song::analyse(&audio, &Settings { shift_beats: 1, ..Default::default() }).unwrap();
    assert!((shifted.grid.time(0.0) - normal.grid.time(1.0)).abs() < 1e-9);
}

#[test]
fn long_songs_are_shortened_on_the_beat() {
    for drift in [0.0, 0.12] {
        let synth = Synth { bpm: 120.0, start: 0.8, seconds: 230.0, drift, ..Default::default() };
        let (audio, settings) = (synth.audio(), Settings::default());
        let song = Song::analyse(&audio, &settings).unwrap();
        let (short, cut_audio, cut) = song.shorten(&audio, &settings).unwrap().expect("a long song wasn't shortened");
        assert!((95.0..=140.0).contains(&cut_audio.seconds()), "it became {} s", cut_audio.seconds());
        let Cut::Skip { from, to } = cut else { panic!("a repeating song should skip a part, not {cut:?}") };
        assert!((audio.seconds() - cut_audio.seconds() - (to - from)).abs() < 0.001);
        // Every beat of the short version is a beat of the song, on both sides of the seam.
        for b in 0..short.beats() {
            let t = short.grid.time(b as f64);
            let original = if t < from - 0.01 { t } else { t + to - from };
            let error =
                (0..song.beats() + 8).map(|k| (song.grid.time(k as f64) - original).abs()).fold(f64::MAX, f64::min);
            assert!(error < 0.002, "beat {b} is {:.1} ms off", error * 1000.0);
        }
        let last = short.chart(Difficulty::Hard, 1).step_rows().last().unwrap();
        assert!(short.grid.time(last as f64 / 4.0) < cut_audio.seconds(), "there are steps after the end");
    }
    let normal = Synth { seconds: 100.0, ..Default::default() }.audio();
    let song = Song::analyse(&normal, &Settings::default()).unwrap();
    assert!(song.shorten(&normal, &Settings::default()).unwrap().is_none());
}
