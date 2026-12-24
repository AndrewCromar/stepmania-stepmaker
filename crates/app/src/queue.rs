//! The list of songs and the threads that work through it.

use anyhow::{Context, Result};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use stepmaker::{Difficulty, Settings, Tags, Tempo, folder_name, is_audio, make_song};

pub struct Entry {
    pub id: usize,
    pub source: PathBuf,
    pub tags: Tags,
    pub settings: Settings,
    pub state: State,
    /// The result of the last time it was made.
    pub made: Option<Made>,
    /// What was asked for that time, to notice later edits.
    asked: Option<(Tags, Settings, PathBuf)>,
}

#[derive(Clone, Debug, PartialEq)]
pub enum State {
    Ready,
    Waiting,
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
        matches!(self.state, State::Waiting | State::Working)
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
            State::Waiting | State::Working => false,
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

enum Event {
    Found(PathBuf, Box<Tags>),
    Started(usize),
    Finished(usize, Result<Option<Made>, String>),
}

pub struct Queue {
    pub entries: Vec<Entry>,
    jobs: Sender<Job>,
    events: Receiver<Event>,
    report: Sender<Event>,
    /// Called from worker threads when there is news.
    wake: Arc<dyn Fn() + Send + Sync>,
    next_id: usize,
}

impl Queue {
    pub fn new(wake: impl Fn() + Send + Sync + 'static) -> Queue {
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
        Queue { entries: vec![], jobs, events, report, wake, next_id: 0 }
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
                    self.next_id += 1;
                    new.push(self.next_id);
                    self.entries.push(Entry {
                        id: self.next_id,
                        source,
                        tags: *tags,
                        settings: Settings::default(),
                        state: State::Ready,
                        made: None,
                        asked: None,
                    });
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
    pub fn make(&mut self, id: usize, pack: &Path, replace: bool) {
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
mod tests {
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
