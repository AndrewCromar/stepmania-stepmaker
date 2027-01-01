//! Turn audio into StepMania / Project OutFox dance charts.
//!
//! ```no_run
//! use stepmaker::{Audio, Difficulty, Settings, Song};
//!
//! let audio = Audio::open("song.mp3".as_ref())?;
//! let song = Song::analyse(&audio, &Settings::default())?;
//! let chart = song.chart(Difficulty::Hard, 0);
//! println!("{} BPM, {} steps", song.grid.bpm, chart.steps());
//! # anyhow::Ok(())
//! ```
//!
//! [`make_song`] does everything from an audio file to a finished song folder.

mod art;
mod audio;
mod charts;
mod cut;
mod dsp;
mod existing;
mod lead;
mod link;
pub mod music;
pub mod pack;
pub mod print;
pub mod repo;
mod rng;
pub mod sm;
mod tempo;

pub use audio::{Audio, EXTENSIONS, Tags, is_audio};
pub use charts::{Chart, Difficulty, Note, Row};
mod game;
mod shelf;
pub mod update;

pub use cut::{Cut, LONG};
pub use existing::{Existing, back_up, backup_folder, edit, existing_song, note_origin, reopen, songs_in};
pub use link::{Downloader, TRIES, Track, is_link, may_pass, pause_after};
pub use shelf::{Shelf, Shelved, key, same_page};
pub use tempo::{Grid, Tempo};

use anyhow::{Context, Result, ensure};
use std::path::{Path, PathBuf};

/// Corrections for when the automatic guess is off.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Settings {
    /// Fix the tempo instead of detecting it.
    pub bpm: Option<f64>,
    /// When the first measure starts, in seconds.
    pub first_beat: Option<f64>,
    /// Correct a tempo that was read at the wrong speed.
    pub speed: Speed,
    /// Without a `speed`, use whichever comes closest to this tempo.
    pub like_bpm: Option<f64>,
    /// Start every measure this many beats later (or earlier, if negative).
    pub shift_beats: i32,
    /// Move every arrow later (or earlier, if negative) by this many ms.
    pub nudge_ms: f64,
    /// Leave long songs as long as they are.
    pub full_length: bool,
    /// An isolated vocal track for the steps to follow.
    pub vocals: Option<PathBuf>,
}

/// The usual way tempo detection goes wrong is by a factor of two.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Speed {
    Half,
    #[default]
    AsDetected,
    Double,
}

/// A song that has been listened to and is ready for charting.
pub struct Song {
    pub grid: Grid,
    pub tempo: Tempo,
    /// The speed that was used, which `like_bpm` may have picked.
    pub speed: Speed,
    outline: charts::Outline,
}

impl Song {
    pub fn analyse(audio: &Audio, settings: &Settings) -> Result<Song> {
        audio::check_length(audio)?;
        ensure!(settings.bpm.is_none_or(|b| (20.0..=999.0).contains(&b)), "BPM must be between 20 and 999");
        let heard = Heard::new(audio, open_vocals(settings)?.as_ref());
        let Heard { mono, on, duration, .. } = &heard;
        let duration = *duration;
        let (mut grid, mut tempo) = tempo::find_grid(mono, on, duration, settings);
        let mut speed = settings.speed;
        if let (Some(like), None, Speed::AsDetected) = (settings.like_bpm, settings.bpm, speed) {
            let off = |factor: f64| (grid.bpm * factor / like).log2().abs();
            for (other, factor) in [(Speed::Half, 0.5), (Speed::Double, 2.0)] {
                if off(factor) < 0.1 {
                    speed = other;
                }
            }
            if speed != Speed::AsDetected {
                (grid, tempo) = tempo::find_grid(mono, on, duration, &Settings { speed, ..settings.clone() });
            }
        }
        grid.shift(settings.shift_beats as f64);
        grid.start += settings.nudge_ms / 1000.0;
        ensure!(grid.beats_until(duration) >= 16, "there's too little music after the first beat");
        let outline = heard.outline(&grid);
        Ok(Song { grid, tempo, speed, outline })
    }

