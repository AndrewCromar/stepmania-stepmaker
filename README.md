# stepmania-stepmaker

Turn your own audio files into playable dance songs for
[Project OutFox](https://projectoutfox.com/) and StepMania.

Give it a song and it finds the beat, then writes five 4-panel difficulties,
Beginner to Challenge. It's one Python script that runs offline, with no AI
model to download.

- **Steps follow the singing.** While someone sings, their rhythm leads and the drums fill in.
- **Arrows follow the melody.** Higher notes lean toward up, lower notes toward down.
- **Repeated sections repeat their steps**, so you can learn a chorus.
- **Feet alternate** without crossovers, and holds land on long sung notes.
- **Tempo changes are followed**, for songs not played to a click.

## Install

You need Python 3.9 or newer, [ffmpeg](https://ffmpeg.org/download.html) and numpy.

```bash
git clone https://github.com/AndrewCromar/stepmania-stepmaker
cd stepmania-stepmaker
pip install -r requirements.txt
```

On Arch Linux, use `sudo pacman -S ffmpeg python-numpy` instead of `pip`.

## Use

```bash
python3 stepmaker.py song.mp3
python3 stepmaker.py ~/Music/road-trip -o "Road Trip"
```

Give it files, folders or both. The `-o` folder is the pack, and **its name is
the group you'll see in the game**. Copy that folder into the game's `Songs`
folder and restart the game. For Project OutFox on Linux that's
`~/.project-outfox/Songs`.

Title, artist, genre and cover art come from the file's tags. If there are
none, a name like `Artist - Title.mp3` works too.

## Fixing a song

Songs already made are skipped, so add `--force` to redo one.

| Problem | Try |
|---|---|
| Arrows crawl or fly, but land on the beat | `--bpm` with double or half the BPM it printed |
| Every arrow is early or late by the same amount | `--nudge 20` (later) or `--nudge -20` (earlier), in milliseconds |
| Measures start on the wrong beat | `--first-beat 1.25`, in seconds |
| Not sure if it's in sync | `--preview` writes an mp3 with a tick on every Hard step |

If *every* song is off by the same amount, it's probably audio delay. Fix that
in the game's settings instead.

Other options: `-j 4` works on four songs at once, and `--vocals FOLDER` uses
isolated vocal tracks you've already made, named `<song file name>.ogg`. Run
`python3 stepmaker.py --help` for the full list.

## Limits

- Vocals are estimated from the full mix, so loud guitars can fool it.
- Live recordings and very loose timing are the hardest to sync.
- Difficulty numbers are rough, and most songs get similar ones.
- It only makes 4-panel single charts. No doubles, guitar or drums.
- A good human stepartist still beats it. The `.sm` files open in the game's
  editor, so you can use them as a starting point.

## Sharing songs

Packs contain a copy of the music. Only share ones whose music you have
permission to share. This repo ignores audio files and charts for that reason.

## Tests

The tests synthesise their own songs, so no music is needed.

```bash
python3 -m unittest discover tests
```

## Credits

An unofficial fan project, not affiliated with StepMania or Project OutFox.
Built with Claude Code.

## License

[MIT](LICENSE)
