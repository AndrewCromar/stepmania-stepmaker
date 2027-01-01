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
they come out. It asks GitHub for them each time it opens. **Versions…** in the advanced
window lists them all, and can offer test versions too. None of this needs an
administrator password on Windows or Linux.

To use it without installing, get `windows.zip` or `linux.tar.gz`, unpack it and open
`stepmania-stepmaker`.

To remove it, use **Installed apps** in Windows, drag it to the Trash on a Mac, or run
`~/.local/lib/stepmania-stepmaker/install.sh --uninstall` on Linux. Your songs stay.

The programs aren't signed. If Windows warns you, choose **More info**, then
**Run anyway**. On a Mac, try to open it once, then allow it under
**System Settings > Privacy & Security**.

## Use

1. Paste a link to a song, album or playlist, or drop in songs or folders. You can do
   something else: a notification says when it's all done.
2. Restart the game.

Stepmaker finds the game's `Songs` folder by itself. If it can't, choose the folder at the
bottom. A playlist becomes a group in the game with the same name, and so does a folder. Single
songs go in a group called `Unsorted`. If you close Stepmaker halfway, it carries on the next time.

**More options** opens a window where you choose the folder songs go in yourself. It should be
inside the game's `Songs` folder, and **its name is the group you'll see in the game**.
**Advanced** there has every setting. It opens the way you left it.

### From a link

Each song is downloaded, then made like any other.

- This uses [yt-dlp](https://github.com/yt-dlp/yt-dlp). If you don't have it, the app gets
  the official one and keeps it up to date.
  If you installed it yourself, update it when links stop working.
- The video's picture becomes a banner and background that fit the game's wide layout.
- Songs the mix already has are found by their link or name and aren't downloaded again,
  unless you choose to replace them.
- A playlist link adds every song in it. A link to one song in a playlist adds only that song.
- Sites sometimes refuse a download for no clear reason, so each song gets up to 10 tries.
  To retry songs that still failed, press **Try again** or paste the same link again.
- Live streams and anything over an hour are skipped.
- Downloads are deleted when you close the app. The finished song keeps its own copy of the music.
- Only use links to music you have permission to download.

MP3, OGG, FLAC, WAV and M4A work as they are. Opus and WMA need
[ffmpeg](https://ffmpeg.org/download.html) installed.

Songs over 2:30 are shortened to about 2 minutes. Where possible it skips from one
part to a later one that sounds the same, so the song keeps its intro and ending;
otherwise it fades out after a section. Tick **Full length** in **Advanced** to turn
that off.

Title, artist, genre and cover art come from the file's tags. If there are
none, a name like `Artist - Title.mp3` works too.

## Fixing a song

Press **Advanced** before adding the song, or select it there afterwards.
Change what's wrong, then press **Make again**.

| Problem | Try |
|---|---|
| Arrows crawl or fly, but land on the beat | Speed: **Double** or **Half** |
| Every arrow is early or late by the same amount | **Later** or **Earlier** |
| Measures start on the wrong beat | **+1**, **+2** or **+3 beats** |

If *every* song is off by the same amount, it's probably audio delay. Fix that
in the game's settings instead.

## Replacing songs

Songs that are already in the output folder are skipped, and a button offers to
replace them. To give a whole mix the newest steps, press **Update mix…** in
**Advanced**. That only needs the finished songs, not the files you made them from.

Songs whose steps you edited, or that somebody else made, are only replaced if
you pick them yourself. The old version is always kept as a backup: **Open
backups** is in the same window. To undo, copy a folder back into the mix.

The game keeps its own copy of each song's details, so Stepmaker clears that copy when
it changes a song. If the game was open, restart it to see the new version.

## Command line

The download also has `stepmaker`, which does the same without a window:

```bash
stepmaker ~/Music/road-trip -o "Road Trip"
stepmaker "https://example.com/playlist" -o "Road Trip"
stepmaker --share road-trip.steppack "Road Trip"
stepmaker road-trip.steppack -o Songs --music ~/Music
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

**Share…** saves a mix, or some of its songs, as one small `.steppack` file to send to people. It has the
steps, but not the music or pictures.

To add one, drop it on the window. Then choose the folder with your music, or get the songs from their
links. Nothing has to be made again, so it takes seconds.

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
