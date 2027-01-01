//! The songs being worked on, and the threads that do it.

use crate::maker::{self, Made, Maker, Settings, Source, Stop};
use anyhow::{Context, Result};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, RecvTimeoutError, Sender, channel};
use std::sync::{Arc, Mutex, Weak};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
use stepmaker::pack::{Pack, Song};
use stepmaker::repo::{Item, Listing};
use stepmaker::{Downloader, TRIES, Tags, Track, back_up, folder_name, may_pass, pause_after, same_page};
use stepmaker::{Existing, Shelf, existing_song, note_origin};
use tempfile::TempDir;

/// The pages songs somebody already has are from, and where those songs are.
pub type Links = HashMap<String, PathBuf>;

/// Where songs go that aren't in any mix.
pub const UNSORTED: &str = "Unsorted";
/// A mix whose name isn't known yet.
pub const NEW_MIX: &str = "New mix";

/// A song that's being made or added.
pub struct Entry {
    pub id: usize,
    /// The mix it goes in.
    pub mix: PathBuf,
    /// Its sound files, of which there are none while a link is still being downloaded.
    pub source: Source,
    link: Option<Link>,
    /// Set if the steps are there already, and only the music is needed.
    recipe: Option<Recipe>,
    pub settings: Settings,
    pub state: State,
    pub made: Option<Made>,
    /// The finished song this is about, if there is one.
    home: Option<PathBuf>,
    /// May that be replaced?
    replace: bool,
    stop: Stop,
    /// Gone once the entry is removed or stopped, which cancels its download.
    alive: Arc<()>,
}

#[derive(Clone)]
struct Link {
    url: String,
    /// Is this one song, or a link whose songs still have to be looked up?
    is_song: bool,
    /// Does its playlist get a mix of its own?
    own_mix: bool,
}

/// A song that somebody shared.
#[derive(Clone)]
struct Recipe {
    /// Not there yet when it's still in its repository.
    song: Option<Arc<Song>>,
    from: Option<(Arc<Listing>, Item)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    /// Waiting for something that has to be there before anything can be made.
    Ready,
    Waiting,
    /// Looking up a link, or downloading its song.
    Fetching,
    /// The download failed and gets another go soon: which try that will be.
    Retrying(u32),
    /// What's happening, and how much is done from 0 to 1.
    Working(String, f32),
    Done,
    /// The song was there already, so it was left alone.
    AlreadyThere,
    /// Stopped by hand.
    Stopped,
    Failed(String),
}

impl Entry {
    pub fn busy(&self) -> bool {
        matches!(self.state, State::Waiting | State::Fetching | State::Retrying(_) | State::Working(..))
    }

    /// Is it still going to be worked on?
    pub fn unfinished(&self) -> bool {
        self.busy() || self.state == State::Ready
    }

    /// Could it work another time?
    pub fn failed(&self) -> bool {
        matches!(self.state, State::Failed(_) | State::Stopped)
    }

    /// Is there no audio yet?
    fn unfetched(&self) -> bool {
        self.source.audio.is_empty()
    }

    /// Is somebody's own music all that's missing?
    pub fn needs_music(&self) -> bool {
        self.recipe.as_ref().is_some_and(|r| r.song.is_some()) && matches!(self.state, State::Failed(_))
    }

    /// The finished song it's about.
    pub fn folder(&self) -> Option<&Path> {
        self.made.as_ref().map(|m| m.folder.as_path()).or(self.home.as_deref())
    }

    /// Is it this song from a repository?
    pub fn is_from(&self, origin: &str) -> bool {
        self.recipe.as_ref().and_then(|r| r.from.as_ref()).is_some_and(|(l, i)| l.origin(i) == origin)
    }

    /// From 0 to 1.
    fn done(&self) -> f32 {
        match &self.state {
            // Getting a song takes much less time than making it.
            State::Working(_, part) => 0.1 + 0.9 * part,
            _ if !self.unfinished() => 1.0,
            _ if self.unfetched() => 0.0,
            _ => 0.1,
        }
    }
}

/// How the whole list is doing.
#[derive(Debug, Default, PartialEq)]
pub struct Sum {
    pub all: usize,
    pub settled: usize,
    /// From 0 to 1.
    pub done: f32,
}

