use anyhow::{Context, Result, bail};
use clap::Parser;
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use stepmaker::music::Music;
use stepmaker::pack::{EXTENSION, Found, Pack, Song};
use stepmaker::{
    Audio, Cut, Downloader, Settings, Shelf, Speed, TRIES, Tags, Tempo, Track, back_up, backup_folder, existing_song,
    folder_name, is_audio, is_link, make_song_in, may_pass, pause_after, songs_in,
};

/// Turn audio files into StepMania / Project OutFox songs.
#[derive(Parser)]
#[command(name = "stepmaker", version)]
struct Args {
    /// Audio files, folders of them, links to songs and playlists (needs yt-dlp), or packs
    #[arg(required = true)]
    inputs: Vec<PathBuf>,
    /// Pack folder; its name is the group shown in the game
    #[arg(short, long, default_value = "My Songs")]
    out: PathBuf,
    /// Set the tempo if the guess is wrong (often half or double)
    #[arg(long)]
    bpm: Option<f64>,
    /// Double the detected tempo, if arrows crawl
    #[arg(long, conflicts_with = "half")]
    double: bool,
    /// Halve the detected tempo, if arrows fly
    #[arg(long)]
    half: bool,
    /// Leave long songs as long as they are, instead of making them about 2 minutes
    #[arg(long)]
    full_length: bool,
    /// Seconds at which the first measure starts
    #[arg(long, allow_negative_numbers = true)]
    first_beat: Option<f64>,
    /// Shift all arrows by this many ms (positive = later)
    #[arg(long, default_value_t = 0.0, allow_negative_numbers = true)]
    nudge: f64,
    /// Folder of isolated vocal tracks with the same file names as the songs
    #[arg(long)]
    vocals: Option<PathBuf>,
    #[arg(long)]
    title: Option<String>,
    #[arg(long)]
    artist: Option<String>,
    #[arg(long)]
    genre: Option<String>,
    /// Also write an audio file with a tick on each Hard step
    #[arg(long)]
    preview: bool,
    /// Save the finished songs in these folders to share, without their music: in this folder, with a
    /// file for each, or all together if it ends in .steppack
    #[arg(long, value_name = "FOLDER")]
    share: Option<PathBuf>,
    /// Files or folders with your music, to find a pack's songs in instead of downloading them
    #[arg(long)]
    music: Vec<PathBuf>,
    /// Replace songs already made, keeping a backup of the old version
    #[arg(long)]
    force: bool,
}

fn main() -> ExitCode {
    match run(&Args::parse()) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::FAILURE,
        Err(e) => {
            eprintln!("{e:#}");
            ExitCode::from(2)
        }
    }
}

enum Source {
    File(PathBuf),
    Link(Track),
}

/// Downloads one song at a time, to go easy on the site.
struct Downloads {
    downloader: Downloader,
    folder: Mutex<tempfile::TempDir>,
}

fn run(args: &Args) -> Result<bool> {
    if let Some(file) = &args.share {
        return share(&args.inputs, file);
    }
    let packs: Vec<&PathBuf> = args.inputs.iter().filter(|i| Pack::is_pack(i)).collect();
    if !packs.is_empty() {
        if packs.len() < args.inputs.len() {
            bail!("packs can't be added together with other songs");
        }
        let results = packs.into_iter().map(|p| add_pack(p, args)).collect::<Result<Vec<_>>>()?;
        return Ok(results.into_iter().all(|fine| fine));
    }
    let downloads = Downloads { downloader: Downloader::new(), folder: Mutex::new(tempfile::tempdir()?) };
    let mut files = vec![];
    let mut tracks = vec![];
    for input in &args.inputs {
        if let Some(link) = input.to_str().filter(|i| is_link(i)) {
            tracks.extend(patiently(|| downloads.downloader.list(link)).with_context(|| link.to_string())?);
        } else if input.is_dir() {
            find_audio(input, &mut files)?;
        } else if input.is_file() {
            files.push(input.clone());
        } else {
            bail!("{}: no such file or folder", input.display());
        }
    }
    let songs: Vec<Source> = files.into_iter().map(Source::File).chain(tracks.into_iter().map(Source::Link)).collect();
    if songs.is_empty() {
        bail!("no audio files found");
    }
    if songs.len() > 1 && (args.bpm.is_some() || args.first_beat.is_some() || args.title.is_some()) {
        bail!("--bpm, --first-beat and --title only make sense for one song at a time");
    }
    // A few songs at a time keeps memory use reasonable.
    let workers = std::thread::available_parallelism().map_or(1, |n| n.get()).min(4);
    let next = AtomicUsize::new(0);
    let failed = AtomicBool::new(false);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| {
                while let Some(song) = songs.get(next.fetch_add(1, Ordering::Relaxed)) {
                    match make(song, &downloads, args) {
                        Ok(report) => println!("{report}"),
                        Err(e) => {
                            failed.store(true, Ordering::Relaxed);
                            let name = match song {
                                Source::File(file) => file.display().to_string(),
                                Source::Link(track) => track.title.clone(),
                            };
                            println!("FAIL  {name}: {e:#}");
                        }
                    }
                }
            });
        }
    });
    Ok(!failed.into_inner())
}

