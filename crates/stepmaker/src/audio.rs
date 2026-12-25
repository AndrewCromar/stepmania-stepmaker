//! Reading songs and their tags, and writing OGG files.

use anyhow::{Context, Result, anyhow, bail};
use lofty::file::TaggedFileExt;
use lofty::tag::{Accessor, ItemKey};
use std::fs::File;
use std::num::{NonZeroU8, NonZeroU32};
use std::path::Path;
use std::process::Command;
use symphonia::core::errors::Error as DecodeError;
use symphonia::core::formats::{TrackType, probe::Hint};
use symphonia::core::io::MediaSourceStream;
use vorbis_rs::{VorbisBitrateManagementStrategy, VorbisEncoderBuilder};

/// File extensions worth offering to the user.
pub const EXTENSIONS: [&str; 9] = ["mp3", "ogg", "flac", "wav", "m4a", "opus", "aac", "aiff", "wma"];

/// Sample rate all analysis runs at.
pub const RATE: u32 = 44_100;

/// Decoded stereo audio.
#[derive(Clone)]
pub struct Audio {
    pub rate: u32,
    pub left: Vec<f32>,
    pub right: Vec<f32>,
}

impl Audio {
    /// Read any supported file. Formats without a built-in decoder (Opus, WMA)
    /// go through ffmpeg when it's installed.
    pub fn open(path: &Path) -> Result<Audio> {
        File::open(path)?;
        let audio = decode(path)
            .or_else(|_| decode_with_ffmpeg(path))
            .map_err(|_| anyhow!("not a song it can read (installing ffmpeg may help)"))?;
        if audio.left.is_empty() {
            bail!("the file has no audio in it");
        }
        Ok(audio)
    }

    pub fn seconds(&self) -> f64 {
        self.left.len() as f64 / self.rate as f64
    }

    pub fn mono(&self) -> Vec<f32> {
        self.left.iter().zip(&self.right).map(|(l, r)| 0.5 * (l + r)).collect()
    }

    pub fn resampled(&self, rate: u32) -> Audio {
        if self.rate == rate {
            return self.clone();
        }
        let (left, right) =
            rayon::join(|| resample(&self.left, self.rate, rate), || resample(&self.right, self.rate, rate));
        Audio { rate, left, right }
    }

    pub fn write_ogg(&self, path: &Path) -> Result<()> {
        let rate = NonZeroU32::new(self.rate).context("bad sample rate")?;
        let file = std::io::BufWriter::new(File::create(path)?);
        let mut encoder = VorbisEncoderBuilder::new(rate, NonZeroU8::new(2).unwrap(), file)?
            .bitrate_management_strategy(VorbisBitrateManagementStrategy::QualityVbr { target_quality: 0.6 })
            .build()?;
        for (l, r) in self.left.chunks(4096).zip(self.right.chunks(4096)) {
            encoder.encode_audio_block([l, r])?;
        }
        encoder.finish()?;
        Ok(())
    }
}

fn decode(path: &Path) -> Result<Audio> {
    let source = MediaSourceStream::new(Box::new(File::open(path)?), Default::default());
    let mut hint = Hint::new();
    if let Some(ext) = path.extension().and_then(|e| e.to_str()) {
        hint.with_extension(ext);
    }
    let mut format = symphonia::default::get_probe().probe(&hint, source, Default::default(), Default::default())?;
    let track = format.default_track(TrackType::Audio).context("no audio track")?;
    let id = track.id;
    let params = track.codec_params.as_ref().and_then(|p| p.audio()).context("unknown audio format")?;
    let mut decoder = symphonia::default::get_codecs().make_audio_decoder(params, &Default::default())?;

    let mut audio = Audio { rate: 0, left: Vec::new(), right: Vec::new() };
    let mut block: Vec<f32> = Vec::new();
    loop {
        let packet = match format.next_packet() {
            Ok(Some(p)) => p,
            Ok(None) | Err(DecodeError::ResetRequired) => break,
            // A file cut off mid-way is still worth using.
            Err(_) if !audio.left.is_empty() => break,
            Err(e) => return Err(e.into()),
        };
        if packet.track_id != id {
            continue;
        }
        let decoded = match decoder.decode(&packet) {
            Ok(d) => d,
            Err(DecodeError::DecodeError(_) | DecodeError::IoError(_)) => continue,
            Err(e) => return Err(e.into()),
        };
        audio.rate = decoded.spec().rate();
        let channels = decoded.spec().channels().count();
        decoded.copy_to_vec_interleaved(&mut block);
        for frame in block.chunks_exact(channels.max(1)) {
            let left = frame[0];
            let right = *frame.get(1).unwrap_or(&left);
            // In surround files the third channel is the centre, where vocals sit.
            let centre = frame.get(2).map_or(0.0, |c| c * 0.7);
            audio.left.push(left + centre);
            audio.right.push(right + centre);
        }
    }
    Ok(audio)
}

fn decode_with_ffmpeg(path: &Path) -> Result<Audio> {
    let out = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(path)
        .args(["-map", "0:a:0", "-ac", "2", "-ar", "48000", "-f", "f32le", "-"])
        .output()?;
    if !out.status.success() {
        bail!("ffmpeg couldn't read it either");
    }
    let sample = |b: &[u8]| f32::from_le_bytes([b[0], b[1], b[2], b[3]]);
    let (left, right) = out.stdout.as_chunks::<8>().0.iter().map(|f| (sample(&f[..4]), sample(&f[4..]))).unzip();
    Ok(Audio { rate: 48_000, left, right })
}