struct Job {
    id: usize,
    source: Source,
    mix: PathBuf,
    settings: Settings,
    recipe: Option<Recipe>,
    home: Option<PathBuf>,
    replace: bool,
    stop: Stop,
}

/// Is yt-dlp being installed?
#[derive(PartialEq)]
enum Install {
    Idle,
    Running,
}

/// A song to download.
struct Errand {
    id: usize,
    downloader: Downloader,
    url: Option<String>,
    recipe: Option<Recipe>,
    /// Look whether the song is there already, once it's known what it is.
    links: Option<Arc<Links>>,
    alive: Weak<()>,
    /// Which try this is, counted from 1.
    attempt: u32,
}

impl Errand {
    /// Find out what the song is, if that's only known by its repository. True if it's there already.
    fn look(&mut self, tell: &impl Fn(Event)) -> Result<bool> {
        let Some(recipe) = &mut self.recipe else { return Ok(false) };
        if let (None, Some((listing, item))) = (&recipe.song, &recipe.from) {
            let pack = Pack::read(&listing.fetch(item).context("couldn't get it from its repo")?)?;
            let song = Arc::new(pack.songs.into_iter().next().context("there's no song in that file")?);
            recipe.song = Some(song.clone());
            tell(Event::Known(self.id, song));
        }
        let Some(song) = &recipe.song else { return Ok(false) };
        self.url = song.link.clone();
        let link = self.url.as_deref().map(same_page);
        if let Some(folder) = link.and_then(|l| self.links.as_ref()?.get(&l).cloned()).filter(|f| f.is_dir()) {
            if let Some((listing, item)) = &recipe.from {
                // To know it again without its file. Songs we didn't make can't be marked, which is fine.
                let _ = note_origin(&folder, &listing.origin(item), &item.version);
            }
            tell(Event::There(self.id, folder));
            return Ok(true);
        }
        Ok(false)
    }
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
        let result = match errand.look(&tell) {
            Ok(true) => continue,
            Ok(false) => match (folder, &errand.url) {
                (Some(folder), Some(url)) => errand.downloader.fetch(url, folder),
                (_, None) => Err(anyhow::anyhow!("it has no link, so pick the music yourself")),
                (None, _) => Err(anyhow::anyhow!("couldn't make a download folder")),
            },
            Err(why) => Err(why),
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
    if may_pass(error) { format!("{error:#} (tried {TRIES} times)") } else { format!("{error:#}") }
}

enum Event {
    Installed(Result<Downloader, String>),
    Listed(usize, Result<Vec<Track>, String>),
    Fetching(usize),
    Known(usize, Arc<Song>),
    There(usize, PathBuf),
    Retrying(usize, u32),
    Fetched(usize, Result<(PathBuf, Box<Tags>), String>),
    Found(Box<Source>, Settings, PathBuf),
    /// Songs from a file somebody shared.
    Shared(Pack, PathBuf),
    /// A file that isn't any use, and why.
    Useless(PathBuf, String, PathBuf),
    /// A finished song that's to be made again.
    Opened(PathBuf, Result<Box<(Source, Settings)>, String>),
    /// About making a song, unless that was stopped in the meantime.
    Working(usize, Stop, String, f32),
    Finished(usize, Stop, Result<Outcome, String>),
}

enum Outcome {
    Made(Made),
    /// There was a song already, and it was left alone.
    Kept(PathBuf),
}

pub struct Queue {
    pub entries: Vec<Entry>,
    /// Is something missing that has to be there before songs can be made?
    held: bool,
    /// For songs to make, and for ones that only need putting together.
    /// Gone when closing, which ends the workers.
    jobs: Option<(Sender<Job>, Sender<Job>)>,
    workers: Vec<JoinHandle<()>>,
    errands: Sender<Errand>,
    downloader: Downloader,
    install: Install,
    links: Arc<Links>,
    events: Receiver<Event>,
    report: Sender<Event>,
    /// Called from worker threads when there is news.
    wake: Arc<dyn Fn() + Send + Sync>,
    next_id: usize,
    /// Mixes with a song that changed since the last look.
    pub changed: Vec<PathBuf>,
    /// Mixes that turned out to be called something else: from and to.
    pub renamed: Vec<(PathBuf, PathBuf)>,
    /// The first song added since there was last nothing to do.
    batch: usize,
    /// Was something stopped by hand?
    pub stopped: bool,
    /// Where downloads are kept so songs can be made again. Deleted with the queue.
    _downloads: Option<TempDir>,
}

impl Queue {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Queue {
        Queue::with(Downloader::new(), Arc::new(maker::make), wake)
    }

