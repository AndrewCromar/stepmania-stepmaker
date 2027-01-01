//! What's in the songs folder.

use crate::queue::Links;
use eframe::egui;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::mpsc::{Receiver, Sender, channel};
use stepmaker::key;
use stepmaker::repo::{Item, Listing};
use stepmaker::{Existing, Shelf, Shelved, existing_song};

pub struct Mix {
    pub folder: PathBuf,
    pub name: String,
    pub songs: Vec<Shelved>,
    /// Is everything in it made here?
    pub ours: bool,
}

/// Looked through in the background, as a big one takes a moment.
pub struct Library {
    pub mixes: Vec<Mix>,
    /// Has it been looked through at all?
    pub loaded: bool,
    /// Goes up when something changed.
    pub round: usize,
    /// Songs by what they may be called, by where they're from, and by their link.
    names: HashMap<String, PathBuf>,
    origins: HashMap<String, (PathBuf, String)>,
    asks: Sender<Ask>,
    answers: Receiver<Answer>,
}

enum Ask {
    All(PathBuf),
    One(PathBuf),
}

enum Answer {
    All(Vec<Mix>),
    One(PathBuf, Option<Mix>),
}

/// Does somebody have a song from a repository?
#[derive(Clone, Debug, PartialEq)]
pub enum Have {
    No,
    Yes(PathBuf),
    /// There's a newer version of it than this one.
    Older(PathBuf),
}

impl Library {
    pub fn new(ctx: &egui::Context) -> Library {
        let (asks, inbox) = channel::<Ask>();
        let (report, answers) = channel();
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            while let Ok(first) = inbox.recv() {
                let mut asks: Vec<Ask> = std::iter::once(first).chain(inbox.try_iter()).collect();
                // Looking through everything once is enough.
                if let Some(last) = asks.iter().rposition(|a| matches!(a, Ask::All(_))) {
                    asks.drain(..last);
                }
                for ask in asks {
                    let answer = match ask {
                        Ask::All(songs) => Answer::All(mixes_in(&songs)),
                        Ask::One(folder) => {
                            let mix = look(&folder);
                            Answer::One(folder, mix)
                        }
                    };
                    if report.send(answer).is_err() {
                        return;
                    }
                    ctx.request_repaint();
                }
            }
        });
        Library {
            mixes: vec![],
            loaded: false,
            round: 0,
            names: HashMap::new(),
            origins: HashMap::new(),
            asks,
            answers,
        }
    }

    pub fn look_at_all(&self, songs: &Path) {
        let _ = self.asks.send(Ask::All(songs.to_path_buf()));
    }

    pub fn look_at(&self, mix: &Path) {
        let _ = self.asks.send(Ask::One(mix.to_path_buf()));
    }

    /// Take in what was found. True if there's anything new.
    pub fn update(&mut self) -> bool {
        let mut new = false;
        while let Ok(answer) = self.answers.try_recv() {
            new = true;
            match answer {
                Answer::All(mixes) => (self.mixes, self.loaded) = (mixes, true),
                Answer::One(folder, mix) => {
                    self.mixes.retain(|m| m.folder != folder);
                    self.mixes.extend(mix);
                }
            }
        }
        if new {
            self.round += 1;
            self.mixes.sort_by_key(|m| m.name.to_lowercase());
            let songs = || self.mixes.iter().flat_map(|m| &m.songs);
            self.names = songs().flat_map(|s| s.keys().into_iter().map(|k| (k, s.folder.clone()))).collect();
            let origin = |s: &Shelved| s.origin.clone().map(|(from, version)| (from, (s.folder.clone(), version)));
            self.origins = songs().filter_map(origin).collect();
        }
        new
    }

    pub fn links(&self) -> Links {
        let songs = self.mixes.iter().flat_map(|m| &m.songs);
        songs.filter_map(|s| Some((s.link.clone()?, s.folder.clone()))).collect()
    }

    pub fn mix(&self, folder: &Path) -> Option<&Mix> {
        self.mixes.iter().find(|m| m.folder == folder)
    }

    pub fn song(&self, folder: &Path) -> Option<&Shelved> {
        self.mix(folder.parent()?)?.songs.iter().find(|s| s.folder == folder)
    }

    pub fn have(&self, listing: &Listing, item: &Item) -> Have {
        if let Some((folder, version)) = self.origins.get(&listing.origin(item)) {
            return if *version == item.version { Have::Yes(folder.clone()) } else { Have::Older(folder.clone()) };
        }
        self.names.get(&key(&item.name)).map_or(Have::No, |folder| Have::Yes(folder.clone()))
    }
}

/// Is this a song that was made here, or a mix of only those? Anything else is somebody's
/// collection, which is only ever looked at.
pub fn only_ours(folder: &Path) -> bool {
    if let Some(kind) = existing_song(folder) {
        return kind != Existing::NotOurs;
    }
    let Ok(inside) = std::fs::read_dir(folder) else { return false };
    let folders = inside.flatten().map(|e| e.path()).filter(|p| p.is_dir());
    folders.into_iter().all(|f| match existing_song(&f) {
        Some(kind) => kind != Existing::NotOurs,
        // Something that isn't known to be a song may be one all the same.
        None => std::fs::read_dir(&f).is_ok_and(|mut files| files.next().is_none()),
    })
}

fn look(folder: &Path) -> Option<Mix> {
    let name = folder.file_name()?.to_str().filter(|n| !n.starts_with('.'))?.to_string();
    // A song that isn't in any mix.
    if !folder.is_dir() || existing_song(folder).is_some() {
        return None;
    }
    let songs = Shelf::new(folder).songs().to_vec();
    Some(Mix { folder: folder.to_path_buf(), name, songs, ours: only_ours(folder) })
}

fn mixes_in(songs: &Path) -> Vec<Mix> {
    let inside = std::fs::read_dir(songs).into_iter().flatten().flatten();
    inside.filter_map(|e| look(&e.path())).collect()
}
