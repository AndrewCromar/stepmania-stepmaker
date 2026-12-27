//! Recognising songs a mix already has, before downloading them.

use crate::existing::{Existing, field, marker, songs_in};
use crate::link::Track;
use std::path::{Path, PathBuf};

/// The songs in a mix.
pub struct Shelf(Vec<Song>);

struct Song {
    folder: PathBuf,
    existing: Existing,
    link: Option<String>,
    title: String,
    artist: String,
}

impl Shelf {
    pub fn new(pack: &Path) -> Shelf {
        let read = |(folder, existing): (PathBuf, Existing)| {
            let sm = std::fs::read(folder.join("song.sm")).unwrap_or_default();
            let sm = String::from_utf8_lossy(&sm);
            let get = |key| field(&sm, key).unwrap_or_default();
            let link = marker(&folder).and_then(|m| Some(same_page(m["link"].as_str()?)));
            Song { existing, link, title: get("TITLE"), artist: get("ARTIST"), folder }
        };
        Shelf(songs_in(pack).into_iter().map(read).collect())
    }

    /// Find a song by its link, or else by its title and artist.
    pub fn find(&self, track: &Track) -> Option<(&Path, Existing)> {
        let page = same_page(&track.url);
        let by_link = self.0.iter().find(|s| s.link.as_ref() == Some(&page));
        let song = by_link.or_else(|| self.0.iter().find(|s| same_song(&s.title, &s.artist, track)))?;
        Some((&song.folder, song.existing))
    }
}

/// YouTube has several addresses for the same video.
fn same_page(url: &str) -> String {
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
    let first = artist.split(['&', ',', ';', '/']).next().unwrap_or_default();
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
}