    pub fn with(downloader: Downloader, maker: Arc<Maker>, wake: impl Fn() + Send + Sync + 'static) -> Queue {
        let (report, events) = channel();
        let wake = Arc::new(wake) as Arc<dyn Fn() + Send + Sync>;
        let mut workers = vec![];
        let mut line = |count: usize| {
            let (jobs, inbox) = channel::<Job>();
            let inbox = Arc::new(Mutex::new(inbox));
            for _ in 0..count {
                let (inbox, report, wake, maker) = (inbox.clone(), report.clone(), wake.clone(), maker.clone());
                workers.push(std::thread::spawn(move || {
                    loop {
                        let Ok(job) = inbox.lock().unwrap().recv() else { return };
                        work(job, &*maker, &report, &*wake);
                    }
                }));
            }
            jobs
        };
        let jobs = (line(maker::workers()), line(1));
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
            held: false,
            jobs: Some(jobs),
            workers,
            errands,
            downloader,
            install: Install::Idle,
            links: Arc::default(),
            events,
            report,
            wake,
            next_id: 0,
            changed: vec![],
            renamed: vec![],
            batch: 0,
            stopped: false,
            _downloads: downloads,
        }
    }

    fn push(&mut self, mix: &Path, source: Source, link: Option<Link>, settings: Settings) -> usize {
        self.next_id += 1;
        let id = self.next_id;
        if !self.working() {
            self.batch = id;
        }
        self.entries.push(Entry {
            id,
            mix: mix.to_path_buf(),
            source,
            link,
            recipe: None,
            settings,
            state: State::Waiting,
            made: None,
            home: None,
            replace: false,
            stop: Stop::default(),
            alive: Arc::new(()),
        });
        id
    }

    pub fn entry(&self, id: usize) -> Option<&Entry> {
        self.entries.iter().find(|e| e.id == id)
    }

