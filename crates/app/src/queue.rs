//! The list of songs and the threads that work through it.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex, Weak};
use stepmaker::{Difficulty, Downloader, Settings, Tags, Tempo, Track, folder_name, is_audio, make_song};
use tempfile::TempDir;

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
    /// What was asked for that time, to notice later edits.
    asked: Option<(Tags, Settings, PathBuf)>,
}

struct Link {
    url: String,
    /// Is this one song, or a link whose songs still have to be looked up?
    is_song: bool,
    /// Gone once the entry is removed, which cancels its download.
    alive: Arc<()>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Ready,
    Waiting,
    /// Looking up a link, or downloading its song.
    Fetching,
    Working,
    Done,
    /// The mix already has this song and we didn't make it, so it was left alone.
    AlreadyThere,
    Failed(String),
}

#[derive(Clone, Debug)]
pub struct Made {
    pub folder: PathBuf,
    pub bpm: f64,
    pub tempo: Tempo,
    /// Difficulty, level and number of steps.
    pub charts: Vec<(Difficulty, u32, usize)>,
}

impl Entry {
    pub fn busy(&self) -> bool {
        matches!(self.state, State::Waiting | State::Fetching | State::Working)
    }

    /// Is there no audio yet, because it comes from a link?
    pub fn unfetched(&self) -> bool {
        self.source.as_os_str().is_empty()
    }

    /// Has anything changed since it was last made?
    pub fn edited(&self, pack: &Path) -> bool {
        self.asked.as_ref().is_some_and(|(t, s, p)| *t != self.tags || p != pack || !same_settings(s, &self.settings))
    }

    /// Would "Make songs" do something with it?
    pub fn wants_making(&self, pack: &Path) -> bool {
        match self.state {
            State::Ready => true,
            State::Done | State::AlreadyThere | State::Failed(_) => self.edited(pack),
            State::Waiting | State::Fetching | State::Working => false,
        }
    }
}

fn same_settings(a: &Settings, b: &Settings) -> bool {
    a.bpm == b.bpm && a.speed == b.speed && a.shift_beats == b.shift_beats && a.nudge_ms == b.nudge_ms
}

struct Job {
    id: usize,
    source: PathBuf,
    pack: PathBuf,
    tags: Tags,
    settings: Settings,
    /// Where we put this song earlier, which is ours to replace.
    ours: Option<PathBuf>,
    replace: bool,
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
}

enum Event {
    Installed(Result<Downloader, String>),
    Listed(usize, Result<Vec<Track>, String>),
    Fetching(usize),
    Fetched(usize, Result<(PathBuf, Box<Tags>), String>),
    Found(PathBuf, Box<Tags>),
    Started(usize),
    Finished(usize, Result<Option<Made>, String>),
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
        // One download at a time, to go easy on the site.
        let (errands, inbox) = channel::<Errand>();
        let (news, nudge) = (report.clone(), wake.clone());
        let downloads = tempfile::Builder::new().prefix("stepmaker-").tempdir().ok();
        let folder = downloads.as_ref().map(|d| d.path().to_path_buf());
        std::thread::spawn(move || {
            for errand in inbox {
                if errand.alive.strong_count() == 0 {
                    continue;
                }
                let _ = news.send(Event::Fetching(errand.id));
                nudge();
                let result = match &folder {
                    Some(folder) => errand.downloader.fetch(&errand.url, folder).map_err(|e| format!("{e:#}")),
                    None => Err("couldn't make a download folder".into()),
                };
                let _ = news.send(Event::Fetched(errand.id, result.map(|(path, tags)| (path, Box::new(tags)))));
                nudge();
            }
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
            _downloads: downloads,
            install: Install::Idle,
        }
    }

    fn push(&mut self, source: PathBuf, link: Option<Link>, tags: Tags, state: State) -> usize {
        self.next_id += 1;
        let (settings, id) = (Settings::default(), self.next_id);
        self.entries.push(Entry { id, source, link, tags, settings, state, made: None, asked: None });
        id
    }

    /// Add the song or playlist behind a link. Adding it again retries what failed.
    pub fn add_link(&mut self, url: &str) {
        if !self.make_room(url) {
            return;
        }
        let tags = Tags { title: url.into(), ..Default::default() };
        let link = Link { url: url.into(), is_song: false, alive: Arc::new(()) };
        let id = self.push(PathBuf::new(), Some(link), tags, State::Waiting);
        self.fetch(id);
    }

