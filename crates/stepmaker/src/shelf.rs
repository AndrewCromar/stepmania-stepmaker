//! Recognising songs a mix already has, before downloading them.

use crate::existing::{Existing, about, field, marker, songs_in};
use crate::link::Track;
use crate::{Tags, folder_name, main_artist};
use std::path::{Path, PathBuf};

/// The songs in a mix.
pub struct Shelf(Vec<Shelved>);

/// A finished song, and what it's recognised by.
#[derive(Clone, Debug)]
pub struct Shelved {
    pub folder: PathBuf,
    pub existing: Existing,
    /// The page its music is from.
    pub link: Option<String>,
    pub title: String,
    pub artist: String,
    /// Where in a repository it's from, and which version of it this is.
    pub origin: Option<(String, String)>,
}

impl Shelf {
    pub fn new(pack: &Path) -> Shelf {
        let read = |(folder, existing): (PathBuf, Existing)| {
            let sm = about(&folder).and_then(|f| std::fs::read(f).ok()).unwrap_or_default();
            let sm = String::from_utf8_lossy(&sm);
            let get = |key| field(&sm, key).unwrap_or_default();
            let marker = marker(&folder).unwrap_or_default();
            let text = |key: &str| marker[key].as_str().map(String::from);
            let link = text("link").map(|l| same_page(&l));
            let origin = text("origin").zip(text("origin_version"));
            Shelved { existing, link, origin, title: get("TITLE"), artist: get("ARTIST"), folder }
        };
        Shelf(songs_in(pack).into_iter().map(read).collect())
    }

    pub fn songs(&self) -> &[Shelved] {
        &self.0
    }

    /// Find a song by its link, or else by its title and artist.
    pub fn find(&self, track: &Track) -> Option<(&Path, Existing)> {
        let page = same_page(&track.url);
        let by_link = self.0.iter().find(|s| s.link.as_ref() == Some(&page));
        let song = by_link.or_else(|| self.0.iter().find(|s| same_song(&s.title, &s.artist, track)))?;
        Some((&song.folder, song.existing))
    }
}

impl Shelved {
    /// The names it may have elsewhere, each as its [`key`].
    pub fn keys(&self) -> Vec<String> {
        let artist = if self.artist == "Unknown artist" { "" } else { &self.artist };
        let tags = Tags { title: self.title.clone(), artist: artist.into(), ..Tags::default() };
        let folder = self.folder.file_name().unwrap_or_default().to_string_lossy();
        let first = main_artist(artist);
        vec![key(&folder), key(&folder_name(&tags)), key(&format!("{first} - {}", self.title))]
    }
}

/// YouTube has several addresses for the same video.
pub fn same_page(url: &str) -> String {
    let video =
        url.split_once("youtube.com/watch?").and_then(|(_, rest)| rest.split('&').find(|p| p.starts_with("v=")));
    video.or_else(|| url.split_once("youtu.be/").map(|(_, id)| id)).map_or(url, |id| id.trim_start_matches("v=")).into()
}

/// Titles on video sites come in many shapes, often with the artist inside.
/// Words like "live" or "acoustic" stay, since those are different recordings.
fn same_song(title: &str, artist: &str, track: &Track) -> bool {
    let (title, found, by) = (plain(title), plain(&track.title), plain(&track.artist));
    if title.is_empty() {
        return false;
    }
    let first = main_artist(artist);
    [artist, first].iter().map(|a| plain(a)).any(|artist| {
        if artist.is_empty() || artist == "unknownartist" {
            return found == title;
        }
        (found == title && by.starts_with(&artist))
            || (found == artist && by == title)
            || found == format!("{artist}{title}")
            || found == format!("{title}{artist}")
    })
}

/// Words that are the same for the same song, however it's written.
pub fn key(name: &str) -> String {
    plain(name)
}

