# stepmania-stepmaker

Turn audio files, or links to songs and playlists, into playable dance songs for
[Project OutFox](https://projectoutfox.com/) and StepMania.

Give it a song and it finds the beat, then writes five 4-panel difficulties,
Beginner to Challenge.

- **Steps follow the singing.** While someone sings, their rhythm leads and the drums fill in.
- **Arrows follow the melody.** Higher notes lean toward up, lower notes toward down.
- **Repeated sections repeat their steps**, so you can learn a chorus.
- **Feet alternate** without crossovers, and holds land on long sung notes.
- **Tempo changes are followed**, for songs not played to a click.

## Get it

Download the newest version from [Releases](https://github.com/AndrewCromar/stepmania-stepmaker/releases):

| System | File | To install |
|---|---|---|
| Windows | `windows-setup.exe` | Open it |
| Mac | `mac.dmg` | Open it and drag Stepmaker to Applications |
| Linux | `linux.tar.gz` | Unpack it and run `./install.sh` |

Stepmaker is then in your start menu or Applications, and offers new versions when
they come out. It asks GitHub for them each time it opens. The **Versions** tab in the
settings lists them all, and can offer test versions too. None of this needs an
administrator password on Windows or Linux.

To use it without installing, get `windows.zip` or `linux.tar.gz`, unpack it and open
`stepmania-stepmaker`.

To remove it, use **Installed apps** in Windows, drag it to the Trash on a Mac, or run
`~/.local/lib/stepmania-stepmaker/install.sh --uninstall` on Linux. Your songs stay.

The programs aren't signed. If Windows warns you, choose **More info**, then
**Run anyway**. On a Mac, try to open it once, then allow it under
**System Settings > Privacy & Security**.

## Use

1. Press **+** next to **My mixes** and give the mix a name, or paste a link to a playlist to make one from it. It's
   the group you'll see in the game.
2. Press **Add songs**. Paste links, or drop in music, folders and `.steppack` files. You can do something else
   while they're made: a notification says when they're all done.
3. Restart the game.

Stepmaker finds the game's `Songs` folder by itself. If it can't, it asks for it. You can change it in the settings.

Click a song to change what it's called, regenerate it, share it or delete it. Hold Ctrl or Shift to pick
several. With no song picked, the right side is about the whole mix: that's where you rename it, or make the
songs of earlier versions again. What you delete goes to the trash. Songs that weren't
made with Stepmaker are only shown, never changed. If you close Stepmaker halfway, it carries on
the next time.

## Songs from a repo

Below your mixes are the ones in repos on GitHub. Click one, then **Add mix**, or pick just a few songs. The
steps come from the repo and the music from each song's link, so nothing has to be made.

- Songs you have already, in any mix, are green and aren't added twice.
- If a link doesn't work any more, the song says **needs music**. Pick your own file for it.
- When a song in the repo changes, yours says **update**. It's only replaced if you ask for it.

[stepmania-steps](https://github.com/AndrewCromar/stepmania-steps) is in the list from the start. Press **+** to add another.

To make a repo of your own, press **Share…** on a mix and save it in the repo's folder. Each mix is a folder,
with a `.steppack` file for every song.

### From a link

Each song is downloaded, then made like any other.

- This uses [yt-dlp](https://github.com/yt-dlp/yt-dlp). If you don't have it, the app gets
  the official one and keeps it up to date.
  If you installed it yourself, update it when links stop working.
- The video's picture becomes a banner and background that fit the game's wide layout.
- Songs the mix already has are found by their link or name and aren't downloaded again.
- A playlist link adds every song in it. A link to one song in a playlist adds only that song.
- Sites sometimes refuse a download for no clear reason, so each song gets up to 10 tries.
  To retry songs that still failed, press **Try again**.
- Live streams and anything over an hour are skipped.
- Downloads are deleted when you close the app. The finished song keeps its own copy of the music.
- Only use links to music you have permission to download.

MP3, OGG, FLAC, WAV and M4A work as they are. Opus and WMA need
[ffmpeg](https://ffmpeg.org/download.html) installed.

Songs over 2:30 are shortened to about 2 minutes. Where possible it skips from one
part to a later one that sounds the same, so the song keeps its intro and ending;
otherwise it fades out after a section. Tick **Full length** in the settings to turn
that off.

Title, artist, genre and cover art come from the file's tags. If there are
none, a name like `Artist - Title.mp3` works too.

## Fixing a song

Click the song, change what's wrong, then press **Save** or **Regenerate**.

| Problem | Try |
|---|---|
| Arrows crawl or fly, but land on the beat | Speed: **Double** or **Half** |
| Every arrow is early or late by the same amount | Arrows earlier or later |
| Measures start on the wrong beat | Beat starts: **+1**, **+2** or **+3** |

If *every* song is off by the same amount, it's probably audio delay. Fix that
in the game's settings instead.

## Replacing songs

**Regenerate** makes a song again from what's in its folder, so it doesn't need the file you made it from.
**Update old songs** does that for everything in a mix that an earlier version made.

If somebody changed the steps by hand, Stepmaker asks first. The old version is kept as a backup in
`stepmania-stepmaker/backups`, where your system keeps the data of apps.

The game keeps its own copy of each song's details, so Stepmaker clears that copy when
it changes a song. If the game was open, restart it to see the new version.

## Command line

The download also has `stepmaker`, which does the same without a window:

```bash
stepmaker ~/Music/road-trip -o "Road Trip"
stepmaker "https://example.com/playlist" -o "Road Trip"
stepmaker --share "to share/Road Trip" "Road Trip"
stepmaker song.steppack -o Songs --music ~/Music
```

Run `stepmaker --help` for all the options.

## Limits

- Vocals are estimated from the full mix, so loud guitars can fool it.
- Live recordings and very loose timing are the hardest to sync.
- Difficulty numbers are rough, and most songs get similar ones.
- It only makes 4-panel single charts. No doubles, guitar or drums.
- A good human stepartist still beats it. The `.sm` files open in the game's
  editor, so you can use them as a starting point.

## Sharing songs

**Share…** saves each song as a small `.steppack` file to send to people. It has the steps, but not the music
or pictures. To add one, drop it on the window.

- It listens for the right recording, so file names don't have to match exactly.
- If your file starts earlier or later, the music is moved to fit the steps. A different version, like
  a live one, is turned down.
- Songs that were shortened are shortened the same way again.
- Only use links to music you have permission to download.

Finished song folders do contain a copy of the music. Only share those if you have permission to share
the music. This repo ignores audio files and charts for that reason.

## Building

With [Rust](https://rustup.rs) installed:

```bash
cargo run --release -p stepmaker-app
cargo test --release
```

The engine is a library in `crates/stepmaker`, so other programs can use it.

## Credits

An unofficial fan project, not affiliated with StepMania or Project OutFox.
Built with Claude Code.

## License

[MIT](LICENSE)
