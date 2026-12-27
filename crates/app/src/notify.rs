//! Saying that a long list is finished, for people doing something else.

use crate::easy::Sum;
use crate::queue::{Queue, State};
use std::collections::HashSet;

/// Shows a notification. Tests bring their own.
pub type Notifier = dyn Fn(&str) + Send + Sync;

/// Keeps track of the songs worked on since nothing was going on.
#[derive(Default)]
pub struct Watch {
    seen: HashSet<usize>,
}

impl Watch {
    /// What to say, right when the last song is finished.
    pub fn look(&mut self, queue: &mut Queue) -> Option<String> {
        let busy: Vec<usize> = queue.entries.iter().filter(|e| e.busy()).map(|e| e.id).collect();
        if !busy.is_empty() {
            if self.seen.is_empty() {
                queue.stopped = false;
            }
            self.seen.extend(busy);
            return None;
        }
        let seen = std::mem::take(&mut self.seen);
        if seen.is_empty() || queue.stopped {
            return None;
        }
        // Finding out that a song is there already isn't news.
        let count =
            |f: fn(&State) -> bool| queue.entries.iter().filter(|e| seen.contains(&e.id) && f(&e.state)).count();
        let made = count(|s| *s == State::Done);
        let failed = count(|s| matches!(s, State::Failed(_)));
        (made + failed > 0).then(|| Sum { made, failed, ..Sum::default() }.result())
    }
}

/// Through the system's own notifications. If those don't work, so be it.
pub fn show(text: &str) {
    let text = text.to_string();
    std::thread::spawn(move || {
        let mut note = notify_rust::Notification::new();
        note.summary("Stepmaker").body(&text);
        #[cfg(target_os = "linux")]
        note.icon("stepmania-stepmaker");
        // Windows only knows the name of an app that has been installed.
        #[cfg(windows)]
        if stepmaker::update::installed().is_some() {
            note.app_id("AndrewCromar.Stepmaker");
        }
        #[cfg(target_os = "macos")]
        let _ = notify_rust::set_application("io.github.andrewcromar.stepmania-stepmaker");
        let _ = note.show();
    });
}