    /// Forget an earlier failure to get `url`. False if it's already in the list.
    fn make_room(&mut self, url: &str) -> bool {
        let same = |e: &Entry| e.link.as_ref().is_some_and(|l| l.url == url);
        self.entries.retain(|e| !(same(e) && e.unfetched() && matches!(e.state, State::Failed(_))));
        !self.entries.iter().any(same)
    }

    /// Look up or download an entry's link.
    fn fetch(&mut self, id: usize) {
        let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) else { return };
        let Some(link) = &entry.link else { return };
        let url = link.url.clone();
        if link.is_song {
            entry.state = State::Waiting;
            let _ = self.errands.send(Errand {
                id,
                downloader: self.downloader.clone(),
                url,
                alive: Arc::downgrade(&link.alive),
            });
            return;
        }
        entry.state = State::Fetching;
        let (downloader, report, wake) = (self.downloader.clone(), self.report.clone(), self.wake.clone());
        std::thread::spawn(move || {
            let _ = report.send(Event::Listed(id, downloader.list(&url).map_err(|e| format!("{e:#}"))));
            wake();
        });
    }

    /// Swap a looked-up link for the songs it leads to.
    fn expand(&mut self, id: usize, tracks: Vec<Track>) {
        let Some(at) = self.entries.iter().position(|e| e.id == id) else { return };
        self.entries.remove(at);
        for track in tracks {
            if self.make_room(&track.url) {
                let tags = Tags { title: track.title, artist: track.artist, ..Default::default() };
                let link = Link { url: track.url, is_song: true, alive: Arc::new(()) };
                let id = self.push(PathBuf::new(), Some(link), tags, State::Waiting);
                self.fetch(id);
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
        self.entries.retain(|e| !(e.busy() && e.unfetched()));
    }

    /// Add files, and any songs inside folders, in the background.
    pub fn add(&self, paths: Vec<PathBuf>) {
        let (report, wake) = (self.report.clone(), self.wake.clone());
        std::thread::spawn(move || {
            for path in find_songs(paths) {
                let tags = Tags::read(&path);
                let _ = report.send(Event::Found(path, Box::new(tags)));
                wake();
            }
        });
    }

    /// Take in what the worker threads have done. Returns songs that are new.
    pub fn update(&mut self) -> Vec<usize> {
        let mut new = vec![];
        while let Ok(event) = self.events.try_recv() {
            match event {
                Event::Found(source, tags) => {
                    if self.entries.iter().any(|e| e.source == source) {
                        continue;
                    }
                    new.push(self.push(source, None, *tags, State::Ready));
                }
                Event::Installed(Ok(downloader)) => (self.downloader, self.install) = (downloader, Install::Idle),
                Event::Installed(Err(why)) => self.install = Install::Failed(why),
                Event::Listed(id, Ok(tracks)) => self.expand(id, tracks),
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
                    Ok(Some(made)) => (e.state, e.made) = (State::Done, Some(made)),
                    Ok(None) => e.state = State::AlreadyThere,
                    Err(why) => e.state = State::Failed(why),
                }),
            }
        }
        new
    }

    fn with(&mut self, id: usize, change: impl FnOnce(&mut Entry)) {
        if let Some(entry) = self.entries.iter_mut().find(|e| e.id == id) {
            change(entry);
        }
    }

    /// Make one song. `replace` allows overwriting a song we didn't make.
    /// A song whose download failed is downloaded again instead.
    pub fn make(&mut self, id: usize, pack: &Path, replace: bool) {
        if self.entries.iter().any(|e| e.id == id && e.unfetched()) {
            if !self.entries.iter().any(|e| e.id == id && e.busy()) {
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
                replace,
            });
        });
    }

    pub fn make_all(&mut self, pack: &Path) {
        let ids: Vec<usize> = self.entries.iter().filter(|e| e.wants_making(pack)).map(|e| e.id).collect();
        for id in ids {
            self.make(id, pack, false);
        }
    }
}

