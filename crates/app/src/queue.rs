//! The list of songs and the threads that work through it.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};
use stepmaker::{
    Difficulty, Downloader, Existing, Settings, Shelf, TRIES, Tags, Tempo, Track, back_up, backup_folder,
    existing_song, file_name, folder_name, is_audio, make_song_in, may_pass, pause_after, reopen,
};
use tempfile::TempDir;

/// The mix for songs that aren't from a playlist or folder.
pub const UNSORTED: &str = "Unsorted";

/// Which mix songs that are being added go in.
#[derive(Clone, Debug, PartialEq)]
pub enum Place {
    /// The one chosen in the window by the time they're made.
    Chosen,
    /// One in this songs folder, named after the playlist or folder they're from.
    Sorted(PathBuf),
    /// This one.
    In(PathBuf),
}

impl Place {
    /// The mix's folder, unless that's still open.
    fn folder(&self, from: Option<&str>) -> Option<PathBuf> {
        match self {
            Place::Chosen => None,
            Place::Sorted(songs) => Some(songs.join(file_name(from.unwrap_or(UNSORTED)))),
            Place::In(mix) => Some(mix.clone()),
        }
    }
}

pub struct Entry {
    pub id: usize,
    /// The audio file. Empty while a link is still being downloaded.
    pub source: PathBuf,
    link: Option<Link>,
    pub tags: Tags,
    pub settings: Settings,
    pub state: State,
    /// The result of the last time it was made.
    pub made: Option<Made>,
    /// The finished song this one is a new version of.
    home: Option<PathBuf>,
    /// What was asked for that time, to notice later edits.
    asked: Option<(Tags, Settings, PathBuf)>,
    /// The mix whose song this will replace once it's downloaded.
    replaces_in: Option<PathBuf>,
    /// The mix it goes in, if that was settled when it was added.
    goes: Option<PathBuf>,
    /// Gone once the entry is removed, so it isn't made anymore.
    wanted: Arc<()>,
}

struct Link {
    url: String,
    /// Is this one song, or a link whose songs still have to be looked up?
    is_song: bool,
    place: Place,
    /// Gone once the entry is removed, which cancels its download.
    alive: Arc<()>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Ready,
    Waiting,
    /// Looking up a link, or downloading its song.
    Fetching,
    /// The download failed and gets another go soon: which try that will be.
    Retrying(u32),
    Working,
    Done,
    /// The mix already had this song, so it was left alone.
    AlreadyThere(Existing),
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct Made {
    pub folder: PathBuf,
    pub bpm: f64,
    pub tempo: Tempo,
    /// Length in seconds, and what it was before it was shortened.
    pub seconds: f64,
    pub cut_from: Option<f64>,
    /// Difficulty, level and number of steps.
    pub charts: Vec<(Difficulty, u32, usize)>,
}

impl Entry {
    pub fn busy(&self) -> bool {
        matches!(self.state, State::Waiting | State::Fetching | State::Retrying(_) | State::Working)
    }

    /// Is there no audio yet, because it comes from a link?
    pub fn unfetched(&self) -> bool {
        self.source.as_os_str().is_empty()
    }

    /// The mix it goes in when `chosen` is the one in the window.
    pub fn mix<'a>(&'a self, chosen: &'a Path) -> &'a Path {
        self.goes.as_deref().unwrap_or(chosen)
    }

    /// Has anything changed since it was last made?
    pub fn edited(&self, pack: &Path) -> bool {
        self.asked
            .as_ref()
            .is_some_and(|(t, s, p)| *t != self.tags || p != self.mix(pack) || !same_settings(s, &self.settings))
    }