    fn change(&mut self, id: usize, change: impl FnOnce(&mut Entry)) {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) {
            change(entry);
        }
    }

    /// Start a new list, unless there's still work on this one.
    pub fn make_way(&mut self) {
        if !self.working() {
            self.entries.retain(|e| e.failed());
        }
    }

    pub fn working(&self) -> bool {
        self.entries.iter().any(Entry::unfinished)
    }

    /// Hold back songs that have to be made, or let them go.
    pub fn hold(&mut self, held: bool) {
        if std::mem::replace(&mut self.held, held) && !held {
            let ready: Vec<usize> = self.entries.iter().filter(|e| e.state == State::Ready).map(|e| e.id).collect();
            ready.into_iter().for_each(|id| self.make(id));
        }
    }

    /// Tell it what somebody already has.
    pub fn know(&mut self, links: Links) {
        self.links = Arc::new(links);
    }

    /// Add the song or playlist behind a link.
    pub fn add_link(&mut self, url: &str, mix: &Path) {
        self.look_up(url, mix, false);
    }

    /// Make a mix from a playlist, with its name. Until that's known, it's called `NEW_MIX`.
    pub fn add_playlist(&mut self, url: &str, songs: &Path) {
        self.look_up(url, &songs.join(NEW_MIX), true);
    }

    fn look_up(&mut self, url: &str, mix: &Path, own_mix: bool) {
        if self.make_room(url, mix) {
            let tags = Tags { title: url.into(), ..Default::default() };
            let link = Link { url: url.into(), is_song: false, own_mix };
            let id = self.push(mix, Source { audio: vec![], tags }, Some(link), Settings::default());
            self.fetch(id);
        }
    }

    /// Forget how it went with `url` in this mix before. False if it's still being worked on.
    fn make_room(&mut self, url: &str, mix: &Path) -> bool {
        let same = |e: &Entry| e.mix == mix && e.link.as_ref().is_some_and(|l| l.url == url);
        self.entries.retain(|e| !same(e) || e.unfinished());
        !self.entries.iter().any(same)
    }

    /// Add a song from a repository. One that's in `home` already is replaced.
    pub fn add_shared(&mut self, listing: &Arc<Listing>, item: &Item, mix: &Path, home: Option<PathBuf>) {
        let origin = listing.origin(item);
        self.entries.retain(|e| !e.is_from(&origin) || e.unfinished());
        if self.entries.iter().any(|e| e.is_from(&origin)) {
            return;
        }
        let (artist, title) = item.name.split_once(" - ").unwrap_or(("", &item.name));
        let tags = Tags { title: title.into(), artist: artist.into(), ..Default::default() };
        let id = self.push(mix, Source { audio: vec![], tags }, None, Settings::default());
        self.change(id, |e| {
            e.recipe = Some(Recipe { song: None, from: Some((listing.clone(), item.clone())) });
            (e.replace, e.home) = (home.is_some(), home);
        });
        self.fetch(id);
    }

    /// Add what's in a file that somebody shared.
    fn add_pack(&mut self, pack: Pack, mix: &Path) {
        for song in pack.songs {
            let tags = Tags { title: song.title.clone(), artist: song.artist.clone(), ..Default::default() };
            let home = mix.join(song.folder_name());
            let same =
                |e: &Entry| e.recipe.is_some() && e.mix == mix && folder_name(&e.source.tags) == folder_name(&tags);
            self.entries.retain(|e| !same(e) || e.unfinished());
            if self.entries.iter().any(same) {
                continue;
            }
            let id = self.push(mix, Source { audio: vec![], tags: tags.clone() }, None, Settings::default());
            if existing_song(&home).is_some() {
                self.change(id, |e| (e.home, e.state) = (Some(home), State::AlreadyThere));
                continue;
            }
            self.change(id, |e| e.recipe = Some(Recipe { song: Some(Arc::new(song)), from: None }));
            self.fetch(id);
        }
    }

    /// Look up or download what an entry needs.
    fn fetch(&mut self, id: usize) {
        let installed = self.downloader.is_installed();
        let links = self.links.clone();
        let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) else { return };
        entry.state = State::Waiting;
        if !installed {
            // It's fetched once the downloader is there.
            self.install_downloader();
            return;
        }
        if entry.link.as_ref().is_none_or(|l| l.is_song) {
            let _ = self.errands.send(Errand {
                id,
                downloader: self.downloader.clone(),
                url: entry.link.as_ref().map(|l| l.url.clone()),
                recipe: entry.recipe.clone(),
                links: (!entry.replace).then_some(links),
                alive: Arc::downgrade(&entry.alive),
                attempt: 1,
            });
            return;
        }
        entry.state = State::Fetching;
        let (url, alive) =
            (entry.link.as_ref().map(|l| l.url.clone()).unwrap_or_default(), Arc::downgrade(&entry.alive));
        let (downloader, report, wake) = (self.downloader.clone(), self.report.clone(), self.wake.clone());
        std::thread::spawn(move || {
            for attempt in 1.. {
                let result = downloader.list(&url);
                let again = attempt < TRIES && result.as_ref().is_err_and(may_pass);
                let event = match result {
                    Err(_) if again => Event::Retrying(id, attempt + 1),
                    result => Event::Listed(id, result.map_err(|e| explain(&e))),
                };
                if alive.strong_count() == 0 {
                    return;
                }
                let _ = report.send(event);
                wake();
                if !again {
                    return;
                }
                std::thread::sleep(pause(attempt));
            }
        });
    }

    /// Swap a looked-up link for the songs it leads to. Songs that the mix
    /// already has are pointed out instead of downloaded.
    fn expand(&mut self, id: usize, tracks: Vec<Track>) {
        let Some(at) = self.entries.iter().position(|e| e.id == id && e.busy()) else { return };
        let Entry { mut mix, link, .. } = self.entries.remove(at);
        if link.is_some_and(|l| l.own_mix) {
            let name =
                tracks.iter().find_map(|t| t.playlist.as_deref()).filter(|n| n.chars().any(char::is_alphanumeric));
            let named = mix.with_file_name(name.map_or(UNSORTED.into(), stepmaker::file_name));
            self.renamed.push((mix, named.clone()));
            mix = named;
        }
        let shelf = Shelf::new(&mix);
        for track in tracks {
            if !self.make_room(&track.url, &mix) {
                continue;
            }
            let there = shelf.find(&track).map(|(folder, _)| folder.to_path_buf());
            if let Some(home) = &there {
                // Never have two entries for the same finished song.
                let same = |e: &Entry| e.folder() == Some(home);
                self.entries.retain(|e| e.busy() || !same(e));
                if self.entries.iter().any(same) {
                    continue;
                }
            }
            let tags = Tags { title: track.title, artist: track.artist, ..Default::default() };
            let link = Link { url: track.url, is_song: true, own_mix: false };
            let id = self.push(&mix, Source { audio: vec![], tags }, Some(link), Settings::default());
            match there {
                Some(home) => self.change(id, |e| (e.home, e.state) = (Some(home), State::AlreadyThere)),
                None => self.fetch(id),
            }
        }
    }

    /// Install yt-dlp in the background.
    fn install_downloader(&mut self) {
        if self.install == Install::Running {
            return;
        }
        self.install = Install::Running;
        let (report, wake) = (self.report.clone(), self.wake.clone());
        std::thread::spawn(move || {
            let _ = report.send(Event::Installed(Downloader::install().map_err(|e| format!("{e:#}"))));
            wake();
        });
    }

    /// Stop everything that isn't finished.
    pub fn stop(&mut self) {
        self.stopped = true;
        for entry in self.entries.iter_mut().filter(|e| e.unfinished()) {
            halt(entry);
        }
    }

    /// Stop one song.
    pub fn stop_one(&mut self, id: usize) {
        self.stopped = true;
        self.change(id, halt);
    }

    pub fn forget(&mut self, id: usize) {
        self.change(id, |e| e.stop.stop());
        self.entries.retain(|e| e.id != id);
    }

    /// Add files, any songs inside folders, and songs that somebody shared.
    pub fn add(&self, paths: Vec<PathBuf>, mix: &Path) {
        let (report, wake, mix) = (self.report.clone(), self.wake.clone(), mix.to_path_buf());
        std::thread::spawn(move || {
            let (packs, music): (Vec<PathBuf>, Vec<PathBuf>) =
                all_files(paths).into_iter().partition(|p| Pack::is_pack(p));
            for file in packs {
                let _ = report.send(match Pack::open(&file) {
                    Ok(pack) => Event::Shared(pack, mix.clone()),
                    Err(why) => Event::Useless(file, format!("{why:#}"), mix.clone()),
                });
                wake();
            }
            for (source, settings) in maker::find_songs(music) {
                let _ = report.send(Event::Found(Box::new(source), settings, mix.clone()));
                wake();
            }
        });
    }

    /// Take in what the worker threads have done. `prepare` sets how new songs are made.
    pub fn update(&mut self, prepare: impl Fn(&mut Settings)) {
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::Found(source, mut settings, mix) => {
                    let same = |e: &Entry| e.mix == mix && e.source.audio == source.audio;
                    self.entries.retain(|e| !same(e) || e.unfinished());
                    if !self.entries.iter().any(same) {
                        prepare(&mut settings);
                        let id = self.push(&mix, *source, None, settings);
                        self.make(id);
                    }
                }
                Event::Shared(pack, mix) => self.add_pack(pack, &mix),
                Event::Useless(file, why, mix) => {
                    let title = file.file_name().unwrap_or_default().to_string_lossy().into_owned();
                    let source = Source { audio: vec![file], tags: Tags { title, ..Default::default() } };
                    let id = self.push(&mix, source, None, Settings::default());
                    self.change(id, |e| e.state = State::Failed(why));
                }
                Event::Installed(result) => {
                    self.install = Install::Idle;
                    let waiting = |e: &&Entry| e.unfetched() && e.state == State::Waiting;
                    let waiting: Vec<usize> = self.entries.iter().filter(waiting).map(|e| e.id).collect();
                    match result {
                        Ok(downloader) => {
                            self.downloader = downloader;
                            waiting.into_iter().for_each(|id| self.fetch(id));
                        }
                        Err(why) => {
                            for id in waiting {
                                self.change(id, |e| e.state = State::Failed(format!("couldn't get yt-dlp: {why}")));
                            }
                        }
                    }
                }
                Event::Listed(id, Ok(tracks)) => self.expand(id, tracks),
                Event::Known(id, song) => self.change(id, |e| {
                    (e.source.tags.title, e.source.tags.artist) = (song.title.clone(), song.artist.clone());
                    if let Some(recipe) = &mut e.recipe {
                        recipe.song = Some(song);
                    }
                }),
                // Whatever was stopped stays that way.
                Event::Retrying(id, attempt) => self.change_busy(id, |e| e.state = State::Retrying(attempt)),
                Event::Fetching(id) => self.change_busy(id, |e| e.state = State::Fetching),
                Event::There(id, home) => {
                    self.changed.extend(home.parent().map(Path::to_path_buf));
                    self.change_busy(id, |e| (e.home, e.state) = (Some(home), State::AlreadyThere));
                }
                Event::Fetched(id, Ok((file, mut tags))) => {
                    self.change_busy(id, |e| {
                        if e.recipe.is_some() {
                            // What it's called is settled.
                            std::mem::swap(&mut tags.title, &mut e.source.tags.title);
                            std::mem::swap(&mut tags.artist, &mut e.source.tags.artist);
                        } else {
                            prepare(&mut e.settings);
                        }
                        (e.source, e.state) = (Source { audio: vec![file], tags: *tags }, State::Ready);
                    });
                    if self.entry(id).is_some_and(|e| e.state == State::Ready) {
                        self.make(id);
                    }
                }
                Event::Listed(id, Err(why)) | Event::Fetched(id, Err(why)) => {
                    self.change_busy(id, |e| e.state = State::Failed(why));
                }
                // It may have been too late to stop it.
                Event::Finished(id, _, Ok(Outcome::Made(made))) => {
                    self.changed.extend(made.folder.parent().map(Path::to_path_buf));
                    self.change(id, |e| (e.state, e.made) = (State::Done, Some(made)));
                }
                Event::Working(_, stop, ..) | Event::Finished(_, stop, _) if stop.is_stopped() => {}
                Event::Working(id, _, what, done) => self.change(id, |e| e.state = State::Working(what, done)),
                Event::Finished(id, _, Ok(Outcome::Kept(home))) => {
                    self.change(id, |e| (e.home, e.state) = (Some(home), State::AlreadyThere));
                }
                Event::Finished(id, _, Err(why)) => self.change(id, |e| e.state = State::Failed(why)),
                Event::Opened(folder, result) => self.make_again(folder, result),
            }
        }
    }

    fn change_busy(&mut self, id: usize, change: impl FnOnce(&mut Entry)) {
        self.change(id, |e| {
            if e.busy() {
                change(e);
            }
        });
    }

    /// Try one that failed again.
    pub fn retry(&mut self, id: usize) {
        if !self.working() {
            self.batch = id;
        }
        let Some(entry) = self.entries.iter_mut().find(|e| e.id == id && e.failed()) else { return };
        (entry.alive, entry.stop) = (Arc::new(()), Stop::default());
        if entry.recipe.is_some() {
            // The music may have been the wrong one.
            entry.source.audio.clear();
        }
        if entry.unfetched() { self.fetch(id) } else { self.make(id) }
    }

    /// Use this music for a shared song.
    pub fn give(&mut self, id: usize, file: PathBuf) {
        if !self.working() {
            self.batch = id;
        }
        self.change(id, |e| {
            let named = std::mem::take(&mut e.source.tags);
            let tags = Tags { title: named.title, artist: named.artist, ..Tags::read(&file) };
            (e.source, e.stop) = (Source { audio: vec![file], tags }, Stop::default());
        });
        self.make(id);
    }

    /// Make a song, or put it together.
    fn make(&mut self, id: usize) {
        let held = self.held;
        let Some((jobs, quick)) = self.jobs.clone() else { return };
        self.change(id, |e| {
            if held && e.recipe.is_none() {
                e.state = State::Ready;
                return;
            }
            e.state = State::Waiting;
            let _ = if e.recipe.is_some() { quick } else { jobs }.send(Job {
                id,
                source: e.source.clone(),
                mix: e.mix.clone(),
                settings: e.settings.clone(),
                recipe: e.recipe.clone(),
                home: e.home.clone(),
                replace: e.replace,
                stop: e.stop.clone(),
            });
        });
    }

    /// Make finished songs again with what they were made with.
    pub fn remake(&mut self, folders: Vec<PathBuf>) {
        self.make_way();
        let (report, wake) = (self.report.clone(), self.wake.clone());
        std::thread::spawn(move || {
            for folder in folders {
                let song = maker::reopen(&folder).map(Box::new).map_err(|e| format!("{e:#}"));
                let _ = report.send(Event::Opened(folder, song));
                wake();
            }
        });
    }

    /// Make a finished song again like this.
    pub fn make_again(&mut self, folder: PathBuf, song: Result<Box<(Source, Settings)>, String>) {
        self.entries.retain(|e| e.busy() || e.folder() != Some(&folder));
        let Some(mix) = folder.parent().filter(|_| !self.entries.iter().any(|e| e.folder() == Some(&folder))) else {
            return;
        };
        let title = || folder.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let (source, settings, why) = match song {
            Ok(song) => (song.0, song.1, None),
            Err(why) => {
                let tags = Tags { title: title(), ..Default::default() };
                (Source { audio: vec![folder.clone()], tags }, Settings::default(), Some(why))
            }
        };
        let id = self.push(mix, source, None, settings);
        self.change(id, |e| (e.home, e.replace) = (Some(folder.clone()), true));
        match why {
            Some(why) => self.change(id, |e| e.state = State::Failed(why)),
            None => self.make(id),
        }
    }

    /// A mix is called something else from now on.
    pub fn rename(&mut self, from: &Path, to: &Path) {
        self.entries.retain(|e| e.mix != from || (e.failed() && e.home.is_none()));
        self.entries.iter_mut().filter(|e| e.mix == from).for_each(|e| e.mix = to.to_path_buf());
    }

    /// Is anything going on in this mix?
    pub fn busy_in(&self, mix: &Path) -> bool {
        self.entries.iter().any(|e| e.unfinished() && (e.mix == mix || e.folder().and_then(Path::parent) == Some(mix)))
    }

    pub fn sum(&self) -> Sum {
        let batch = || self.entries.iter().filter(|e| e.id >= self.batch);
        let all = batch().count();
        Sum {
            all,
            settled: batch().filter(|e| !e.unfinished()).count(),
            done: batch().map(Entry::done).sum::<f32>() / all.max(1) as f32,
        }
    }

    /// What isn't finished, to go on with next time.
    pub fn unfinished(&self) -> String {
        let plain = |text: &str| text.replace(['\t', '\n', '\r'], " ");
        let mut lines = String::new();
        for entry in self.entries.iter().filter(|e| e.unfinished() && !e.replace) {
            let mix = entry.mix.display();
            let from = entry.recipe.as_ref().map(|r| r.from.as_ref());
            lines += &match (from, &entry.link) {
                (Some(Some((listing, item))), _) => format!("repo\t{}\t{}\t{mix}\n", listing.repo.id(), item.path),
                (Some(None), _) => continue,
                (None, Some(Link { url, is_song: false, own_mix })) => {
                    format!("{}\t{url}\t{mix}\n", if *own_mix { "playlist" } else { "list" })
                }
                (None, Some(Link { url, is_song: true, .. })) => {
                    let (title, artist) = (plain(&entry.source.tags.title), plain(&entry.source.tags.artist));
                    format!("song\t{url}\t{mix}\t{title}\t{artist}\n")
                }
                (None, None) => match maker::came_from(&entry.source) {
                    Some(path) => format!("file\t{}\t{mix}\n", path.display()),
                    None => continue,
                },
            };
        }
        lines
    }

    /// Go on with what `unfinished` noted down.
    pub fn resume(&mut self, lines: &str, repos: &[Arc<Listing>]) {
        for line in lines.lines() {
            match line.split('\t').collect::<Vec<_>>()[..] {
                ["list", url, mix] => self.add_link(url, Path::new(mix)),
                ["playlist", url, mix] => self.look_up(url, Path::new(mix), true),
                // From older versions.
                ["link", url, songs] => self.add_playlist(url, Path::new(songs)),
                ["song", url, mix, title, artist] if self.make_room(url, Path::new(mix)) => {
                    let tags = Tags { title: title.into(), artist: artist.into(), ..Default::default() };
                    let link = Link { url: url.into(), is_song: true, own_mix: false };
                    let source = Source { audio: vec![], tags };
                    let id = self.push(Path::new(mix), source, Some(link), Settings::default());
                    self.fetch(id);
                }
                ["file", path, mix] => self.add(vec![path.into()], Path::new(mix)),
                ["repo", repo, path, mix] => {
                    let listing = repos.iter().find(|l| l.repo.id() == repo);
                    if let Some((listing, item)) =
                        listing.and_then(|l| Some((l, l.items.iter().find(|i| i.path == path)?)))
                    {
                        self.add_shared(listing, item, Path::new(mix), None);
                    }
                }
                _ => {}
            }
        }
    }
}