/// Save finished songs to share. Folders can be songs or whole mixes.
fn share(folders: &[PathBuf], file: &Path) -> Result<bool> {
    let mut songs = Vec::new();
    for folder in folders {
        if existing_song(folder).is_some() {
            songs.push(folder.clone());
        } else {
            songs.extend(songs_in(folder).into_iter().map(|s| s.0));
        }
    }
    // One mix keeps its name.
    let mixes: BTreeSet<_> =
        songs.iter().filter_map(|s| std::path::absolute(s).ok()?.parent()?.file_name().map(|n| n.to_owned())).collect();
    let mix = mixes.first().filter(|_| mixes.len() == 1).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    let mut fine = true;
    let mut pack = Pack { mix, songs: Vec::new() };
    for folder in &songs {
        match Song::of(folder) {
            Ok(song) => pack.songs.push(song),
            Err(why) => {
                fine = false;
                println!("FAIL  {}: {why:#}", folder.file_name().unwrap_or_default().to_string_lossy());
            }
        }
    }
    if pack.songs.is_empty() {
        bail!("there are no songs to share here");
    }
    println!("ok    {} songs in {}", pack.songs.len(), file.display());
    if Pack::is_pack(file) {
        pack.save(file)?
    } else {
        save_each(pack, file)?
    }
    Ok(fine)
}

/// Save songs in a folder, with a file for each.
fn save_each(pack: Pack, folder: &Path) -> Result<()> {
    std::fs::create_dir_all(folder)?;
    for song in pack.songs {
        let name = song.folder_name();
        let free = (1..).map(|n| if n == 1 { name.clone() } else { format!("{name} ({n})") });
        // Two songs can have the same name, but sharing again replaces what was there.
        let mut free = free.map(|n| folder.join(format!("{n}.{EXTENSION}")));
        let same =
            |file: &PathBuf| Pack::open(file).map_or(!file.exists(), |p| p.songs.iter().all(|s| s.link == song.link));
        let file = free.find(same).context("there's no free name")?;
        Pack { mix: pack.mix.clone(), songs: vec![song] }.save(&file)?;
    }
    Ok(())
}

/// Add a pack's songs to its mix in the output folder.
fn add_pack(file: &Path, args: &Args) -> Result<bool> {
    let pack = Pack::open(file)?;
    let mix = pack.folder(&args.out);
    let music = Music::new(&args.music);
    let (downloader, folder) = (Downloader::new(), tempfile::tempdir()?);
    let mut fine = true;
    for song in &pack.songs {
        let name = song.folder_name();
        let result = song.add_from(&music, &mix).and_then(|found| {
            let Some(link) = song.link.as_ref().filter(|_| args.music.is_empty() && found == Found::Nothing) else {
                return Ok(found);
            };
            let (file, tags) = patiently(|| downloader.fetch(link, folder.path()))?;
            song.put_together(&file, &tags, &mix.join(&name)).map(|()| Found::Added)
        });
        let said = match result {
            Ok(Found::Added) => format!("ok    {name}"),
            Ok(Found::There) => format!("skip  {name}: already there"),
            Ok(Found::Nothing) => format!("FAIL  {name}: its music wasn't found"),
            Ok(Found::Different) => {
                format!("FAIL  {name}: your music is a different version, so the steps wouldn't fit")
            }
            Err(why) => format!("FAIL  {name}: {why:#}"),
        };
        fine &= !said.starts_with("FAIL");
        println!("{said}");
    }
    Ok(fine)
}

/// Try again for a while when a site turns us away for the moment.
fn patiently<T>(mut get: impl FnMut() -> Result<T>) -> Result<T> {
    let mut attempt = 1;
    loop {
        match get() {
            Err(e) if may_pass(&e) && attempt < TRIES => std::thread::sleep(pause_after(attempt)),
            result => return result,
        }
        attempt += 1;
    }
}

