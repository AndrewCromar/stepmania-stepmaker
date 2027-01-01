//! Finding somebody's own files of songs.

use crate::{Tags, is_audio};
use std::path::{Path, PathBuf};

/// Looking through more files than this takes too long without going by name.
const FEW: usize = 30;

/// Sound files that may be the songs that are wanted.
pub struct Music(Vec<(PathBuf, String)>);

impl Music {
    /// These files, and everything in these folders.
    pub fn new(paths: &[PathBuf]) -> Music {
        let mut files = Vec::new();
        paths.iter().for_each(|p| find(p, 0, &mut files));
        let name = |path: &Path| -> String {
            let tags = Tags::read(path);
            let file = path.file_stem().unwrap_or_default().to_string_lossy();
            plain(&format!("{} {} {file}", tags.artist, tags.title))
        };
        Music(files.into_iter().map(|f| (f.clone(), name(&f))).collect())
    }

    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Files that could be this song, the likeliest first, and if they're named like it.
    /// Listen to be sure.
    pub fn maybe(&self, title: &str, artist: &str) -> Vec<(&Path, bool)> {
        let (title, artist) = (plain(&without_extras(title)), plain(artist));
        let score = |name: &str| {
            let titled = !title.is_empty() && name.contains(&title);
            let by = !artist.is_empty() && name.contains(&artist);
            (titled, titled && by)
        };
        let mut files: Vec<_> = self.0.iter().map(|(file, name)| (score(name), file)).collect();
        if self.0.len() > FEW {
            files.retain(|f| f.0.0);
        }
        files.sort_by_key(|f| std::cmp::Reverse(f.0));
        files.into_iter().map(|(score, file)| (file.as_path(), score.0)).collect()
    }
}

fn find(path: &Path, depth: usize, files: &mut Vec<PathBuf>) {
    if path.is_dir() {
        let mut inside: Vec<PathBuf> =
            std::fs::read_dir(path).into_iter().flatten().flatten().map(|e| e.path()).collect();
        inside.sort();
        // A link back to a folder above would go on forever.
        if depth < 12 {
            inside.iter().for_each(|p| find(p, depth + 1, files));
        }
    } else if is_audio(path) {
        files.push(path.to_path_buf());
    }
}

/// Only what people agree on when they write a name.
fn plain(text: &str) -> String {
    text.chars().filter(|c| c.is_alphanumeric()).flat_map(char::to_lowercase).collect()
}

/// A title without what's in brackets, unless that's all there is.
fn without_extras(title: &str) -> String {
    let short = title.split(['(', '[']).next().unwrap_or_default().trim();
    if short.is_empty() { title.to_string() } else { short.to_string() }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finds_songs_by_name() {
        let dir = tempfile::tempdir().unwrap();
        std::fs::create_dir(dir.path().join("Band")).unwrap();
        for name in ["Band/03 - My Song!.mp3", "my song (Other).flac", "Else.ogg", "My Song.txt"] {
            std::fs::write(dir.path().join(name), "").unwrap();
        }
        let music = Music::new(&[dir.path().to_path_buf()]);
        let found = music.maybe("My Song (feat. Someone)", "Other");
        assert_eq!(found.len(), 3);
        assert!(found[0].0.ends_with("my song (Other).flac") && found[1].0.ends_with("Band/03 - My Song!.mp3"));

        for i in 0..FEW {
            std::fs::write(dir.path().join(format!("{i}.mp3")), "").unwrap();
        }
        let music = Music::new(&[dir.path().to_path_buf()]);
        assert_eq!(music.maybe("My Song", "").len(), 2);
        assert!(music.maybe("Unknown", "").is_empty());
    }
}