    /// Would "Make songs" do something with it?
    pub fn wants_making(&self, pack: &Path) -> bool {
        match self.state {
            State::Ready => true,
            State::Done | State::AlreadyThere(_) | State::Failed(_) => self.edited(pack),
            _ => false,
        }
    }
}

fn same_settings(a: &Settings, b: &Settings) -> bool {
    a.bpm == b.bpm
        && a.speed == b.speed
        && a.shift_beats == b.shift_beats
        && a.nudge_ms == b.nudge_ms
        && a.full_length == b.full_length
}

struct Job {
    id: usize,
    source: PathBuf,
    pack: PathBuf,
    tags: Tags,
    settings: Settings,
    /// Where we put this song earlier, which is ours to replace.
    ours: Option<PathBuf>,
    home: Option<PathBuf>,
    replace: bool,
    wanted: Weak<()>,
}

/// Is yt-dlp being installed?
#[derive(PartialEq)]
pub enum Install {
    Idle,
    Running,
    Failed(String),
}

/// A song to download.
struct Errand {
    id: usize,
    downloader: Downloader,
    url: String,
    alive: Weak<()>,
    /// Which try this is, counted from 1.
    attempt: u32,
}

/// Work through downloads one at a time, to go easy on the site. One that fails
/// for the moment waits its turn again while the others go ahead.
fn download_all(inbox: &Receiver<Errand>, folder: Option<&Path>, tell: impl Fn(Event)) {
    let mut line: Vec<(Instant, Errand)> = vec![];
    loop {
        line.extend(inbox.try_iter().map(|e| (Instant::now(), e)));
        line.retain(|(_, e)| e.alive.strong_count() > 0);
        let first = line.iter().enumerate().min_by_key(|(_, (when, _))| *when).map(|(i, (when, _))| (i, *when));
        let mut errand = match first {
            Some((i, when)) if when <= Instant::now() => line.remove(i).1,
            _ => {
                let more = match first {
                    Some((_, when)) => inbox.recv_timeout(when.saturating_duration_since(Instant::now())),
                    None => inbox.recv().map_err(|_| RecvTimeoutError::Disconnected),
                };
                match more {
                    Ok(errand) => line.push((Instant::now(), errand)),
                    Err(RecvTimeoutError::Timeout) => {}
                    Err(RecvTimeoutError::Disconnected) => return,
                }
                continue;
            }
        };
        tell(Event::Fetching(errand.id));
        let result = match folder {
            Some(folder) => errand.downloader.fetch(&errand.url, folder),
            None => Err(anyhow::anyhow!("couldn't make a download folder")),
        };
        match result {
            Err(e) if may_pass(&e) && errand.attempt < TRIES => {
                if errand.attempt == 3 {
                    // Being turned away this often can mean yt-dlp is out of date.
                    errand.downloader.refresh();
                }
                let again = Instant::now() + pause(errand.attempt);
                errand.attempt += 1;
                tell(Event::Retrying(errand.id, errand.attempt));
                line.push((again, errand));
            }
            result => {
                let result = result.map(|(path, tags)| (path, Box::new(tags)));
                tell(Event::Fetched(errand.id, result.map_err(|e| explain(&e))));
            }
        }
    }
}

fn pause(attempt: u32) -> Duration {
    if cfg!(test) { Duration::from_millis(20) } else { pause_after(attempt) }
}

fn explain(error: &anyhow::Error) -> String {
    if may_pass(error) {
        format!("{error:#} (tried {TRIES} times; updating yt-dlp may help)")
    } else {
        format!("{error:#}")
    }
}

enum Event {
    Installed(Result<Downloader, String>),
    Listed(usize, Result<Vec<Track>, String>),
    Fetching(usize),
    Retrying(usize, u32),
    Fetched(usize, Result<(PathBuf, Box<Tags>), String>),
    Found(PathBuf, Box<Tags>, Option<PathBuf>),
    Started(usize),
    Finished(usize, Result<Outcome, String>),
}

pub struct Queue {
    pub entries: Vec<Entry>,
    jobs: Sender<Job>,
    errands: Sender<Errand>,
    downloader: Downloader,
    pub install: Install,
    events: Receiver<Event>,
    report: Sender<Event>,
    /// Called from worker threads when there is news.
    wake: Arc<dyn Fn() + Send + Sync>,
    next_id: usize,
    /// Was something stopped by hand?
    pub stopped: bool,
    /// Where downloads are kept so songs can be made again. Deleted with the queue.
    _downloads: Option<TempDir>,
}

impl Queue {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Queue {
        Queue::with_downloader(Downloader::new(), wake)
    }