    /// A version of about two minutes, with its audio. `None` if the song isn't
    /// long. Takes the audio and settings the song was analysed with.
    pub fn shorten(&self, audio: &Audio, settings: &Settings) -> Result<Option<(Song, Audio, Cut)>> {
        let Some((cut, grid)) = cut::plan(&self.outline, &self.grid, audio.seconds()) else { return Ok(None) };
        let short = cut.apply(audio);
        let vocals = open_vocals(settings)?.map(|v| cut.apply(&v));
        let outline = Heard::new(&short, vocals.as_ref()).outline(&grid);
        Ok(Some((Song { grid, tempo: self.tempo, speed: self.speed, outline }, short, cut)))
    }

    /// The same `seed` always gives the same arrows.
    pub fn chart(&self, difficulty: Difficulty, seed: u32) -> Chart {
        self.outline.chart(difficulty, &self.grid, seed)
    }

    /// Length in beats, rounded down to whole measures.
    pub fn beats(&self) -> usize {
        self.outline.beats()
    }

    /// Start of the loudest part, in seconds.
    pub fn highlight(&self) -> f64 {
        self.grid.time(self.outline.highlight() as f64)
    }
}

fn open_vocals(settings: &Settings) -> Result<Option<Audio>> {
    settings.vocals.as_ref().map(|p| Audio::open(p).context("reading the vocal track")).transpose()
}

/// What charts are built from, before the beat is known.
struct Heard {
    mono: Vec<f32>,
    duration: f64,
    on: tempo::Onsets,
    lead: lead::Lead,
}

impl Heard {
    fn new(audio: &Audio, vocals: Option<&Audio>) -> Heard {
        let audio = audio.resampled(audio::RATE);
        let (mono, isolated) = (audio.mono(), vocals.map(|v| v.resampled(audio::RATE)));
        let (on, lead) = rayon::join(
            || tempo::Onsets::new(&mono),
            || lead::Lead::new(isolated.as_ref().unwrap_or(&audio), isolated.is_some()),
        );
        Heard { duration: audio.seconds(), mono, on, lead }
    }

    fn outline(&self, grid: &Grid) -> charts::Outline {
        charts::Outline::new(&self.mono, &self.on, &self.lead, grid, self.duration)
    }
}

/// A finished song on disk.
pub struct Made {
    pub folder: PathBuf,
    pub song: Song,
    pub charts: Vec<Chart>,
    /// Length in seconds.
    pub seconds: f64,
    /// How it was shortened, if it was, and how long it used to be.
    pub cut: Option<Shortened>,
}

/// Folder a song goes in, inside its pack.
pub fn folder_name(tags: &Tags) -> String {
    if tags.artist.is_empty() {
        return file_name(&tags.title);
    }
    let whole = format!("{} - {}", tags.artist, tags.title);
    if whole.chars().count() <= LONGEST {
        return file_name(&whole);
    }
    // With a long list of artists, there'd be no room left for the title.
    let first: String = main_artist(&tags.artist).chars().take(LONGEST / 2).collect();
    file_name(&format!("{} - {}", first.trim(), tags.title))
}

/// How long names of folders get.
const LONGEST: usize = 80;

/// The first of somebody and others.
pub fn main_artist(artist: &str) -> &str {
    artist.split(['&', ',', ';', '/']).next().unwrap_or_default().trim()
}

