//! Saving finished songs to send to people: one file for each.

use crate::look::{AMBER, green, on_the_right, open};
use crate::maker;
use anyhow::Result;
use eframe::egui::{self, ProgressBar, ScrollArea};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, channel};
use stepmaker::pack::{EXTENSION, Pack, Song};

pub struct Share {
    all: usize,
    done: usize,
    /// Songs that something's wrong with.
    problems: Vec<String>,
    /// Where they are in the end.
    place: PathBuf,
    news: Receiver<Option<String>>,
    stop: Arc<AtomicBool>,
}

impl Share {
    /// Save songs of one mix. `to` is a file for a single song, or else a folder that gets one for the mix.
    pub fn new(ctx: &egui::Context, folders: Vec<PathBuf>, to: PathBuf) -> Share {
        let mix = folders.first().and_then(|f| f.parent()).map(crate::app::name_of).unwrap_or_default();
        let single = Pack::is_pack(&to) && !to.is_dir();
        let place = if single { to.parent().unwrap_or(&to).to_path_buf() } else { to.join(&mix) };
        let (report, news) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let share =
            Share { all: folders.len(), done: 0, problems: vec![], place: place.clone(), news, stop: stop.clone() };
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let mut names = HashSet::new();
            for folder in folders {
                if stop.load(Ordering::Relaxed) {
                    return;
                }
                let save = || save(&folder, &mix, if single { Err(&to) } else { Ok(&place) }, &mut names);
                // One broken song mustn't keep the others from being saved.
                let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(save))
                    .unwrap_or_else(|_| Err(anyhow::anyhow!("something went wrong")));
                let about = |text: String| format!("{}: {text}", crate::app::name_of(&folder));
                let problem = match result {
                    Ok(remark) => remark.map(|r| about(r.into())),
                    Err(why) => Some(about(format!("{why:#}"))),
                };
                if report.send(problem).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
        });
        share
    }

    pub fn busy(&self) -> bool {
        self.done < self.all
    }

    /// True once it can close.
    pub fn show(&mut self, ui: &mut egui::Ui) -> bool {
        for problem in self.news.try_iter() {
            self.done += 1;
            self.problems.extend(problem);
        }
        if self.busy() {
            ui.heading("Sharing");
            ui.add(ProgressBar::new(self.done as f32 / self.all as f32).text(format!("{} of {}", self.done, self.all)));
            return on_the_right(ui, |ui| ui.button("Cancel").clicked());
        }
        if self.problems.is_empty() {
            open(&self.place);
            return true;
        }
        ui.heading("Shared");
        ScrollArea::vertical().max_height(240.0).auto_shrink([false, true]).show(ui, |ui| {
            for problem in &self.problems {
                ui.colored_label(AMBER, problem);
            }
        });
        on_the_right(ui, |ui| {
            let close = ui.add(green("Close")).clicked();
            if ui.button("Open folder").clicked() {
                open(&self.place);
            }
            close
        })
    }
}

impl Drop for Share {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
    }
}

/// Save a song in a folder, or as exactly this file. Returns what's worth knowing about it.
fn save(
    folder: &Path,
    mix: &str,
    place: Result<&PathBuf, &PathBuf>,
    names: &mut HashSet<String>,
) -> Result<Option<&'static str>> {
    let song = Song::of(folder)?;
    let remark = maker::remark(&song);
    let file = match place {
        Err(file) => file.clone(),
        Ok(place) => {
            std::fs::create_dir_all(place)?;
            let name = song.folder_name();
            let all = (1..).map(|n| if n == 1 { name.clone() } else { format!("{name} ({n})") });
            let free = all.into_iter().find(|n| names.insert(n.to_lowercase())).unwrap_or_default();
            place.join(format!("{free}.{EXTENSION}"))
        }
    };
    Pack { mix: mix.into(), songs: vec![song] }.save(&file)?;
    Ok(remark)
}
