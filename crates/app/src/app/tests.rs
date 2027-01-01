use super::*;
use crate::maker::tests::{fake, get_ready, remade};
use crate::news::Bar;
use crate::repos::Repos;
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use std::sync::Mutex;
use std::time::{Duration, Instant};
use stepmaker::pack::Song;
use stepmaker::{Audio, Downloader};
use stepmaker::{Shelf, existing_song};

fn wait(harness: &mut Harness<App>, done: impl Fn(&App) -> bool) {
    let start = Instant::now();
    while !done(harness.state()) {
        assert!(start.elapsed() < Duration::from_secs(40), "timed out");
        std::thread::sleep(Duration::from_millis(15));
        harness.step();
    }
    harness.run_steps(4);
}

fn scratch(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("stepmaker-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("Songs")).unwrap();
    dir
}

/// Save what the window looks like when this names a folder.
fn shot(harness: &mut Harness<App>, name: &str) {
    if let Some(dir) = std::env::var_os("SHOTS") {
        harness.run_steps(2);
        harness.render().unwrap().save(PathBuf::from(dir).join(name).with_extension("png")).unwrap();
    }
}

/// Twenty seconds of a tune that's different for each `seed`, at 120 BPM.
fn write_song(path: &Path, seed: u32) {
    let mut left = vec![0f32; 44_100 * 20];
    let mut dice = seed.wrapping_mul(7919) + 17;
    for beat in 0..38 {
        dice = dice.wrapping_mul(1_103_515_245).wrapping_add(12345);
        let pitch = 0.02 + (dice >> 16 & 31) as f32 * 0.004;
        for i in 0..15_000 {
            left[22_050 * beat + 4410 + i] += (i as f32 * pitch).sin() * 0.6 * (-(i as f32) / 5000.0).exp();
        }
    }
    Audio { rate: 44_100, right: left.clone(), left }.write_ogg(path).unwrap();
}

/// Stands in for yt-dlp: a playlist of a good song, a missing one and another good one.
#[cfg(unix)]
fn fake_downloader(dir: &Path) -> Downloader {
    use std::os::unix::fs::PermissionsExt;
    (1..4).for_each(|n| write_song(&dir.join(format!("music{n}.ogg")), n));
    let script = r#"#!/bin/sh
here=$(dirname "$0")
for last; do :; done
case "$*" in
*--flat-playlist*)
  case $last in
  *nothing*) echo "ERROR: no such playlist" >&2; exit 1 ;;
  esac
  for n in 1 2 3; do echo "{\"webpage_url\": \"https://example.com/$n\", \"title\": \"Band - Song $n\", \"playlist_title\": \"Pop/Punk\"}"; done
  exit ;;
esac
echo "$last" >> "$here/fetched"
if [ "$last" = https://example.com/2 ] && [ ! -e "$here/fixed" ]; then
  echo "ERROR: Video unavailable" >&2; exit 1
fi
if [ -e "$here/refusals" ]; then
  left=$(cat "$here/refusals")
  if [ "$left" -gt 0 ]; then
    echo $((left - 1)) > "$here/refusals"
    echo "ERROR: unable to download video data: HTTP Error 403: Forbidden" >&2; exit 1
  fi
fi
while [ "$1" != --output ]; do shift; done
cp "$here/music${last##*/}.ogg" "$(dirname "$2")/audio.ogg"
echo "{\"title\": \"Band - Song ${last##*/} (Official Video)\"}"
"#;
    let program = dir.join("yt-dlp");
    std::fs::write(&program, script).unwrap();
    std::fs::set_permissions(&program, std::fs::Permissions::from_mode(0o755)).unwrap();
    Downloader::with_program(program)
}

#[cfg(not(unix))]
fn fake_downloader(_dir: &Path) -> Downloader {
    Downloader::with_program("/none".into())
}

/// A window on its own songs folder, with nothing in it.
fn window(dir: &Path) -> Harness<'static, App> {
    window_with(dir, fake_downloader(dir))
}

