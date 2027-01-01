//! Songs in GitHub repositories: one file for each, in a folder for each mix.

use crate::file_name;
use crate::link::download;
use anyhow::{Context, Result};
use serde_json::{Value, json};
use std::path::Path;

/// A repository, as `owner/name`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Repo(String);

/// A song in one.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    pub mix: String,
    /// What the song is called, going by its file.
    pub name: String,
    /// Where it is in the repository.
    pub path: String,
    /// Changes with what's in the file.
    pub version: String,
}

/// Everything in a repository at one moment.
#[derive(Clone, Debug, PartialEq)]
pub struct Listing {
    pub repo: Repo,
    /// The commit all this is from.
    commit: String,
    pub items: Vec<Item>,
    /// A folder to read from instead, in tests.
    local: Option<std::path::PathBuf>,
}

impl Repo {
    /// From what somebody typed: a link to it, or `owner/name`.
    pub fn parse(text: &str) -> Option<Repo> {
        let text = text.trim();
        let rest = text.strip_prefix("https://").or_else(|| text.strip_prefix("http://")).unwrap_or(text);
        let rest = rest.strip_prefix("www.").unwrap_or(rest);
        let rest = match rest.split_once('/') {
            Some((site, rest)) if site.eq_ignore_ascii_case("github.com") => rest,
            _ if rest.len() < text.len() => return None,
            _ => rest,
        };
        let rest = rest.split(['?', '#']).next()?;
        let mut parts = rest.split('/');
        let (owner, name) = (parts.next()?, parts.next()?);
        let name = name.strip_suffix(".git").unwrap_or(name);
        // Only a link goes on after the name.
        if rest.len() == text.trim_end_matches('/').len() && parts.any(|p| !p.is_empty()) {
            return None;
        }
        let good = |t: &str| {
            !t.is_empty()
                && !t.chars().all(|c| c == '.')
                && t.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        };
        (good(owner) && good(name)).then(|| Repo(format!("{owner}/{name}")))
    }

    /// `owner/name`
    pub fn id(&self) -> &str {
        &self.0
    }

    /// Without the owner.
    pub fn name(&self) -> &str {
        self.0.split('/').next_back().unwrap_or_default()
    }

    pub fn is(&self, other: &Repo) -> bool {
        self.0.eq_ignore_ascii_case(&other.0)
    }

    /// Look up what's in it: every file with this extension. `old` saves asking when nothing changed.
    pub fn list(&self, extension: &str, old: Option<&Listing>) -> Result<Listing> {
        let api = format!("https://api.github.com/repos/{}", self.0);
        let commit = download(&format!("{api}/commits?per_page=1")).map_err(|e| self.explain(e))?;
        let commit: Value = serde_json::from_slice(&commit).context("GitHub sent something odd")?;
        let commit = commit[0]["sha"].as_str().context("there's nothing in it yet")?.to_string();
        if let Some(old) = old.filter(|o| o.commit == commit) {
            return Ok(old.clone());
        }
        let tree = download(&format!("{api}/git/trees/{commit}?recursive=1")).map_err(|e| self.explain(e))?;
        let tree: Value = serde_json::from_slice(&tree).context("GitHub sent something odd")?;
        Ok(Listing { repo: self.clone(), commit, items: read(&tree, extension), local: None })
    }

    fn explain(&self, error: anyhow::Error) -> anyhow::Error {
        let text = error.to_string();
        if text.contains("404") {
            anyhow::anyhow!("there's no public repo called {} on GitHub", self.0)
        } else if text.contains("403") || text.contains("429") {
            anyhow::anyhow!("GitHub wants a break, so try again in an hour")
        } else if text.contains("409") {
            anyhow::anyhow!("there's nothing in it yet")
        } else {
            error
        }
    }
}

fn read(tree: &Value, extension: &str) -> Vec<Item> {
    let files = tree["tree"].as_array().into_iter().flatten().filter(|f| f["type"] == "blob");
    let item = |f: &Value| {
        let (path, version) = (f["path"].as_str()?, f["sha"].as_str()?);
        let file = Path::new(path);
        if !file.extension()?.eq_ignore_ascii_case(extension) {
            return None;
        }
        let mix = file.parent().and_then(Path::file_name).map(|n| n.to_string_lossy());
        Some(Item {
            mix: file_name(mix.as_deref().unwrap_or("Unsorted")),
            name: file.file_stem()?.to_string_lossy().into_owned(),
            path: path.into(),
            version: version.into(),
        })
    };
    let mut items: Vec<Item> = files.filter_map(item).collect();
    items.sort_by_key(|i| (i.mix.to_lowercase(), i.name.to_lowercase()));
    items
}

impl Listing {
    /// The names of its mixes, in order.
    pub fn mixes(&self) -> Vec<&str> {
        let mut mixes: Vec<&str> = self.items.iter().map(|i| i.mix.as_str()).collect();
        mixes.dedup();
        mixes
    }