/// Just the letters and digits that matter, in lower case.
fn plain(text: &str) -> String {
    const LABELS: [&str; 16] = [
        "official",
        "lyric",
        "lyrics",
        "music",
        "video",
        "audio",
        "hd",
        "hq",
        "4k",
        "visualizer",
        "visualiser",
        "album",
        "version",
        "remaster",
        "remastered",
        "explicit",
    ];
    let text = text.to_lowercase().replace(['\'', '’'], "").replace('&', " and ");
    let mut words: Vec<&str> = text.split(|c: char| !c.is_alphanumeric()).filter(|w| !w.is_empty()).collect();
    // Guests are credited in one place and not in another.
    if let Some(guests) = words.iter().skip(1).position(|w| ["feat", "ft", "featuring"].contains(w)) {
        words.truncate(guests + 1);
    }
    if words.len() > 1 && words[0] == "the" {
        words.remove(0);
    }
    let kept: String = words.iter().filter(|w| !LABELS.contains(w)).copied().collect();
    if kept.is_empty() { words.concat() } else { kept }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_what_others_made() {
        let mix = tempfile::tempdir().unwrap();
        let files = [
            ("a/Old.dwi", "#TITLE:Oldest;\n#ARTIST:Band;"),
            ("b/x.SM", "#TITLE:Old;\n#ARTIST:Band;"),
            ("c/x.ssc", "#VERSION:0.83;\n#TITLE:New;\n#ARTIST:Band;"),
            ("d/notes.txt", "#TITLE:Nothing;"),
        ];
        for (file, text) in files {
            let file = mix.path().join(file);
            std::fs::create_dir_all(file.parent().unwrap()).unwrap();
            std::fs::write(file, text).unwrap();
        }
        let shelf = Shelf::new(mix.path());
        let titles: Vec<_> = shelf.songs().iter().map(|s| (s.title.as_str(), s.artist.as_str())).collect();
        assert_eq!(titles, [("Oldest", "Band"), ("Old", "Band"), ("New", "Band")]);
        assert!(shelf.songs().iter().all(|s| s.existing == Existing::NotOurs));
    }

    #[test]
    fn recognises_songs_from_a_listing() {
        let track = |title: &str, artist: &str| Track {
            url: String::new(),
            title: title.into(),
            artist: artist.into(),
            playlist: None,
        };
        let same = [
            ("All the Small Things", "blink-182", "All The Small Things", "blink-182"),
            ("All the Small Things", "blink-182", "All the Small Things (HQ)", "Blink 182"),
            ("Misery Business", "Paramore", "Paramore: Misery Business", "Paramore"),
            ("Sugar, We're Goin Down", "Fall Out Boy", "Sugar, We’re Goin Down [Album Version]", "Fall Out Boy"),
            ("If I Had You", "Adam Lambert", "Adam Lambert + Lyrics", "If I had you"),
            ("Remedy", "State Champs", "State Champs \"Remedy\"", "Pure Noise Records"),
            ("Remedy", "State Champs", "Remedy", "StateChampsNY"),
            ("Where I Belong (feat. We The Kings)", "Simple Plan & State Champs", "Where I Belong", "Simple Plan"),
            ("Move Along", "The All-American Rejects", "Move Along", "AllAmericanRejects"),
            ("Video", "India.Arie", "Video", "India Arie"),
        ];
        for (title, artist, found, by) in same {
            assert!(same_song(title, artist, &track(found, by)), "{found} by {by} wasn't recognised");
        }
        let different = [
            ("Remedy", "State Champs", "Remedy", "Adele"),
            ("Remedy", "State Champs", "Remedy (Acoustic)", "State Champs"),
            ("Misery Business", "Paramore", "Misery Business (Live)", "Paramore"),
            ("First Date", "blink-182", "The Rock Show", "blink-182"),
            ("", "", "Remedy", "State Champs"),
        ];
        for (title, artist, found, by) in different {
            assert!(!same_song(title, artist, &track(found, by)), "{found} by {by} was taken for {title} by {artist}");
        }
        assert_eq!(same_page("https://music.youtube.com/watch?v=abc&list=PL1"), same_page("https://youtu.be/abc"));
        assert_eq!(same_page("https://example.com/a"), "https://example.com/a");
    }

    #[test]
    fn long_credits_leave_room_for_the_title() {
        let everyone = "State Champs, Evan Ambrosio, Derek Discanio, Ryan Scott Graham, Tyler Szalkowski, Anton DeLost";
        let song = |title: &str| Tags { title: title.into(), artist: everyone.into(), ..Tags::default() };
        assert_eq!(folder_name(&song("Common Sense")), "State Champs - Common Sense");
        assert_eq!(folder_name(&song("I Still Want To")), "State Champs - I Still Want To");
        let shelved = Shelved {
            // The name it got from an earlier version.
            folder: folder_name(&song("Common Sense")).into(),
            existing: Existing::Older,
            link: None,
            title: "Common Sense".into(),
            artist: everyone.into(),
            origin: None,
        };
        assert!(shelved.keys().contains(&key("State Champs - Common Sense")));
        assert_ne!(key("State Champs - Common Sense"), key("State Champs - Common Sense (Acoustic)"));
    }
}