/// `Ok(None)` means the song was already there and was left alone.
fn run(job: Job) -> Result<Option<Made>> {
    let target = job.pack.join(folder_name(&job.tags));
    let ours = job.ours.as_ref() == Some(&target);
    if !ours && target.join("song.sm").exists() && !job.replace {
        return Ok(None);
    }
    if let Some(old) = job.ours.filter(|old| *old != target && old.parent() == Some(&job.pack)) {
        // Retitled since last time: move the folder instead of leaving two.
        if old.exists() && !target.exists() {
            std::fs::rename(&old, &target).with_context(|| format!("renaming {}", old.display()))?;
        }
    }
    let made = make_song(&job.source, &job.pack, &job.tags, &job.settings)?;
    Ok(Some(Made {
        folder: made.folder,
        bpm: made.song.grid.bpm,
        tempo: made.song.tempo,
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
    use std::time::{Duration, Instant};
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
            queue.update();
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
        let script = r#"#!/bin/sh
here=$(dirname "$0")
for last; do :; done
case "$*" in
*--flat-playlist*)
  case $last in
  *nothing*) echo "ERROR: no such playlist" >&2; exit 1 ;;
  esac
  for n in 1 2 3; do echo "{\"webpage_url\": \"https://example.com/$n\", \"title\": \"Band - Song $n\"}"; done
  exit ;;
esac
echo "$last" >> "$here/fetched"
if [ "$last" = https://example.com/2 ] && [ ! -e "$here/fixed" ]; then
  echo "ERROR: Video unavailable" >&2; exit 1
fi
while [ "$1" != --output ]; do shift; done
cp "$here/music.ogg" "$(dirname "$2")/audio.ogg"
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
        queue.add_link(link);
        queue.add_link(link);
        assert_eq!(queue.entries.len(), 1, "the same link was added twice");
        wait(&mut queue, |q| q.entries.len() == 3 && idle(q));
        let states: Vec<State> = queue.entries.iter().map(|e| e.state.clone()).collect();
        assert_eq!(states, [State::Ready, State::Failed("Video unavailable".into()), State::Ready]);
        assert_eq!((queue.entries[2].tags.artist.as_str(), queue.entries[2].tags.title.as_str()), ("Band", "Song 3"));

        queue.make_all(&pack);
        wait(&mut queue, idle);
        assert!(pack.join("Band - Song 1/song.sm").exists() && pack.join("Band - Song 3/song.ogg").exists());
        assert!(!pack.join("Band - Song 2").exists());

        // Adding the playlist again only gets what failed.
        std::fs::write(dir.join("fixed"), "").unwrap();
        queue.add_link(link);
        wait(&mut queue, |q| q.entries.len() == 3 && idle(q));
        assert!(queue.entries.iter().all(|e| !e.unfetched()));
        assert_eq!(std::fs::read_to_string(dir.join("fetched")).unwrap().lines().count(), 4);

        queue.add_link("https://example.com/nothing");
        wait(&mut queue, idle);
        assert_eq!(queue.entries[3].state, State::Failed("no such playlist".into()));

        // Closing the app deletes the downloads.
        let download = queue.entries[0].source.clone();
        assert!(download.exists());
        drop(queue);
        assert!(!download.exists());

        let mut stopped = Queue::with_downloader(fake_downloader(&dir), || {});
        stopped.add_link(link);
        stopped.stop_downloads();
        std::thread::sleep(Duration::from_millis(300));
        stopped.update();
        assert!(stopped.entries.is_empty(), "a stopped link came back");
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
        queue.add(vec![music.clone()]);
        wait(&mut queue, |q| q.entries.len() == 3);
        queue.add(vec![music.clone()]);
        std::thread::sleep(Duration::from_millis(200));
        queue.update();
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
        later.add(vec![music.join("more")]);
        wait(&mut later, |q| q.entries.len() == 1);
        std::fs::write(pack.join("Band - Two/song.sm"), "edited by hand").unwrap();
        let read = || std::fs::read_to_string(pack.join("Band - Two/song.sm")).unwrap();
        later.make_all(&pack);
        wait(&mut later, idle);
        assert_eq!((later.entries[0].state.clone(), read().as_str()), (State::AlreadyThere, "edited by hand"));
        assert!(!later.entries[0].wants_making(&pack));
        let id = later.entries[0].id;
        later.make(id, &pack, true);
        wait(&mut later, idle);
        assert_eq!(later.entries[0].state, State::Done);
        assert!(read().contains("#TITLE:Two;"));
        std::fs::remove_dir_all(&dir).unwrap();
    }
}