    /// Get a song's file.
    pub fn fetch(&self, item: &Item) -> Result<Vec<u8>> {
        if let Some(folder) = &self.local {
            return Ok(std::fs::read(folder.join(&item.path))?);
        }
        // By commit, so it's the very version that's listed.
        download(&format!("https://raw.githubusercontent.com/{}/{}/{}", self.repo.0, self.commit, encode(&item.path)))
    }

    /// Where a song is from, to recognise it by later.
    pub fn origin(&self, item: &Item) -> String {
        format!("{}/{}", self.repo.0, item.path)
    }

    /// To keep between visits.
    pub fn to_json(&self) -> Value {
        let items: Vec<Value> = self.items.iter().map(|i| json!([i.mix, i.name, i.path, i.version])).collect();
        json!({ "repo": self.repo.0, "commit": self.commit, "songs": items })
    }

    pub fn from_json(json: &Value) -> Option<Listing> {
        let item = |i: &Value| {
            let text = |n: usize| i[n].as_str().map(String::from);
            Some(Item { mix: text(0)?, name: text(1)?, path: text(2)?, version: text(3)? })
        };
        Some(Listing {
            repo: Repo::parse(json["repo"].as_str()?)?,
            commit: json["commit"].as_str()?.into(),
            items: json["songs"].as_array()?.iter().filter_map(item).collect(),
            local: None,
        })
    }

    /// The files in a folder, for the tests of other crates.
    #[doc(hidden)]
    pub fn pretend(repo: &str, folder: &Path, extension: &str) -> Listing {
        let mut tree = vec![];
        for mix in std::fs::read_dir(folder).unwrap().flatten().filter(|e| e.path().is_dir()) {
            if mix.file_name().as_encoded_bytes().starts_with(b".") {
                continue;
            }
            for file in std::fs::read_dir(mix.path()).unwrap().flatten() {
                let path = format!("{}/{}", mix.file_name().display(), file.file_name().display());
                let version = crate::existing::fingerprint(&std::fs::read(file.path()).unwrap());
                tree.push(json!({ "path": path, "type": "blob", "sha": version }));
            }
        }
        let items = read(&json!({ "tree": tree }), extension);
        Listing { repo: Repo(repo.into()), commit: "none".into(), items, local: Some(folder.into()) }
    }
}

/// Make a path fit for a link.
fn encode(path: &str) -> String {
    let plain = |b: u8| b.is_ascii_alphanumeric() || b"-_.~/".contains(&b);
    path.bytes().map(|b| if plain(b) { (b as char).to_string() } else { format!("%{b:02X}") }).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn understands_what_people_type() {
        for text in [
            "Somebody/yarg-charts",
            " https://github.com/Somebody/yarg-charts ",
            "github.com/Somebody/yarg-charts/",
            "https://www.github.com/Somebody/yarg-charts.git",
            "https://github.com/Somebody/yarg-charts/tree/main/Pop%20Punk?tab=readme#top",
        ] {
            assert_eq!(Repo::parse(text).as_ref().map(Repo::id), Some("Somebody/yarg-charts"), "{text}");
        }
        for text in
            ["", "yarg-charts", "https://example.com/a/b", "a/../b", "../b", "a b/c", "a/b/c", "https://github.com/a"]
        {
            assert_eq!(Repo::parse(text), None, "{text}");
        }
    }

    #[test]
    fn reads_what_is_in_a_repository() {
        let file = |path: &str, kind: &str| json!({ "path": path, "type": kind, "sha": format!("sha of {path}") });
        let tree = json!({ "tree": [
            file("README.md", "blob"),
            file("Pop Punk", "tree"),
            file("Pop Punk/Band - B.steppack", "blob"),
            file("Pop Punk/band - A.steppack", "blob"),
            file("Pop Punk/Band - A.chartpack", "blob"),
            file("more/../steppack", "blob"),
            file("Loose.steppack", "blob"),
        ] });
        let items = read(&tree, "steppack");
        let listing = Listing { repo: Repo::parse("a/b").unwrap(), commit: "c".into(), items, local: None };
        assert_eq!(listing.mixes(), ["Pop Punk", "Unsorted"]);
        assert_eq!(
            listing.items.iter().map(|i| i.name.as_str()).collect::<Vec<_>>(),
            ["band - A", "Band - B", "Loose"]
        );
        assert_eq!(listing.origin(&listing.items[1]), "a/b/Pop Punk/Band - B.steppack");
        assert_eq!(Listing::from_json(&listing.to_json()), Some(listing));
        assert_eq!(encode("Pop Punk/A é?#.x"), "Pop%20Punk/A%20%C3%A9%3F%23.x");
    }

    #[test]
    #[ignore = "needs GitHub"]
    fn gets_a_song_from_github() {
        let listing = Repo::parse("AndrewCromar/stepmania-steps").unwrap().list("steppack", None).unwrap();
        let bytes = listing.fetch(&listing.items[0]).unwrap();
        assert_eq!(crate::pack::Pack::read(&bytes).unwrap().songs.len(), 1);
        assert_eq!(listing.repo.list("steppack", Some(&listing)).unwrap(), listing);
    }
}