/// Any name as one that a folder can have on every system.
pub fn file_name(name: &str) -> String {
    let clean: String =
        name.chars().map(|c| if c.is_control() || r#"\/:*?"<>|"#.contains(c) { '_' } else { c }).collect();
    let short: String = clean.trim_matches([' ', '.']).chars().take(LONGEST).collect();
    if short.is_empty() { "song".into() } else { short.trim_end_matches([' ', '.']).into() }
}

/// Seed for a song, so making it again gives the same arrows.
pub fn seed_for(title: &str) -> u32 {
    !title.bytes().fold(!0u32, |crc, b| {
        (0..8).fold(crc ^ b as u32, |c, _| if c & 1 == 1 { c >> 1 ^ 0xEDB8_8320 } else { c >> 1 })
    })
}

/// Make a complete song folder inside `pack`, replacing any earlier version.
pub fn make_song(source: &Path, pack: &Path, tags: &Tags, settings: &Settings) -> Result<Made> {
    make_song_in(source, &pack.join(folder_name(tags)), tags, settings)
}

/// How a song was shortened, and its length before.
pub type Shortened = (Cut, f64);

/// Analyse a song, shorten it if it's long, and write its music to `to`.
fn make_audio(source: &Path, audio: Audio, to: &Path, settings: &Settings) -> Result<(Song, Audio, Option<Shortened>)> {
    let write = |audio: &Audio| audio.write_ogg(to).context("writing song.ogg");
    if audio.seconds() > LONG && !settings.full_length {
        let song = Song::analyse(&audio, settings)?;
        if let Some((song, short, cut)) = song.shorten(&audio, settings)? {
            write(&short)?;
            return Ok((song, short, Some((cut, audio.seconds()))));
        }
        write(&audio)?;
        return Ok((song, audio, None));
    }
    // Music that's already in the right form isn't squeezed a second time.
    if audio::is_stereo_vorbis(source) {
        std::fs::copy(source, to).context("writing song.ogg")?;
        return Ok((Song::analyse(&audio, settings)?, audio, None));
    }
    let (song, written) = rayon::join(|| Song::analyse(&audio, settings), || write(&audio));
    written?;
    Ok((song?, audio, None))
}

/// Write a song's pictures. Gives the names of its banner and background.
pub(crate) fn write_art(folder: &Path, tags: &Tags) -> Result<Option<(String, String)>> {
    let Some((bytes, ext)) = &tags.cover else { return Ok(None) };
    let cover = format!("cover.{ext}");
    existing::write(&folder.join(&cover), bytes)?;
    if let Some(Ok((banner, background))) = tags.wide_art.then(|| art::banner_and_background(bytes)) {
        let names = ("banner.jpg".to_string(), "background.jpg".to_string());
        existing::write(&folder.join(&names.0), &banner)?;
        existing::write(&folder.join(&names.1), &background)?;
        return Ok(Some(names));
    }
    Ok(Some((cover.clone(), cover)))
}

/// Make a song in exactly this folder. Without a cover, art already there is kept.
pub fn make_song_in(source: &Path, folder: &Path, tags: &Tags, settings: &Settings) -> Result<Made> {
    let audio = Audio::open(source)?;
    audio::check_length(&audio)?;
    std::fs::create_dir_all(folder).with_context(|| format!("creating {}", folder.display()))?;
    let new = folder.join("song.new");
    let result = make_audio(source, audio, &new, settings);
    if result.is_err() {
        let _ = std::fs::remove_file(&new);
    }
    let (song, audio, cut) = result?;
    std::fs::rename(new, folder.join("song.ogg")).context("writing song.ogg")?;
    let seed = seed_for(&tags.title);
    let charts: Vec<Chart> = Difficulty::ALL.iter().map(|d| song.chart(*d, seed)).collect();

    let mut header = sm::Header {
        title: tags.title.clone(),
        artist: if tags.artist.is_empty() { "Unknown artist".into() } else { tags.artist.clone() },
        genre: tags.genre.clone(),
        music: "song.ogg".into(),
        sample_start: song.highlight(),
        ..Default::default()
    };
    if let Some(art) = write_art(folder, tags)? {
        (header.banner, header.background) = art;
    } else if let Ok(old) = std::fs::read_to_string(folder.join("song.sm")) {
        let keep = |key| existing::field(&old, key).filter(|f| !f.is_empty() && folder.join(f).is_file());
        header.banner = keep("BANNER").unwrap_or_default();
        header.background = keep("BACKGROUND").unwrap_or_default();
    }
    // Written last, so a folder with a chart in it is always complete.
    let sm = sm::write(&header, &song.grid, song.beats(), &charts);
    existing::write(&folder.join("song.sm"), sm.as_bytes())?;
    existing::mark(folder, &sm, settings, song.speed, tags.link.as_deref())?;
    game::forget(folder);
    Ok(Made { folder: folder.to_path_buf(), song, charts, seconds: audio.seconds(), cut })
}