    pub fn with_downloader(downloader: Downloader, wake: impl Fn() + Send + Sync + 'static) -> Queue {
        let (jobs, inbox) = channel::<Job>();
        let (report, events) = channel();
        let (inbox, wake) = (Arc::new(Mutex::new(inbox)), Arc::new(wake) as Arc<dyn Fn() + Send + Sync>);
        let workers = std::thread::available_parallelism().map_or(1, |n| n.get()).clamp(1, 3);
        for _ in 0..workers {
            let (inbox, report, wake) = (inbox.clone(), report.clone(), wake.clone());
            std::thread::spawn(move || {
                loop {
                    let Ok(job) = inbox.lock().unwrap().recv() else { return };
                    if job.wanted.strong_count() == 0 {
                        continue;
                    }
                    let id = job.id;
                    let _ = report.send(Event::Started(id));
                    wake();
                    // One broken file must not take the whole queue down with it.
                    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(job)))
                        .unwrap_or_else(|_| Err(anyhow::anyhow!("something went wrong inside the step maker")));
                    let _ = report.send(Event::Finished(id, result.map_err(|e| format!("{e:#}"))));
                    wake();
                }
            });
        }
        let (errands, inbox) = channel::<Errand>();
        let (news, nudge) = (report.clone(), wake.clone());
        let downloads = tempfile::Builder::new().prefix("stepmaker-").tempdir().ok();
        let folder = downloads.as_ref().map(|d| d.path().to_path_buf());
        std::thread::spawn(move || {
            download_all(&inbox, folder.as_deref(), |event| {
                let _ = news.send(event);
                nudge();
            });
        });
        Queue {
            entries: vec![],
            jobs,
            errands,
            downloader,
            events,
            report,
            wake,
            next_id: 0,
            stopped: false,
            _downloads: downloads,
            install: Install::Idle,
        }
    }

    fn push(&mut self, source: PathBuf, link: Option<Link>, tags: Tags, state: State) -> usize {
        self.next_id += 1;
        let (settings, id) = (Settings::default(), self.next_id);
        self.entries.push(Entry {
            id,
            source,
            link,
            tags,
            settings,
            state,
            made: None,
            home: None,
            asked: None,
            replaces_in: None,
            goes: None,
            wanted: Arc::new(()),
        });
        id
    }

    /// Add the song or playlist behind a link. Adding it again retries what failed.
    pub fn add_link(&mut self, url: &str, place: Place) {
        if !self.make_room(url, None) {
            return;
        }
        let tags = Tags { title: url.into(), ..Default::default() };
        let link = Link { url: url.into(), is_song: false, place, alive: Arc::new(()) };
        let id = self.push(PathBuf::new(), Some(link), tags, State::Waiting);
        self.fetch(id);
    }

    /// Forget an earlier failure to get `url` for this mix, or that it was already there. False if it's
    /// already in the list.
    fn make_room(&mut self, url: &str, goes: Option<&Path>) -> bool {
        let same = |e: &Entry| e.link.as_ref().is_some_and(|l| l.url == url) && e.goes.as_deref() == goes;
        let settled = |e: &Entry| matches!(e.state, State::Failed(_) | State::AlreadyThere(_));
        self.entries.retain(|e| !(same(e) && e.unfetched() && settled(e)));
        !self.entries.iter().any(same)
    }

    /// Look up or download an entry's link.
    fn fetch(&mut self, id: usize) {
        let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) else { return };
        let Some(link) = &entry.link else { return };
        let url = link.url.clone();
        if link.place != Place::Chosen && !self.downloader.is_installed() {
            // It's fetched once the downloader is there.
            entry.state = State::Waiting;
            if self.install != Install::Running {
                self.install_downloader();
            }
            return;
        }
        if link.is_song {
            entry.state = State::Waiting;
            let _ = self.errands.send(Errand {
                id,
                downloader: self.downloader.clone(),
                url,
                alive: Arc::downgrade(&link.alive),
                attempt: 1,
            });
            return;
        }
        entry.state = State::Fetching;
        let alive = Arc::downgrade(&link.alive);
        let (downloader, report, wake) = (self.downloader.clone(), self.report.clone(), self.wake.clone());
        std::thread::spawn(move || {
            for attempt in 1.. {
                let result = downloader.list(&url);
                let again = attempt < TRIES && result.as_ref().is_err_and(may_pass);
                let event = match result {
                    Err(_) if again => Event::Retrying(id, attempt + 1),
                    result => Event::Listed(id, result.map_err(|e| explain(&e))),
                };
                let _ = report.send(event);
                wake();
                if !again {
                    return;
                }
                std::thread::sleep(pause(attempt));
                if alive.strong_count() == 0 {
                    return;
                }
            }
        });
    }

    /// Swap a looked-up link for the songs it leads to. Songs that `pack`
    /// already has are pointed out instead of downloaded.
    fn expand(&mut self, id: usize, tracks: Vec<Track>, pack: Option<&Path>) {
        let Some(at) = self.entries.iter().position(|e| e.id == id) else { return };
        let place = self.entries.remove(at).link.map_or(Place::Chosen, |l| l.place);
        // They're all from the same playlist.
        let goes = place.folder(tracks.first().and_then(|t| t.playlist.as_deref()));
        let shelf = goes.as_deref().or(pack).map(Shelf::new);
        for track in tracks {
            if self.make_room(&track.url, goes.as_deref()) {
                let there = shelf.as_ref().and_then(|s| s.find(&track)).map(|(f, kind)| (f.to_path_buf(), kind));
                if let Some((home, _)) = &there {
                    // Never have two entries for the same finished song.
                    let same = |e: &Entry| e.home.as_ref() == Some(home);
                    self.entries.retain(|e| e.busy() || !same(e));
                    if self.entries.iter().any(same) {
                        continue;
                    }
                }
                let tags = Tags { title: track.title, artist: track.artist, ..Default::default() };
                let link = Link { url: track.url, is_song: true, place: place.clone(), alive: Arc::new(()) };
                let id = self.push(PathBuf::new(), Some(link), tags, State::Waiting);
                self.with(id, |e| e.goes.clone_from(&goes));
                match there {
                    Some((home, kind)) => {
                        self.with(id, |e| (e.home, e.state) = (Some(home), State::AlreadyThere(kind)));
                    }
                    None => self.fetch(id),
                }
            }
        }
    }

    /// Can links be used, or does yt-dlp have to be installed first?
    pub fn takes_links(&self) -> bool {
        self.downloader.is_installed()
    }

    /// Install yt-dlp in the background.
    pub fn install_downloader(&mut self) {
        self.install = Install::Running;
        let (report, wake) = (self.report.clone(), self.wake.clone());
        std::thread::spawn(move || {
            let _ = report.send(Event::Installed(Downloader::install().map_err(|e| format!("{e:#}"))));
            wake();
        });
    }

    pub fn downloading(&self) -> bool {
        self.entries.iter().any(|e| e.busy() && e.unfetched())
    }

    /// Give up on everything not downloaded yet.
    pub fn stop_downloads(&mut self) {
        self.stopped = true;
        self.entries.retain(|e| !(e.busy() && e.unfetched()));
    }

    /// Give up on everything that isn't finished. A song that's being made right now still will be.
    pub fn stop(&mut self) {
        self.stopped = true;
        self.entries.retain(|e| !e.busy() && e.state != State::Ready);
    }

    /// Add files, and any songs inside folders, in the background.
    pub fn add(&self, paths: Vec<PathBuf>, place: Place) {
        let (report, wake) = (self.report.clone(), self.wake.clone());
        std::thread::spawn(move || {
            for path in paths {
                let name = path.file_name().filter(|_| path.is_dir()).map(|n| n.to_string_lossy().into_owned());
                let goes = place.folder(name.as_deref());
                for song in find_songs(vec![path]) {
                    let tags = Tags::read(&song);
                    let _ = report.send(Event::Found(song, Box::new(tags), goes.clone()));
                    wake();
                }
            }
        });
    }

    /// Take in what the worker threads have done. Returns songs that are new.
    /// `pack` is where songs are going, to see what it already has.
    pub fn update(&mut self, pack: Option<&Path>) -> Vec<usize> {
        let mut new = vec![];
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::Found(source, tags, goes) => {
                    if self.entries.iter().any(|e| e.source == source && e.goes == goes) {
                        continue;
                    }
                    let id = self.push(source, None, *tags, State::Ready);
                    self.with(id, |e| e.goes = goes);
                    new.push(id);
                }
                Event::Installed(Ok(downloader)) => {
                    (self.downloader, self.install) = (downloader, Install::Idle);
                    self.held().into_iter().for_each(|id| self.fetch(id));
                }
                Event::Installed(Err(why)) => {
                    for id in self.held() {
                        self.with(id, |e| e.state = State::Failed(format!("couldn't get yt-dlp: {why}")));
                    }
                    self.install = Install::Failed(why);
                }
                Event::Listed(id, Ok(tracks)) => self.expand(id, tracks, pack),
                Event::Retrying(id, attempt) => self.with(id, |e| e.state = State::Retrying(attempt)),
                Event::Fetching(id) => self.with(id, |e| e.state = State::Fetching),
                Event::Fetched(id, Ok((source, tags))) => self.with(id, |e| {
                    (e.source, e.tags, e.state) = (source, *tags, State::Ready);
                    new.push(id);
                }),
                Event::Listed(id, Err(why)) | Event::Fetched(id, Err(why)) => {
                    self.with(id, |e| e.state = State::Failed(why));
                }
                Event::Started(id) => self.with(id, |e| e.state = State::Working),
                Event::Finished(id, result) => self.with(id, |e| match result {
                    Ok(Outcome::Made(made)) => (e.state, e.made) = (State::Done, Some(made)),
                    Ok(Outcome::Kept(existing)) => e.state = State::AlreadyThere(existing),
                    Err(why) => e.state = State::Failed(why),
                }),
            }
        }
        new
    }

    /// Links that were added before there was a downloader.
    fn held(&self) -> Vec<usize> {
        let held = |e: &&Entry| {
            e.unfetched() && e.state == State::Waiting && e.link.as_ref().is_some_and(|l| l.place != Place::Chosen)
        };
        self.entries.iter().filter(held).map(|e| e.id).collect()
    }

    /// Try everything that failed again.
    pub fn retry(&mut self, pack: &Path) {
        let failed = |e: &&Entry| matches!(e.state, State::Failed(_));
        let ids: Vec<usize> = self.entries.iter().filter(failed).map(|e| e.id).collect();
        ids.into_iter().for_each(|id| self.make(id, pack, false));
    }

    /// What isn't finished, to go on with next time. Only songs whose mix is settled.
    pub fn unfinished(&self) -> String {
        let plain = |text: &str| text.replace(['\t', '\n', '\r'], " ");
        let mut lines = String::new();
        for entry in self.entries.iter().filter(|e| e.busy() || e.state == State::Ready) {
            let line = match (&entry.link, &entry.goes) {
                (Some(Link { url, is_song: false, place: Place::Sorted(songs), .. }), _) => {
                    format!("link\t{url}\t{}", songs.display())
                }
                (Some(Link { url, is_song: true, .. }), Some(mix)) => {
                    let (title, artist) = (plain(&entry.tags.title), plain(&entry.tags.artist));
                    format!("song\t{url}\t{}\t{title}\t{artist}", mix.display())
                }
                (None, Some(mix)) if !entry.unfetched() => {
                    format!("file\t{}\t{}", entry.source.display(), mix.display())
                }
                _ => continue,
            };
            lines += &line;
            lines.push('\n');
        }
        lines
    }

    /// Go on with what `unfinished` noted down.
    pub fn resume(&mut self, lines: &str) {
        for line in lines.lines() {
            match line.split('\t').collect::<Vec<_>>()[..] {
                ["link", url, songs] => self.add_link(url, Place::Sorted(songs.into())),
                ["song", url, mix, title, artist] if self.make_room(url, Some(Path::new(mix))) => {
                    let link =
                        Link { url: url.into(), is_song: true, place: Place::In(mix.into()), alive: Arc::new(()) };
                    let tags = Tags { title: title.into(), artist: artist.into(), ..Default::default() };
                    let id = self.push(PathBuf::new(), Some(link), tags, State::Waiting);
                    self.with(id, |e| e.goes = Some(mix.into()));
                    self.fetch(id);
                }
                ["file", path, mix] => self.add(vec![path.into()], Place::In(mix.into())),
                _ => {}
            }
        }
    }

    fn with(&mut self, id: usize, change: impl FnOnce(&mut Entry)) {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) {
            change(entry);
        }
    }

    /// Make a downloaded song that was waiting to replace one. False if it wasn't.
    pub fn finish_replacing(&mut self, id: usize) -> bool {
        let mix = self.entries.iter_mut().find(|e| e.id == id).and_then(|e| e.replaces_in.take());
        if let Some(pack) = &mix {
            self.make(id, pack, true);
        }
        mix.is_some()
    }

    /// Make one song. `replace` allows overwriting a song we didn't make.
    /// A song whose download failed is downloaded again instead.
    pub fn make(&mut self, id: usize, pack: &Path, replace: bool) {
        let Some(pack) = self.entries.iter().find(|e| e.id == id).map(|e| e.mix(pack).to_path_buf()) else { return };
        let pack = pack.as_path();
        if self.entries.iter().any(|e| e.id == id && e.unfetched()) {
            if !self.entries.iter().any(|e| e.id == id && e.busy()) {
                if replace {
                    self.with(id, |e| e.replaces_in = Some(pack.to_path_buf()));
                }
                self.fetch(id);
            }
            return;
        }
        let jobs = self.jobs.clone();
        self.with(id, |e| {
            if e.busy() {
                return;
            }
            e.asked = Some((e.tags.clone(), e.settings.clone(), pack.to_path_buf()));
            e.state = State::Waiting;
            let _ = jobs.send(Job {
                id,
                source: e.source.clone(),
                pack: pack.to_path_buf(),
                tags: e.tags.clone(),
                settings: e.settings.clone(),
                ours: e.made.as_ref().map(|m| m.folder.clone()),
                home: e.home.clone(),
                replace,
                wanted: Arc::downgrade(&e.wanted),
            });
        });
    }

    /// Songs that were skipped, but could be replaced without losing anyone's work.
    pub fn replaceable(&self) -> Vec<usize> {
        let can = |e: &&Entry| matches!(e.state, State::AlreadyThere(existing) if existing.is_replaceable());
        self.entries.iter().filter(can).map(|e| e.id).collect()
    }

    /// Make finished songs again, each from its own folder.
    pub fn remake(&mut self, folders: &[PathBuf], pack: &Path, full_length: bool) {
        for folder in folders {
            self.entries.retain(|e| e.busy() || e.home.as_ref() != Some(folder));
            if self.entries.iter().any(|e| e.home.as_ref() == Some(folder)) {
                continue;
            }
            match reopen(folder) {
                Ok((music, tags, mut settings)) => {
                    settings.full_length |= full_length;
                    let id = self.push(music, None, tags, State::Ready);
                    self.with(id, |e| (e.home, e.settings) = (Some(folder.clone()), settings));
                    self.make(id, pack, true);
                }
                Err(e) => {
                    let title = folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    self.push(
                        folder.clone(),
                        None,
                        Tags { title, ..Default::default() },
                        State::Failed(format!("{e:#}")),
                    );
                }
            }
        }
    }

    pub fn make_all(&mut self, pack: &Path) {
        let ids: Vec<usize> = self.entries.iter().filter(|e| e.wants_making(pack)).map(|e| e.id).collect();
        for id in ids {
            self.make(id, pack, false);
        }
    }
}