fn halt(entry: &mut Entry) {
    entry.stop.stop();
    (entry.state, entry.alive) = (State::Stopped, Arc::new(()));
}

/// Closing ends the work too, instead of leaving it running unseen.
impl Drop for Queue {
    fn drop(&mut self) {
        self.entries.iter().for_each(|e| e.stop.stop());
        self.jobs = None;
        let start = Instant::now();
        while maker::CAN_STOP
            && self.workers.iter().any(|w| !w.is_finished())
            && start.elapsed() < Duration::from_secs(5)
        {
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

/// Files as they are, and for folders with shared songs in them, those.
fn all_files(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut all = vec![];
    for path in paths {
        if path.is_dir() {
            let inside = std::fs::read_dir(&path).into_iter().flatten().flatten().map(|e| e.path());
            let mut packs: Vec<PathBuf> = inside.filter(|p| Pack::is_pack(p)).collect();
            packs.sort();
            all.extend(packs);
        }
        all.push(path);
    }
    all
}

fn work(job: Job, maker: &Maker, report: &Sender<Event>, wake: &(dyn Fn() + Send + Sync)) {
    let (id, stop) = (job.id, job.stop.clone());
    if stop.is_stopped() {
        return;
    }
    let tell = |event| {
        let _ = report.send(event);
        wake();
    };
    tell(Event::Working(id, stop.clone(), if job.recipe.is_some() { "adding" } else { maker::FIRST }.into(), 0.0));
    let mut progress = |what: String, done: f32| tell(Event::Working(id, stop.clone(), what, done));
    // One broken file must not take the whole queue down with it.
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| run(job, maker, &mut progress)))
        .unwrap_or_else(|_| Err(anyhow::anyhow!("something went wrong inside Stepmaker")));
    tell(Event::Finished(id, stop.clone(), result.map_err(|e| format!("{e:#}"))));
}

fn run(job: Job, maker: &Maker, tell: &mut dyn FnMut(String, f32)) -> Result<Outcome> {
    let tags = &job.source.tags;
    let mut target = job.home.clone().unwrap_or_else(|| job.mix.join(folder_name(tags)));
    if let (Some(link), false) = (&tags.link, target.exists()) {
        // A playlist doesn't always name the artist. Now it's known, look again.
        let track = Track { url: link.clone(), title: tags.title.clone(), artist: tags.artist.clone(), playlist: None };
        if let Some((folder, _)) = Shelf::new(&job.mix).find(&track) {
            target = folder.to_path_buf();
        }
    }
    if !job.replace && existing_song(&target).is_some() {
        return Ok(Outcome::Kept(target));
    }
    // What this very version made is easily made again.
    let ours = existing_song(&target) == Some(Existing::Current) && job.recipe.is_none();
    if job.replace && target.exists() && !ours {
        back_up(&target, &backups().context("there's no home folder to keep backups in")?)?;
    }
    let Some(recipe) = &job.recipe else {
        return maker(&job.source, &target, &job.settings, &job.stop, tell).map(Outcome::Made);
    };
    let song = recipe.song.as_ref().context("it isn't known what song this is")?;
    let music = job.source.audio.first().context("there's no music")?;
    song.put_together(music, tags, &target)?;
    if let Some((listing, item)) = &recipe.from {
        note_origin(&target, &listing.origin(item), &item.version)?;
    }
    Ok(Outcome::Made(Made { folder: target, missing: vec![] }))
}

/// Where replaced songs are kept.
pub fn backups() -> Option<PathBuf> {
    // Tests mustn't leave anything among the user's own backups.
    if cfg!(test) {
        return Some(std::env::temp_dir().join(format!("stepmaker-test-backups-{}", std::process::id())));
    }
    stepmaker::backup_folder()
}
