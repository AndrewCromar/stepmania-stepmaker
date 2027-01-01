//! The repositories somebody gets songs from.

use eframe::egui;
use serde_json::Value;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use stepmaker::pack::EXTENSION;
use stepmaker::repo::{Listing, Repo};

/// The one that's there from the start.
const FIRST: &str = "AndrewCromar/stepmania-steps";

/// Looks up what's in one. Tests bring their own.
pub type Lister = dyn Fn(&Repo, Option<&Listing>) -> Result<Listing, String> + Send + Sync;

pub struct Source {
    pub repo: Repo,
    pub listing: Option<Arc<Listing>>,
    /// Why it couldn't be looked up just now.
    pub problem: Option<String>,
    pub looking: bool,
}

pub struct Repos {
    pub all: Vec<Source>,
    lister: Arc<Lister>,
    news: Receiver<(Repo, Result<Listing, String>)>,
    report: Sender<(Repo, Result<Listing, String>)>,
}

impl Repos {
    /// From what `save` noted down, if anything.
    pub fn new(saved: Option<&str>) -> Repos {
        let (report, news) = channel();
        let source = |v: &Value| {
            let listing = Listing::from_json(v);
            let repo = listing.as_ref().map(|l| l.repo.clone()).or_else(|| Repo::parse(v["repo"].as_str()?))?;
            Some(Source { repo, listing: listing.map(Arc::new), problem: None, looking: false })
        };
        let saved = saved.and_then(|s| serde_json::from_str::<Value>(s).ok());
        let all = match saved.as_ref().and_then(Value::as_array) {
            Some(list) => list.iter().filter_map(source).collect(),
            None => source(&serde_json::json!({ "repo": FIRST })).into_iter().collect(),
        };
        let lister: Arc<Lister> = if cfg!(test) {
            Arc::new(|_: &Repo, _: Option<&Listing>| Err("there's no internet in tests".into()))
        } else {
            Arc::new(|repo: &Repo, old: Option<&Listing>| repo.list(EXTENSION, old).map_err(|e| format!("{e:#}")))
        };
        Repos { all, lister, news, report }
    }

    #[cfg(test)]
    pub fn with(lister: Arc<Lister>) -> Repos {
        Repos { all: vec![], lister, ..Repos::new(None) }
    }

    pub fn save(&self) -> String {
        let note =
            |s: &Source| s.listing.as_ref().map_or_else(|| serde_json::json!({ "repo": s.repo.id() }), |l| l.to_json());
        Value::Array(self.all.iter().map(note).collect()).to_string()
    }

    pub fn listings(&self) -> Vec<Arc<Listing>> {
        self.all.iter().filter_map(|s| s.listing.clone()).collect()
    }

    /// Look up what's in all of them now.
    pub fn refresh(&mut self, ctx: &egui::Context) {
        for at in 0..self.all.len() {
            self.look(ctx, at);
        }
    }

    fn look(&mut self, ctx: &egui::Context, at: usize) {
        let source = &mut self.all[at];
        if std::mem::replace(&mut source.looking, true) {
            return;
        }
        let (repo, old) = (source.repo.clone(), source.listing.clone());
        let (lister, report, ctx) = (self.lister.clone(), self.report.clone(), ctx.clone());
        std::thread::spawn(move || {
            let result = lister(&repo, old.as_deref());
            let _ = report.send((repo, result));
            ctx.request_repaint();
        });
    }

    /// Add one by what somebody typed.
    pub fn add(&mut self, ctx: &egui::Context, text: &str) -> Result<Repo, String> {
        let repo = Repo::parse(text).ok_or("That isn't a link to a GitHub repo")?;
        if self.all.iter().any(|s| s.repo.is(&repo)) {
            return Err("You have that one already".into());
        }
        self.all.push(Source { repo: repo.clone(), listing: None, problem: None, looking: false });
        self.look(ctx, self.all.len() - 1);
        Ok(repo)
    }

    pub fn remove(&mut self, repo: &Repo) {
        self.all.retain(|s| s.repo != *repo);
    }

    pub fn find(&self, repo: &Repo) -> Option<&Source> {
        self.all.iter().find(|s| s.repo == *repo)
    }

    /// Take in what was found. True if there's anything new.
    pub fn update(&mut self) -> bool {
        let mut new = false;
        while let Ok((repo, result)) = self.news.try_recv() {
            let Some(source) = self.all.iter_mut().find(|s| s.repo == repo) else { continue };
            (source.looking, new) = (false, true);
            match result {
                Ok(listing) => (source.listing, source.problem) = (Some(Arc::new(listing)), None),
                Err(why) => source.problem = Some(why),
            }
        }
        new
    }
}