/// Where replaced songs are kept.
pub fn backups() -> Option<PathBuf> {
    // Tests mustn't leave anything among the user's own backups.
    if cfg!(test) {
        return Some(std::env::temp_dir().join(format!("stepmaker-test-backups-{}", std::process::id())));
    }
    backup_folder()
}

enum Outcome {
    Made(Made),
    /// There was a song already, and it was left alone.
    Kept(Existing),
}

fn run(job: Job) -> Result<Outcome> {
    let home = job.home.filter(|h| h.parent() == Some(&job.pack));
    let mut target = home.unwrap_or_else(|| job.pack.join(folder_name(&job.tags)));
    if let (Some(link), None, false) = (&job.tags.link, &job.ours, target.exists()) {
        // A playlist doesn't always name the artist. Now it's known, look again.
        let track =
            Track { url: link.clone(), title: job.tags.title.clone(), artist: job.tags.artist.clone(), playlist: None };
        if let Some((folder, _)) = Shelf::new(&job.pack).find(&track) {
            target = folder.to_path_buf();
        }
    }
    let ours = job.ours.as_ref() == Some(&target);
    if let Some(existing) = existing_song(&target) {
        if !ours && !job.replace {
            return Ok(Outcome::Kept(existing));
        }
        if !ours || !existing.is_replaceable() {
            back_up(&target, &backups().context("there's no home folder to keep backups in")?)?;
        }
    }
    if let Some(old) = job.ours.filter(|old| *old != target && old.parent() == Some(&job.pack)) {
        // Retitled since last time: move the folder instead of leaving two.
        if old.exists() && !target.exists() {
            std::fs::rename(&old, &target).with_context(|| format!("renaming {}", old.display()))?;
        }
    }
    let made = make_song_in(&job.source, &target, &job.tags, &job.settings)?;
    Ok(Outcome::Made(Made {
        folder: made.folder,
        bpm: made.song.grid.bpm,
        tempo: made.song.tempo,
        seconds: made.seconds,
        cut_from: made.cut.map(|(_, seconds)| seconds),
        charts: made.charts.iter().map(|c| (c.difficulty, c.level, c.steps())).collect(),
    }))
}