fn find_audio(dir: &Path, files: &mut Vec<PathBuf>) -> Result<()> {
    let mut entries = std::fs::read_dir(dir)?.map(|e| Ok(e?.path())).collect::<Result<Vec<_>>>()?;
    entries.sort();
    for path in entries {
        if path.is_dir() {
            find_audio(&path, files)?;
        } else if is_audio(&path) {
            files.push(path);
        }
    }
    Ok(())
}

/// Make one song and describe the result.
fn make(song: &Source, downloads: &Downloads, args: &Args) -> Result<String> {
    // Look before downloading.
    let mut home = None;
    if let Source::Link(track) = song {
        home = Shelf::new(&args.out).find(track).map(|(folder, _)| folder.to_path_buf());
        if home.is_some() && !args.force {
            return Ok(format!("skip  {}: already made (use --force to replace it)", track.title));
        }
    }
    let (file, mut tags) = match song {
        Source::File(file) => (file.clone(), Tags::read(file)),
        Source::Link(track) => {
            let folder = downloads.folder.lock().unwrap();
            patiently(|| downloads.downloader.fetch(&track.url, folder.path()))?
        }
    };
    for (slot, given) in
        [(&mut tags.title, &args.title), (&mut tags.artist, &args.artist), (&mut tags.genre, &args.genre)]
    {
        if let Some(value) = given {
            slot.clone_from(value);
        }
    }
    let target = home.unwrap_or_else(|| args.out.join(folder_name(&tags)));
    if existing_song(&target).is_some() {
        if !args.force {
            return Ok(format!("skip  {}: already made (use --force to replace it)", tags.title));
        }
        back_up(&target, &backup_folder().context("there's no home folder to keep backups in")?)?;
    }
    let stem = file.file_stem().unwrap_or_default();
    let vocals = args.vocals.as_ref().and_then(|dir| {
        let mut tracks = vec![];
        find_audio(dir, &mut tracks).ok()?;
        tracks.into_iter().find(|t| t.file_stem() == Some(stem))
    });
    let speed = match (args.half, args.double) {
        (true, _) => Speed::Half,
        (_, true) => Speed::Double,
        _ => Speed::AsDetected,
    };
    let settings = Settings {
        bpm: args.bpm,
        first_beat: args.first_beat,
        speed,
        nudge_ms: args.nudge,
        vocals,
        full_length: args.full_length,
        ..Default::default()
    };
    let made = make_song_in(&file, &target, &tags, &settings)?;
    let levels: Vec<String> = made.charts.iter().map(|c| format!("{} {}", c.difficulty.name(), c.level)).collect();
    let mut report = format!("ok    {}: {:.2} BPM, {}", tags.title, made.song.grid.bpm, levels.join(", "));
    report += match made.song.tempo {
        Tempo::Steady => "",
        Tempo::Drifts => "\n      tempo drifts, so BPM changes were added; check the sync by ear",
        Tempo::Changes => "\n      tempo changes, so the beat was followed; check the sync by ear",
    };
    if let Some((cut, before)) = made.cut {
        let clock = |s: f64| format!("{}:{:02}", s as u32 / 60, s as u32 % 60);
        let how = match cut {
            Cut::Skip { from, to } => format!("skips from {} to {}", clock(from), clock(to)),
            Cut::Fade { to, .. } => format!("fades out at {}", clock(to)),
        };
        report += &format!("\n      shortened from {} to {}: {how}", clock(before), clock(made.seconds));
    }
    if args.preview {
        report += &format!("\n      preview: {}", write_preview(&made)?.display());
    }
    Ok(report)
}

/// The song with a tick on every Hard step, to judge sync by ear.
fn write_preview(made: &stepmaker::Made) -> Result<PathBuf> {
    let mut audio = Audio::open(&made.folder.join("song.ogg"))?;
    let rate = audio.rate as f64;
    let hard = &made.charts[3];
    let times: Vec<f64> = hard.step_rows().map(|r| made.song.grid.time(r as f64 / hard.rows_per_beat as f64)).collect();
    for channel in [&mut audio.left, &mut audio.right] {
        channel.iter_mut().for_each(|s| *s *= 0.6);
        for t in &times {
            let start = (t * rate) as usize;
            for (i, s) in channel.iter_mut().skip(start).take((0.03 * rate) as usize).enumerate() {
                let t = i as f64 / rate;
                *s += (0.4 * (std::f64::consts::TAU * 1800.0 * t).sin() * (-t * 160.0).exp()) as f32;
            }
        }
    }
    let name = made.folder.file_name().unwrap_or_default().to_string_lossy();
    let path = made.folder.with_file_name(format!("{name} (preview).ogg"));
    audio.write_ogg(&path)?;
    Ok(path)
}