fn window_with(dir: &Path, downloader: Downloader) -> Harness<'static, App> {
    let mut harness = Harness::builder().with_size(egui::vec2(1100.0, 680.0)).build_eframe(|cc| App::new(cc, vec![]));
    let (ctx, library) = (harness.ctx.clone(), Library::new(&harness.ctx));
    let app = harness.state_mut();
    app.queue = Queue::with(downloader, Arc::new(fake), move || ctx.request_repaint());
    app.repos = Repos::with(Arc::new(|_: &Repo, _: Option<&Listing>| Err("no internet".into())));
    app.extra = get_ready();
    app.notifier = Arc::new(|_| {});
    app.view = View::Nothing;
    (app.songs_folder, app.library) = (dir.join("Songs"), library);
    harness.state().library.look_at_all(&dir.join("Songs"));
    wait(&mut harness, |app| app.library.loaded);
    harness
}

fn click(harness: &mut Harness<App>, label: &str) {
    // A picked song's name is also above its options.
    let found = harness.query_all_by_label(label).find(|n| n.accesskit_node().role() != egui::accesskit::Role::Label);
    found.unwrap_or_else(|| panic!("there's no {label}")).click();
    harness.run_steps(4);
}

fn type_in(harness: &mut Harness<App>, field: &str, text: &str) {
    harness.get_by(|n| n.label().as_deref() == Some(field) && n.is_text_input()).focus();
    harness.run_steps(2);
    harness.key_press_modifiers(egui::Modifiers::COMMAND, Key::A);
    harness.run_steps(1);
    harness.event(egui::Event::Text(text.into()));
    harness.run_steps(3);
}

fn idle(app: &App) -> bool {
    !app.queue.entries.is_empty() && !app.queue.working()
}

/// Is this many songs on the shelf of a mix?
fn has(mix: &Path, count: usize) -> impl Fn(&App) -> bool {
    let mix = mix.to_path_buf();
    move |app| !app.queue.working() && app.library.mix(&mix).is_some_and(|m| m.songs.len() == count)
}