fn find_songs(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut found = vec![];
    for path in paths {
        if path.is_dir() {
            let mut inside: Vec<PathBuf> =
                std::fs::read_dir(&path).into_iter().flatten().flatten().map(|e| e.path()).collect();
            // A folder with a chart in it is a finished song, not music to chart.
            if inside.iter().any(|f| f.extension().is_some_and(|e| e == "sm" || e == "ssc")) {
                continue;
            }
            inside.sort();
            found.extend(find_songs(inside));
        } else if is_audio(&path) {
            found.push(path);
        }
    }
    found
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use stepmaker::{Audio, Speed};

    fn scratch(name: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("stepmaker-queue-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    /// Twenty seconds of clicks at 120 BPM.
    fn write_song(path: &Path) {
        let mut left = vec![0f32; 44_100 * 20];
        for beat in 0..38 {
            for i in 0..2000 {
                left[22_050 * beat + 4410 + i] = (i as f32 * 0.09).sin() * (-(i as f32) / 400.0).exp();
            }
        }
        Audio { rate: 44_100, right: left.clone(), left }.write_ogg(path).unwrap();
    }

    fn wait(queue: &mut Queue, done: impl Fn(&Queue) -> bool) {
        let start = Instant::now();
        while !done(queue) {
            assert!(start.elapsed() < Duration::from_secs(30), "timed out");
            std::thread::sleep(Duration::from_millis(10));
            queue.update(None);
        }
    }

    fn idle(queue: &Queue) -> bool {
        queue.entries.iter().all(|e| !e.busy())
    }

    /// Stands in for yt-dlp: a playlist of a good song, a missing one and another good one.
    #[cfg(unix)]
    pub fn fake_downloader(dir: &Path) -> Downloader {
        use std::os::unix::fs::PermissionsExt;
        write_song(&dir.join("music.ogg"));
        image::RgbImage::from_pixel(320, 180, image::Rgb([200, 60, 60])).save(dir.join("thumbnail.png")).unwrap();
        let script = r#"#!/bin/sh
here=$(dirname "$0")
for last; do :; done
case "$*" in
*--flat-playlist*)
  case $last in
  *nothing*) echo "ERROR: no such playlist" >&2; exit 1 ;;
  esac
  for n in 1 2 3; do echo "{\"webpage_url\": \"https://example.com/$n\", \"title\": \"Band - Song $n\", \"playlist_title\": \"Pop/Punk\"}"; done
  exit ;;
esac
echo "$last" >> "$here/fetched"
if [ "$last" = https://example.com/2 ] && [ ! -e "$here/fixed" ]; then
  echo "ERROR: Video unavailable" >&2; exit 1
fi
if [ -e "$here/refusals" ]; then
  left=$(cat "$here/refusals")
  if [ "$left" -gt 0 ]; then
    echo $((left - 1)) > "$here/refusals"
    echo "ERROR: unable to download video data: HTTP Error 403: Forbidden" >&2; exit 1
  fi
fi
while [ "$1" != --output ]; do shift; done
cp "$here/music.ogg" "$(dirname "$2")/audio.ogg"
cp "$here/thumbnail.png" "$(dirname "$2")/audio.png"
echo "{\"title\": \"Band - Song ${last##*/} (Official Video)\"}"
"#;
        let program = dir.join("yt-dlp");
        std::fs::write(&program, script).unwrap();
        std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
        Downloader::with_program(program)
    }

    #[cfg(unix)]
    #[test]
    fn gets_songs_from_links() {
        let dir = scratch("links");
        let pack = dir.join("Songs/Web");
        let mut queue = Queue::with_downloader(fake_downloader(&dir), || {});
        let link = "https://example.com/playlist";
        queue.add_link(link, Place::Chosen);
        queue.add_link(link, Place::Chosen);
        assert_eq!(queue.entries.len(), 1, "the same link was added twice");
        wait(&mut queue, |q| q.entries.len() == 3 && idle(q));
        let states: Vec<State> = queue.entries.iter().map(|e| e.state.clone()).collect();
        assert_eq!(states, [State::Ready, State::Failed("Video unavailable".into()), State::Ready]);
        assert_eq!((queue.entries[2].tags.artist.as_str(), queue.entries[2].tags.title.as_str()), ("Band", "Song 3"));

        queue.make_all(&pack);
        wait(&mut queue, idle);
        assert!(pack.join("Band - Song 1/song.sm").exists() && pack.join("Band - Song 3/song.ogg").exists());
        assert!(!pack.join("Band - Song 2").exists());
        let sm = std::fs::read_to_string(pack.join("Band - Song 1/song.sm")).unwrap();
        assert!(sm.contains("#BANNER:banner.jpg;") && sm.contains("#BACKGROUND:background.jpg;"));
        assert_eq!(image::image_dimensions(pack.join("Band - Song 1/banner.jpg")).unwrap(), (1024, 320));

        // Adding the playlist again only gets what failed.
        std::fs::write(dir.join("fixed"), "").unwrap();
        queue.add_link(link, Place::Chosen);
        wait(&mut queue, |q| q.entries.len() == 3 && idle(q));
        assert!(queue.entries.iter().all(|e| !e.unfetched()));
        assert_eq!(std::fs::read_to_string(dir.join("fetched")).unwrap().lines().count(), 4);

        // A song the list didn't name well is still recognised once it's downloaded.
        let job = |link: Option<&str>| Job {
            id: 0,
            source: dir.join("music.ogg"),
            pack: pack.clone(),
            tags: Tags {
                title: "Song 1 (Album Version)".into(),
                artist: "Band".into(),
                link: link.map(String::from),
                ..Default::default()
            },
            settings: Settings::default(),
            ours: None,
            home: None,
            replace: false,
            wanted: Weak::new(),
        };
        assert!(matches!(run(job(Some("https://example.com/new"))).unwrap(), Outcome::Kept(Existing::Current)));
        assert!(!pack.join("Band - Song 1 (Album Version)").exists());

        // Another time, the list is checked against the mix before downloading.
        // Song 2 was never made, and a song known by its link may be renamed.
        std::fs::rename(pack.join("Band - Song 3"), pack.join("My favourite")).unwrap();
        let sm = std::fs::read_to_string(pack.join("My favourite/song.sm")).unwrap();
        std::fs::remove_file(dir.join("fetched")).unwrap();
        let mut later = Queue::with_downloader(fake_downloader(&dir), || {});
        later.add_link(link, Place::Chosen);
        let start = Instant::now();
        while later.entries.len() != 3 || !idle(&later) {
            assert!(start.elapsed() < Duration::from_secs(30), "stuck");
            later.update(Some(&pack));
            std::thread::sleep(Duration::from_millis(10));
        }
        let there = State::AlreadyThere(Existing::Current);
        let states: Vec<State> = later.entries.iter().map(|e| e.state.clone()).collect();
        assert_eq!(states, [there.clone(), State::Ready, there]);
        let fetched = || std::fs::read_to_string(dir.join("fetched")).unwrap();
        assert_eq!(fetched().lines().collect::<Vec<_>>(), ["https://example.com/2"]);
        // Replacing downloads just those, and keeps each in its own folder.
        for id in later.replaceable() {
            later.make(id, &pack, true);
        }
        let start = Instant::now();
        while later.entries.iter().filter(|e| e.state == State::Done).count() != 2 {
            assert!(start.elapsed() < Duration::from_secs(60), "stuck");
            for id in later.update(Some(&pack)) {
                assert!(later.finish_replacing(id));
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(fetched().lines().count(), 3);
        assert!(pack.join("My favourite/song.sm").exists() && !pack.join("Band - Song 3").exists());
        assert_eq!(std::fs::read_to_string(pack.join("My favourite/song.sm")).unwrap(), sm);
        drop(later);

        queue.add_link("https://example.com/nothing", Place::Chosen);
        wait(&mut queue, idle);
        assert_eq!(queue.entries[3].state, State::Failed("no such playlist".into()));

        // Closing the app deletes the downloads.
        let download = queue.entries[0].source.clone();
        assert!(download.exists());
        drop(queue);
        assert!(!download.exists());

        let mut stopped = Queue::with_downloader(fake_downloader(&dir), || {});
        stopped.add_link(link, Place::Chosen);
        stopped.stop_downloads();
        std::thread::sleep(Duration::from_millis(300));
        stopped.update(None);
        assert!(stopped.entries.is_empty(), "a stopped link came back");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[cfg(unix)]
    #[test]
    fn keeps_trying_when_refused() {
        let dir = scratch("refused");
        std::fs::write(dir.join("fixed"), "").unwrap();
        let tries = || std::fs::read_to_string(dir.join("fetched")).unwrap().lines().count();

        // Turned away often, spread over three songs: all arrive in the end.
        std::fs::write(dir.join("refusals"), "15").unwrap();
        let mut queue = Queue::with_downloader(fake_downloader(&dir), || {});
        queue.add_link("https://example.com/playlist", Place::Chosen);
        wait(&mut queue, |q| q.entries.len() == 3 && idle(q));
        assert!(queue.entries.iter().all(|e| e.state == State::Ready), "a song was given up on");
        assert_eq!(tries(), 18);
        let first: Vec<String> =
            std::fs::read_to_string(dir.join("fetched")).unwrap().lines().take(3).map(String::from).collect();
        assert_eq!(
            first.len(),
            first.iter().collect::<std::collections::HashSet<_>>().len(),
            "one song held up the rest"
        );

        // Never let in: it stops, and says why.
        std::fs::write(dir.join("refusals"), "9999").unwrap();
        std::fs::remove_file(dir.join("fetched")).unwrap();
        let mut queue = Queue::with_downloader(fake_downloader(&dir), || {});
        queue.add_link("https://example.com/playlist", Place::Chosen);
        wait(&mut queue, |q| q.entries.len() == 3 && idle(q));
        assert!(queue.entries.iter().all(|e| matches!(&e.state, State::Failed(why) if why.contains("403"))));
        assert_eq!(tries(), 3 * TRIES as usize);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn makes_edits_and_protects_songs() {
        let dir = scratch("flow");
        let (music, pack) = (dir.join("music"), dir.join("Songs/My Mix"));
        std::fs::create_dir_all(music.join("more")).unwrap();
        write_song(&music.join("Band - One.ogg"));
        write_song(&music.join("more/Band - Two.ogg"));
        std::fs::write(music.join("Band - Broken.mp3"), "not music").unwrap();
        std::fs::write(music.join("notes.txt"), "ignored").unwrap();

        let mut queue = Queue::new(|| {});
        queue.add(vec![music.clone()], Place::Chosen);
        wait(&mut queue, |q| q.entries.len() == 3);
        queue.add(vec![music.clone()], Place::Chosen);
        std::thread::sleep(Duration::from_millis(200));
        queue.update(None);
        assert_eq!(queue.entries.len(), 3, "the same files were added twice");

        queue.make_all(&pack);
        wait(&mut queue, idle);
        let at = |q: &Queue, title: &str| q.entries.iter().position(|e| e.tags.title == title).unwrap();
        assert!(matches!(queue.entries[at(&queue, "Broken")].state, State::Failed(_)));
        let one = at(&queue, "One");
        assert_eq!(queue.entries[one].state, State::Done);
        assert_eq!(queue.entries[one].made.as_ref().unwrap().bpm, 120.0);
        assert!(!queue.entries[one].wants_making(&pack));

        // Retitling and changing speed moves the folder instead of leaving two.
        queue.entries[one].tags.title = "Uno".into();
        queue.entries[one].settings.speed = Speed::Half;
        assert!(queue.entries[one].wants_making(&pack));
        let id = queue.entries[one].id;
        queue.make(id, &pack, false);
        wait(&mut queue, idle);
        assert_eq!(queue.entries[one].made.as_ref().unwrap().bpm, 60.0);
        assert!(pack.join("Band - Uno/song.sm").exists() && !pack.join("Band - One").exists());

        // Finished songs aren't picked up as new music.
        assert!(find_songs(vec![pack.clone()]).is_empty());

        // A fresh session must not overwrite what's already in the mix.
        let mut later = Queue::new(|| {});
        later.add(vec![music.join("more")], Place::Chosen);
        wait(&mut later, |q| q.entries.len() == 1);
        std::fs::write(pack.join("Band - Two/song.sm"), "edited by hand").unwrap();
        let read = || std::fs::read_to_string(pack.join("Band - Two/song.sm")).unwrap();
        later.make_all(&pack);
        wait(&mut later, idle);
        assert_eq!(
            (later.entries[0].state.clone(), read().as_str()),
            (State::AlreadyThere(Existing::Edited), "edited by hand")
        );
        assert!(later.replaceable().is_empty(), "an edited song was offered for replacing");
        assert!(!later.entries[0].wants_making(&pack));
        let id = later.entries[0].id;
        later.make(id, &pack, true);
        wait(&mut later, idle);
        assert_eq!(later.entries[0].state, State::Done);
        assert!(read().contains("#TITLE:Two;"));
        let saved: Vec<PathBuf> = std::fs::read_dir(backups().unwrap().join("My Mix"))
            .unwrap()
            .map(|e| e.unwrap().path().join("song.sm"))
            .filter(|p| std::fs::read_to_string(p).unwrap() == "edited by hand")
            .collect();
        assert_eq!(saved.len(), 1, "the edited steps weren't backed up");

        // One we made ourselves is offered.
        let mut again = Queue::new(|| {});
        again.add(vec![music.join("more")], Place::Chosen);
        wait(&mut again, |q| q.entries.len() == 1);
        again.make_all(&pack);
        wait(&mut again, idle);
        assert_eq!(again.replaceable(), [again.entries[0].id]);

        // A whole mix can be made again from its own folders, keeping fixes and art.
        let uno = pack.join("Band - Uno");
        let sm = std::fs::read_to_string(uno.join("song.sm")).unwrap();
        std::fs::write(uno.join("art.png"), "art").unwrap();
        std::fs::write(uno.join("song.sm"), sm.replace("#BANNER:;", "#BANNER:art.png;")).unwrap();
        let music = std::fs::read(uno.join("song.ogg")).unwrap();
        let mut remade = Queue::new(|| {});
        remade.remake(std::slice::from_ref(&uno), &pack, false);
        wait(&mut remade, idle);
        assert_eq!(remade.entries[0].state, State::Done);
        assert_eq!(remade.entries[0].made.as_ref().unwrap().bpm, 60.0, "its corrected speed was lost");
        assert!(std::fs::read_to_string(uno.join("song.sm")).unwrap().contains("#BANNER:art.png;"));
        assert_eq!(std::fs::read(uno.join("song.ogg")).unwrap(), music, "the music was squeezed again");
        assert_eq!(existing_song(&uno), Some(Existing::Current));
        let _ = std::fs::remove_dir_all(backups().unwrap().join("My Mix"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