/// Windowed-sinc resampling. Timing is kept exactly: sample 0 stays at 0 s.
fn resample(x: &[f32], from: u32, to: u32) -> Vec<f32> {
    use rayon::prelude::*;
    use std::f64::consts::PI;
    const ZEROS: f64 = 24.0;
    let gcd = |mut a: u32, mut b: u32| {
        while b != 0 {
            (a, b) = (b, a % b);
        }
        a
    };
    let g = gcd(from, to);
    let (up, down) = ((to / g) as usize, (from / g) as usize);
    let cutoff = (to as f64 / from as f64).min(1.0) * 0.97;
    let half = (ZEROS / cutoff).ceil() as isize;
    // One filter for every fractional position that comes up.
    let filters: Vec<Vec<f64>> = (0..up)
        .map(|phase| {
            let frac = phase as f64 / up as f64;
            (-half + 1..=half)
                .map(|k| {
                    let t = k as f64 - frac;
                    let sinc = if t == 0.0 { 1.0 } else { (PI * cutoff * t).sin() / (PI * cutoff * t) };
                    let edge = (t / half as f64).clamp(-1.0, 1.0);
                    sinc * cutoff * (0.5 + 0.5 * (PI * edge).cos())
                })
                .collect()
        })
        .collect();
    let n = x.len() * up / down;
    (0..n)
        .into_par_iter()
        .map(|i| {
            let at = i * down;
            let (base, filter) = ((at / up) as isize, &filters[at % up]);
            let first = base - half + 1;
            let sum: f64 = filter
                .iter()
                .enumerate()
                .filter_map(|(j, f)| x.get(usize::try_from(first + j as isize).ok()?).map(|s| *s as f64 * f))
                .sum();
            sum as f32
        })
        .collect()
}

/// What the file says about itself.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Tags {
    pub title: String,
    pub artist: String,
    pub genre: String,
    /// Cover art and its file extension.
    pub cover: Option<(Vec<u8>, &'static str)>,
    /// Make a wide banner and background from the cover, instead of using it as it is.
    pub wide_art: bool,
    /// The web page it was downloaded from.
    pub link: Option<String>,
}

impl Tags {
    /// Read tags, falling back to a file name like `Artist - Title.mp3`.
    pub fn read(path: &Path) -> Tags {
        let mut tags = Tags::default();
        if let Ok(file) = lofty::read_from_path(path) {
            for tag in file.primary_tag().into_iter().chain(file.tags()) {
                let fill = |slot: &mut String, value: Option<std::borrow::Cow<str>>| {
                    if let (true, Some(v)) = (slot.is_empty(), value) {
                        *slot = v.trim().to_string();
                    }
                };
                fill(&mut tags.title, tag.title());
                fill(&mut tags.artist, tag.artist());
                fill(&mut tags.artist, tag.get_string(ItemKey::AlbumArtist).map(Into::into));
                fill(&mut tags.genre, tag.genre());
                if tags.cover.is_none() {
                    tags.cover = tag.pictures().first().and_then(|p| {
                        let ext = match p.data() {
                            [0x89, b'P', b'N', b'G', ..] => "png",
                            [0xFF, 0xD8, ..] => "jpg",
                            _ => return None,
                        };
                        Some((p.data().to_vec(), ext))
                    });
                }
            }
        }
        if tags.title.is_empty() {
            let stem = path.file_stem().unwrap_or_default().to_string_lossy();
            let bare = stem.trim_start_matches(|c: char| c.is_ascii_digit());
            let name = if bare.len() < stem.len() && bare.starts_with([' ', '.', '_', '-']) {
                bare.trim_start_matches([' ', '.', '_', '-'])
            } else {
                &stem
            };
            match name.split_once(" - ") {
                Some((artist, title)) => {
                    tags.title = title.trim().to_string();
                    if tags.artist.is_empty() {
                        tags.artist = artist.trim().to_string();
                    }
                }
                None => tags.title = name.trim().to_string(),
            }
        }
        tags
    }
}

/// Is this an OGG the game can play as it is?
pub(crate) fn is_stereo_vorbis(path: &Path) -> bool {
    let mut start = [0u8; 64];
    let read = File::open(path).and_then(|mut f| std::io::Read::read_exact(&mut f, &mut start));
    // The stream's first packet: "\x01vorbis", four bytes of version, then the channel count.
    let at = start.windows(7).position(|w| w == b"\x01vorbis");
    read.is_ok()
        && start.starts_with(b"OggS")
        && at.is_some_and(|i| start.get(i + 11).is_some_and(|c| (1..=2).contains(c)))
}

/// Is this a file we should offer to chart?
pub fn is_audio(path: &Path) -> bool {
    path.extension().and_then(|e| e.to_str()).is_some_and(|e| EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()))
}

pub(crate) fn check_length(audio: &Audio) -> Result<()> {
    if audio.seconds() < 15.0 { Err(anyhow!("audio is shorter than 15 seconds")) } else { Ok(()) }
}