#[cfg(unix)]
#[test]
fn a_mix_from_start_to_end() {
    let dir = scratch("window");
    let (songs, mix) = (dir.join("Songs"), dir.join("Songs/Road Trip"));
    write_song(&dir.join("Some Band - A Song.ogg"), 9);
    std::fs::write(dir.join("Some Band - Not Music.mp3"), "nope").unwrap();
    let said = Arc::new(Mutex::new(Vec::new()));
    let mut harness = window(&dir);
    let sayings = said.clone();
    harness.state_mut().notifier = Arc::new(move |text| sayings.lock().unwrap().push(text.to_string()));
    shot(&mut harness, "1-empty");

    harness.get_by_label("MY MIXES");
    harness.get_all_by_label("New mix").next().unwrap().click();
    harness.run_steps(3);
    type_in(&mut harness, "Name, or a link to a playlist", "../elsewhere");
    shot(&mut harness, "2-new-mix");
    click(&mut harness, "Create");
    assert!(harness.state().dialog.is_some(), "a name that leads elsewhere was taken");
    type_in(&mut harness, "Name, or a link to a playlist", "Road Trip");
    click(&mut harness, "Create");
    assert!(mix.is_dir() && harness.state().view == View::Mix(mix.clone()));

    // Links and files together, all into this mix, even a whole playlist.
    click(&mut harness, "Add songs");
    shot(&mut harness, "3-add-songs");
    harness.event(egui::Event::Text("https://example.com/playlist".into()));
    let Some(Dialog::Add { files, .. }) = &mut harness.state_mut().dialog else { panic!() };
    files.extend(["Some Band - A Song.ogg", "Some Band - Not Music.mp3", "notes.txt"].map(|n| dir.join(n)));
    harness.run_steps(3);
    shot(&mut harness, "4-add-filled");
    click(&mut harness, "Add");
    assert!(harness.state().dialog.is_none());
    harness.step();
    shot(&mut harness, "5-working");
    wait(&mut harness, has(&mix, 3));
    for name in ["Some Band - A Song", "Band - Song 1", "Band - Song 3"] {
        assert!(existing_song(&mix.join(name)).is_some(), "{name}");
    }
    assert_eq!(*said.lock().unwrap(), ["3 songs ready, 2 songs didn't work"]);
    shot(&mut harness, "6-made");
    assert!(harness.query_by_label("Stop").is_none(), "there's nothing to stop any more");

    // What failed says why, and can have another go.
    click(&mut harness, "Song 2");
    harness.get_by_label("Video unavailable");
    shot(&mut harness, "7-failed");
    std::fs::write(dir.join("fixed"), "").unwrap();
    click(&mut harness, "Try again");
    wait(&mut harness, has(&mix, 4));
    let song = mix.join("Band - Song 2");
    assert_eq!(harness.state().picked, [Pick::Song(song.clone())], "it should stay picked once it's made");
    click(&mut harness, "Not Music");
    click(&mut harness, "Remove");
    assert!(harness.query_by_label("Not Music").is_none());

    // The same playlist again changes nothing.
    let before = std::fs::read_to_string(dir.join("fetched")).unwrap();
    harness.state_mut().add(&mix, "https://example.com/playlist", vec![]);
    wait(&mut harness, |app| app.queue.entries.len() == 3 && idle(app));
    assert!(harness.state().queue.entries.iter().all(|e| e.state == State::AlreadyThere));
    assert_eq!(std::fs::read_to_string(dir.join("fetched")).unwrap(), before);

    // Another name is just saved, and something about the notes means making it again.
    click(&mut harness, "Song 2");
    shot(&mut harness, "8-song");
    assert!(harness.query_by_label("Save").is_none());
    let marked = |song: &Path| std::fs::metadata(song.join("song.ogg")).unwrap().modified().unwrap();
    let made = marked(&song);
    type_in(&mut harness, "Title", "Better Name");
    shot(&mut harness, "9-changed");
    click(&mut harness, "Save");
    wait(&mut harness, |app| app.library.song(&song).is_some_and(|s| s.title == "Better Name"));
    assert_eq!(marked(&song), made, "it was made again for its name");
    assert!(harness.query_all_by_label("Better Name").count() >= 2);
    assert!(harness.query_by_label("Save").is_none());
    let settings = || maker::reopen(&song).unwrap().1;
    let before = settings();
    remade(&mut harness, &song);
    click(&mut harness, "Regenerate");
    wait(&mut harness, |app| has(&mix, 4)(app) && app.queue.entries.iter().any(|e| e.state == State::Done));
    assert_ne!(settings(), before);
    assert_eq!(harness.state().library.song(&song).unwrap().title, "Better Name");

    // Several at once.
    click(&mut harness, "Song 1");
    harness.key_down_modifiers(egui::Modifiers::COMMAND, Key::A);
    harness.key_up_modifiers(egui::Modifiers::COMMAND, Key::A);
    harness.run_steps(3);
    assert_eq!(harness.state().picked.len(), 4);
    shot(&mut harness, "10-several");
    harness.state_mut().picked.truncate(2);
    harness.run_steps(3);
    harness.get_by_label("2 songs");
    click(&mut harness, "Regenerate");
    wait(&mut harness, |app| {
        app.queue.entries.iter().filter(|e| e.state == State::Done).count() == 2 && has(&mix, 4)(app)
    });
    click(&mut harness, "Delete");
    harness.get_by_label("Delete 2 songs?");
    shot(&mut harness, "11-delete");
    harness.get_all_by_label("Delete").last().unwrap().click();
    wait(&mut harness, has(&mix, 2));
    assert_eq!(std::fs::read_dir(&mix).unwrap().count(), 2);

    // The mix itself. Clicking it goes back from a song to the mix.
    click(&mut harness, "Song 3");
    assert!(harness.query_by_label("Delete mix").is_none());
    shot(&mut harness, "12-faded");
    click(&mut harness, "Road Trip");
    assert!(harness.state().picked.is_empty() && harness.query_by_label("Delete mix").is_some());
    shot(&mut harness, "12-mix");
    type_in(&mut harness, "Name", "Long Drive");
    harness.key_press(Key::Enter);
    let renamed = songs.join("Long Drive");
    wait(&mut harness, has(&renamed, 2));
    assert!(!mix.exists() && harness.state().view == View::Mix(renamed.clone()));
    click(&mut harness, "Delete mix");
    harness.get_all_by_label("Delete mix").last().unwrap().click();
    wait(&mut harness, |app| app.library.mixes.is_empty());
    assert!(!renamed.exists() && songs.exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[cfg(unix)]
#[test]
fn a_playlist_can_become_a_mix() {
    let dir = scratch("playlist");
    std::fs::write(dir.join("fixed"), "").unwrap();
    // Being turned away often, spread over three songs, doesn't matter in the end.
    std::fs::write(dir.join("refusals"), "9").unwrap();
    let mut harness = window(&dir);
    harness.get_all_by_label("New mix").next().unwrap().click();
    harness.run_steps(3);
    type_in(&mut harness, "Name, or a link to a playlist", "https://example.com/playlist");
    harness.key_press(Key::Enter);
    harness.run_steps(3);
    let mix = dir.join("Songs/Pop_Punk");
    wait(&mut harness, has(&mix, 3));
    assert_eq!(harness.state().view, View::Mix(mix.clone()));
    assert!(!dir.join("Songs/New mix").exists());

    // Songs are recognised by their link, whatever they're called.
    let song = mix.join("Band - Song 3");
    std::fs::rename(&song, mix.join("My favourite")).unwrap();
    std::fs::remove_dir_all(mix.join("Band - Song 1")).unwrap();
    std::fs::remove_file(dir.join("fetched")).unwrap();
    harness.state().library.look_at_all(&dir.join("Songs"));
    wait(&mut harness, has(&mix, 2));
    harness.state_mut().add(&mix, "https://example.com/playlist", vec![]);
    wait(&mut harness, has(&mix, 3));
    assert!(!song.exists());
    assert_eq!(std::fs::read_to_string(dir.join("fetched")).unwrap(), "https://example.com/1\n");

    // Never let in: it stops, and says why.
    std::fs::write(dir.join("refusals"), "9999").unwrap();
    let other = dir.join("Songs/Other");
    harness.state_mut().add(&other, "https://example.com/playlist", vec![]);
    wait(&mut harness, |app| app.queue.entries.len() == 3 && idle(app));
    let refused = |e: &Entry| matches!(&e.state, State::Failed(why) if why.contains("403"));
    assert!(harness.state().queue.entries.iter().all(refused));
    std::fs::remove_dir_all(&dir).unwrap();
}

/// Share some songs of `mix` into a folder that's laid out like a repository.
fn share(harness: &mut Harness<App>, mix: &Path, to: &Path) {
    let folders = Shelf::new(mix).songs().iter().map(|s| s.folder.clone()).collect();
    let ctx = harness.ctx.clone();
    harness.state_mut().take_picked(&ctx, Picked::Share(folders, to.to_path_buf()));
    wait(harness, |app| !matches!(&app.dialog, Some(Dialog::Share(s)) if s.busy()));
    harness.state_mut().dialog = None;
}

#[cfg(unix)]
#[test]
fn songs_from_a_repo() {
    let dir = scratch("repo");
    std::fs::write(dir.join("fixed"), "").unwrap();
    write_song(&dir.join("Loner - No Link.ogg"), 8);
    let mut harness = window(&dir);
    let (mix, repo) = (dir.join("Songs/Pop Punk"), dir.join("repo"));
    harness.state_mut().add(&mix, "https://example.com/playlist", vec![dir.join("Loner - No Link.ogg")]);
    wait(&mut harness, has(&mix, 4));
    share(&mut harness, &mix, &repo);
    let shared = repo.join("Pop Punk");
    assert_eq!(std::fs::read_dir(&shared).unwrap().count(), 4, "there should be a file for each song");
    let file = shared.join(format!("Band - Song 1.{EXTENSION}"));
    let first = Pack::open(&file).unwrap();
    assert_eq!((first.songs.len(), first.songs[0].link.as_deref()), (1, Some("https://example.com/1")));
    // One song goes in exactly the file that was asked for.
    let one = dir.join(format!("one.{EXTENSION}"));
    let ctx = harness.ctx.clone();
    harness.state_mut().take_picked(&ctx, Picked::Share(vec![mix.join("Band - Song 3")], one.clone()));
    wait(&mut harness, |_| one.exists());

    // Somebody else, who has one of them in another mix.
    let other = dir.join("other");
    std::fs::create_dir_all(other.join("Songs/Mine")).unwrap();
    for file in ["fixed", "music1.ogg"] {
        std::fs::copy(dir.join(file), other.join(file)).unwrap();
    }
    let mut harness = window(&other);
    let theirs = other.join("Songs");
    harness.state_mut().add(&theirs.join("Mine"), "", vec![one]);
    wait(&mut harness, idle);
    // That file has a link, so its music comes by itself.
    wait(&mut harness, has(&theirs.join("Mine"), 1));
    assert_eq!(existing_song(&theirs.join("Mine/Band - Song 3")), Some(Existing::Shared));

    let from = repo.clone();
    harness.state_mut().repos =
        Repos::with(Arc::new(move |r: &Repo, _: Option<&Listing>| Ok(Listing::pretend(r.id(), &from, EXTENSION))));
    click(&mut harness, "Add a repo");
    type_in(&mut harness, "Link", "nonsense");
    click(&mut harness, "Add");
    harness.get_by_label("That isn't a link to a GitHub repo");
    shot(&mut harness, "20-add-repo");
    type_in(&mut harness, "Link", "https://github.com/Somebody/their-songs");
    harness.key_press(Key::Enter);
    wait(&mut harness, |app| !app.repos.listings().is_empty());
    harness.get_by_label("their-songs");
    harness.get_by_label("Pop Punk").click();
    harness.run_steps(4);
    shot(&mut harness, "21-repo-mix");
    let have = |app: &App, name: &str| {
        let listing = &app.repos.listings()[0];
        app.have(listing, listing.items.iter().find(|i| i.name == name).unwrap()).clone()
    };
    assert_eq!(have(harness.state(), "Band - Song 3"), Have::Yes(theirs.join("Mine/Band - Song 3")));
    assert_eq!(have(harness.state(), "Band - Song 1"), Have::No);

    // One of them, and then the rest. Nothing comes twice.
    click(&mut harness, "Song 1");
    shot(&mut harness, "22-repo-song");
    click(&mut harness, "Add song");
    let added = theirs.join("Pop Punk");
    wait(&mut harness, has(&added, 1));
    assert!(matches!(have(harness.state(), "Band - Song 1"), Have::Yes(_)));
    click(&mut harness, "Song 1");
    click(&mut harness, "Add the other 2");
    wait(&mut harness, has(&added, 2));
    assert_eq!(existing_song(&added.join("Band - Song 2")), Some(Existing::Shared));
    assert!(!added.join("Band - Song 3").exists(), "it's in another mix already");

    // One without a link waits for somebody's own music, and not just any.
    shot(&mut harness, "23-needs-music");
    click(&mut harness, "No Link");
    harness.get_by_label("Pick file…");
    shot(&mut harness, "24-needs-music-song");
    let waiting = harness.state().queue.entries.iter().find(|e| e.needs_music()).unwrap().id;
    harness.state_mut().take_picked(&ctx, Picked::Music(waiting, other.join("music1.ogg")));
    wait(&mut harness, idle);
    assert!(harness.state().queue.entry(waiting).unwrap().needs_music(), "the wrong music was taken");
    harness.state_mut().take_picked(&ctx, Picked::Music(waiting, dir.join("Loner - No Link.ogg")));
    wait(&mut harness, has(&added, 3));
    harness.state_mut().picked.clear();
    harness.run_steps(3);
    shot(&mut harness, "25-repo-added");
    assert!(
        harness
            .query_by_label_contains("Add ")
            .is_none_or(|n| n.accesskit_node().label().as_deref() == Some("Add a repo"))
    );

    // A newer version is offered, but never comes by itself.
    let tags =
        stepmaker::Tags { title: "Song 1".into(), artist: "Band".into(), genre: "Newer".into(), ..Default::default() };
    edit(&mix.join("Band - Song 1"), &tags, 0.0).unwrap();
    Pack { mix: "Pop Punk".into(), songs: vec![Song::of(&mix.join("Band - Song 1")).unwrap()] }.save(&file).unwrap();
    let app = harness.state_mut();
    app.repos.refresh(&ctx);
    wait(&mut harness, |app| matches!(have(app, "Band - Song 1"), Have::Older(_)));
    shot(&mut harness, "26-update");
    click(&mut harness, "Update 1 song");
    wait(&mut harness, |app| matches!(have(app, "Band - Song 1"), Have::Yes(_)) && idle(app));
    assert_eq!(Song::of(&added.join("Band - Song 1")).unwrap().genre, "Newer");

    // It's all still known without internet.
    let saved = harness.state().repos.save();
    assert_eq!(Repos::new(Some(&saved)).listings()[0].items.len(), 4);
    click(&mut harness, "Settings");
    click(&mut harness, "Repos");
    shot(&mut harness, "27-settings-repos");
    click(&mut harness, "Remove");
    assert!(
        harness.state().repos.all.is_empty() && harness.state().view == View::Nothing
            || harness.state().library.mixes.len() == 2
    );
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn what_was_made_by_hand_is_kept() {
    let dir = scratch("kept");
    write_song(&dir.join("Band - Mine.ogg"), 4);
    let mut harness = window_with(&dir, Downloader::with_program("/none".into()));
    let mix = dir.join("Songs/Mix");
    harness.state_mut().add(&mix, "", vec![dir.join("Band - Mine.ogg")]);
    wait(&mut harness, has(&mix, 1));
    let song = mix.join("Band - Mine");
    crate::maker::tests::change_notes(&song);
    assert_eq!(existing_song(&song), Some(Existing::Edited));
    harness.state().library.look_at(&mix);
    wait(&mut harness, |app| app.library.song(&song).is_some_and(|s| s.existing == Existing::Edited));

    // Adding it again leaves it alone.
    harness.state_mut().add(&mix, "", vec![dir.join("Band - Mine.ogg")]);
    wait(&mut harness, idle);
    assert_eq!(existing_song(&song), Some(Existing::Edited));
    click(&mut harness, "Mine");
    click(&mut harness, "Regenerate");
    harness.get_by_label("Replace its notes?");
    click(&mut harness, "Cancel");
    assert_eq!(existing_song(&song), Some(Existing::Edited));
    click(&mut harness, "Regenerate");
    harness.get_all_by_label("Regenerate").last().unwrap().click();
    harness.run_steps(3);
    wait(&mut harness, idle);
    assert_eq!(existing_song(&song), Some(Existing::Current));
    let backup = Shelf::new(&crate::queue::backups().unwrap().join("Mix"));
    assert!(backup.songs().iter().any(|s| s.title == "Mine" && s.existing == Existing::Edited));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn songs_made_elsewhere_are_only_looked_at() {
    let dir = scratch("elsewhere");
    write_song(&dir.join("Band - Mine.ogg"), 5);
    let theirs = dir.join("Songs/Classics/Folder");
    std::fs::create_dir_all(&theirs).unwrap();
    std::fs::write(theirs.join("x.sm"), "#TITLE:Classic;\n#ARTIST:Old Band;\n#CREDIT:Somebody;\n").unwrap();
    std::fs::write(theirs.join("notes.mid"), "notes").unwrap();
    std::fs::write(theirs.join("song.ini"), "[song]\nname = Classic\nartist = Old Band\n").unwrap();
    let mut harness = window_with(&dir, Downloader::with_program("/none".into()));
    let mix = dir.join("Songs/Classics");
    wait(&mut harness, has(&mix, 1));
    click(&mut harness, "Classics");
    for label in ["Delete mix", "Name", "Share…"] {
        assert!(harness.query_by_label(label).is_none(), "{label}");
    }
    shot(&mut harness, "13-elsewhere");
    click(&mut harness, "Classic");
    harness.get_by_label("Open folder");
    for label in ["Delete", "Regenerate", "Title", "done", "old"] {
        assert!(harness.query_by_label(label).is_none(), "{label}");
    }
    harness.key_press(egui::Key::Delete);
    harness.run_steps(3);
    assert!(harness.state().dialog.is_none());

    // Not even together with one of our own, and not by any other way.
    harness.state_mut().add(&mix, "", vec![dir.join("Band - Mine.ogg")]);
    wait(&mut harness, has(&mix, 2));
    wait(&mut harness, idle);
    assert!(!only_ours(&mix) && only_ours(&mix.join("Band - Mine")));
    harness.state_mut().delete(vec![mix.clone()]);
    harness.state_mut().delete(vec![theirs.clone()]);
    harness.state_mut().delete(vec![mix.join("Band - Mine")]);
    assert!(theirs.join("x.sm").is_file() && !mix.join("Band - Mine").exists());
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn can_be_stopped_and_goes_on_later() {
    let dir = scratch("stop");
    (0..12).for_each(|n| write_song(&dir.join(format!("Band - {n}.ogg")), n));
    let mut harness = window_with(&dir, Downloader::with_program("/none".into()));
    let said = Arc::new(Mutex::new(0));
    let count = said.clone();
    harness.state_mut().notifier = Arc::new(move |_| *count.lock().unwrap() += 1);
    let mix = dir.join("Songs/Many");
    harness.state_mut().queue.hold(true);
    harness.state_mut().add(&mix, "", (0..12).map(|n| dir.join(format!("Band - {n}.ogg"))).collect());
    wait(&mut harness, |app| app.queue.entries.len() == 12);
    let lines = harness.state().queue.unfinished();
    assert!(lines.lines().count() > 5, "{lines}");
    wait(&mut harness, |app| app.queue.entries.iter().any(|e| e.state == State::Done));
    click(&mut harness, "Stop");
    assert!(!harness.state().queue.working());
    assert_eq!(harness.state().queue.unfinished(), "");
    // Only what was already being made gets finished.
    std::thread::sleep(Duration::from_secs(1));
    harness.run_steps(3);
    assert!(std::fs::read_dir(&mix).unwrap().count() < 12);
    assert_eq!(*said.lock().unwrap(), 0, "whoever stopped it knows");

    // Closing it instead, it goes on next time.
    let mut harness = window_with(&dir, Downloader::with_program("/none".into()));
    harness.state_mut().unfinished = Some(lines.clone());
    wait(&mut harness, |app| app.library.mix(&mix).is_some_and(|m| m.songs.len() >= lines.lines().count()));
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn settings_and_first_run() {
    let dir = scratch("settings");
    let mut harness = window_with(&dir, Downloader::with_program("/none".into()));
    harness.state_mut().songs_folder = PathBuf::new();
    harness.run_steps(3);
    harness.get_by_label(maker::SONGS_FOLDER);
    shot(&mut harness, "30-first-run");
    let ctx = harness.ctx.clone();
    harness.state_mut().take_picked(&ctx, Picked::SongsFolder(None));
    harness.run_steps(3);
    harness.get_by_label(maker::NOT_FOUND);
    harness.state_mut().take_picked(&ctx, Picked::SongsFolder(Some(dir.join("Songs"))));
    harness.run_steps(3);
    assert!(harness.query_by_label("Choose…").is_none());

    click(&mut harness, "Settings");
    shot(&mut harness, "31-settings");
    for tab in ["New songs", "Credits"] {
        click(&mut harness, tab);
        shot(&mut harness, &format!("32-settings-{tab}"));
    }
    click(&mut harness, "Close");
    assert!(harness.state().dialog.is_none() && harness.query_by_label("Update available").is_none());

    let release = |version: &str| stepmaker::update::Release {
        version: version.parse().unwrap(),
        page: "https://example.com".into(),
        url: String::new(),
        sha256: String::new(),
    };
    let all = ["99.1.0-alpha.2", "99.0.0", "0.9.0", "0.1.0-alpha.1"].map(release).to_vec();
    harness.state_mut().news.tests = Some(false);
    harness.state_mut().news.take(Ok(all));
    harness.run_steps(3);
    shot(&mut harness, "33-update");
    click(&mut harness, "Update available");
    shot(&mut harness, "34-versions");
    harness.get_by_label("99.1.0-alpha.2");
    click(&mut harness, "Test versions too");
    assert_eq!(harness.state().news.tests, Some(true));
    harness.state_mut().news.take(Err("no internet".into()));
    harness.run_steps(3);
    harness.get_by_label("Couldn't check: no internet");
    harness.state_mut().news.bar = Bar::Failed("no internet".into());
    harness.run_steps(3);
    harness.get_by_label("Couldn't update: no internet");
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn songs_are_in_order_of_their_titles() {
    let dir = scratch("order");
    for (folder, title) in [("A - z", "zebra"), ("B - b", "Banana"), ("C - a", "apple")] {
        let song = dir.join("Songs/Mix").join(folder);
        std::fs::create_dir_all(&song).unwrap();
        std::fs::write(song.join("x.sm"), format!("#TITLE:{title};\n")).unwrap();
        std::fs::write(song.join("notes.mid"), "notes").unwrap();
        std::fs::write(song.join("song.ini"), format!("[song]\nname = {title}\n")).unwrap();
    }
    let mut harness = window_with(&dir, Downloader::with_program("/none".into()));
    let mix = dir.join("Songs/Mix");
    wait(&mut harness, has(&mix, 3));
    let titles = |lines: Vec<Line>| lines.into_iter().map(|l| l.title).collect::<Vec<_>>();
    assert_eq!(titles(harness.state().lines_of_mix(&mix)), ["apple", "Banana", "zebra"]);
    let item = |name: &str| Item { mix: "Mix".into(), name: name.into(), path: name.into(), version: "1".into() };
    let mut listing = Listing::pretend("a/b", &mix.join("A - z"), "none");
    listing.items = ["A - Zoo", "B - ape"].map(item).to_vec();
    assert_eq!(titles(harness.state().lines_of_repo(&listing, "Mix")), ["ape", "Zoo"]);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[test]
fn names_for_mixes() {
    for good in ["Pop Punk", "90's & more", "Café"] {
        assert!(is_name(good), "{good}");
    }
    for bad in ["", "..", ".hidden", "a/b", "a\\b", "what?", "ends in a dot."] {
        assert!(!is_name(bad), "{bad}");
    }
}

/// With a copy of a real repository in `REPO`: every song can be read, has a link, and is recognised.
#[test]
#[ignore = "needs a repository"]
fn a_real_repo() {
    let folder = PathBuf::from(std::env::var_os("REPO").unwrap());
    let listing = Listing::pretend("a/b", &folder, EXTENSION);
    println!("{:?}: {} songs", listing.mixes(), listing.items.len());
    for item in &listing.items {
        let pack = Pack::read(&listing.fetch(item).unwrap()).unwrap();
        let [song] = &pack.songs[..] else { panic!("{} has {} songs", item.path, pack.songs.len()) };
        assert!(song.link.is_some() && pack.mix == item.mix, "{}", item.path);
        // As the version that made these would have called its folder.
        let folder: String = format!("{} - {}", song.artist, song.title).chars().take(80).collect();
        let shelved = Shelved {
            folder: folder.trim().into(),
            existing: Existing::Current,
            link: None,
            title: song.title.clone(),
            artist: song.artist.clone(),
            origin: None,
        };
        assert!(shelved.keys().contains(&stepmaker::key(&item.name)), "{}", item.path);
    }
}
