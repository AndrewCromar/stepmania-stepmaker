//! Making the game notice songs that changed.

use rusqlite::{Connection, OpenFlags};
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Games keep their own copy of what they read from each song and, by default,
/// never check it against the files. After a change they'd show old details and
/// no notes. So drop their copy of this one song, and they'll read it again.
///
/// This is only a cache, so if it can't be done the song itself is still fine.
pub fn forget(song: &Path) {
    let name = |p: Option<&Path>| Some(p?.file_name()?.to_string_lossy().into_owned());
    let pack = song.parent();
    let (Some(title), Some(group), Some(game)) = (name(Some(song)), name(pack), pack.and_then(Path::parent)) else {
        return;
    };
    let Some(game) = game.parent() else { return };
    for cache in caches(game) {
        // Project OutFox has a database.
        let end = format!("/{group}/{title}.ofcache");
        for file in ["song.db", "autogen.db"] {
            let _ = forget_row(&cache.join(file), &end);
        }
        // StepMania and ITGmania have a file for each song.
        let _ = std::fs::remove_file(cache.join("Songs").join(format!("Songs_{group}_{title}")));
    }
}

fn caches(game: &Path) -> Vec<PathBuf> {
    let mut found = vec![game.join("Cache")];
    if cfg!(target_os = "macos")
        && let (Some(home), Some(name)) = (std::env::home_dir(), game.file_name())
    {
        found.push(home.join("Library/Caches").join(name));
    }
    found
}

fn forget_row(file: &Path, end: &str) -> rusqlite::Result<usize> {
    // Never creates a database that wasn't there.
    let db = Connection::open_with_flags(file, OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_NO_MUTEX)?;
    db.busy_timeout(Duration::from_secs(5))?;
    db.execute("DELETE FROM SONGS WHERE substr(FILENAME, -length(?1)) = ?1", [end])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_that_song_is_forgotten() {
        let game = tempfile::tempdir().unwrap();
        let song = game.path().join("Songs/Mix/It's 100% (Live)");
        forget(&song);
        assert!(!game.path().join("Cache").exists(), "it made a cache that wasn't there");

        std::fs::create_dir_all(game.path().join("Cache/Songs")).unwrap();
        let db = Connection::open(game.path().join("Cache/song.db")).unwrap();
        db.execute("CREATE TABLE SONGS (FILENAME TEXT PRIMARY KEY, DATA BLOB)", []).unwrap();
        for name in ["Mix/It's 100% (Live)", "Mix/Other", "Remix/It's 100% (Live)", "Mix/It's 100x (Live)"] {
            db.execute("INSERT INTO SONGS VALUES (?1, 'x')", [format!("Cache/Songs/Songs/{name}.ofcache")]).unwrap();
        }
        let files = ["Songs_Mix_It's 100% (Live)", "Songs_Mix_Other"].map(|n| game.path().join("Cache/Songs").join(n));
        files.iter().for_each(|f| std::fs::write(f, "x").unwrap());
        forget(&song);
        let left: i64 = db.query_row("SELECT count(*) FROM SONGS", [], |r| r.get(0)).unwrap();
        let ours = "SELECT count(*) FROM SONGS WHERE FILENAME LIKE '%Songs/Mix/It''s 100~% %' ESCAPE '~'";
        let gone: i64 = db.query_row(ours, [], |r| r.get(0)).unwrap();
        assert_eq!((left, gone), (3, 0));
        assert!(!files[0].exists() && files[1].exists());
    }
}
