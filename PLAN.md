# What's being built

Each feature has an issue, which says how far it is. This file is the overview and how it's meant to work.

| Feature | Issue | State |
| --- | --- | --- |
| A window that's just a link box and a progress bar | #5 | in v2.1.0-alpha.1, to be tried by hand |
| Say when a long list is finished | #6 | in v2.1.0-alpha.1, to be tried by hand |
| Choose which versions to update to | #7 | in v2.1.0-alpha.1, to be tried by hand |
| Share songs as one file, without the music | #8 | in v2.1.0-alpha.2, to be tried by hand |

Work happens on the `next` branch. Test versions (`-alpha`) are released from there. A finished version
is only released once it has been tried by hand.

## The easiest window

There are three windows, each with a button to the next: **easy** (new), **simple** and **advanced**.
Easy is what opens the first time, and after updating from a version without it. Anyone who had chosen
advanced stays there.

- Easy has a link box that also takes dropped files, one progress bar, where songs go with a Change
  button, and nothing else to decide.
- A song's mix is fixed when it's added there: the playlist's name, the dropped folder's name, or
  `Unsorted`. In the other windows songs go in the chosen mix, as before.
- The same song in two playlists is made for both. A song its mix already has is skipped.
- Anything needed first (yt-dlp) is downloaded as soon as something is added,
  which waits until that's done.
- Songs that failed are counted at the end, with one button to try them all again.
- What wasn't finished is saved with the settings and carries on the next time.

## Notifications

One when nothing is left to do, unless the window is in front or it was stopped by hand. Clicking it
isn't needed for anything. If the system can't show it, nothing happens.

## Updates

The check when the app opens stays. In the advanced window there's also a list of releases, a button to
look again, and an option for test versions, which starts out on for people who already use one.
Older versions are in the list too, to go back when a test version turns out bad.

## Sharing

- A pack is one file, for one song or a whole mix. It's readable text.
- Music and pictures are never in it.
- To find a song in somebody's files, a pack describes which pitches get louder at every moment. That
  can't be played. It also finds the place where a song was shortened, so that isn't stored.
- The music is moved to fit the steps, never the other way round.
- Added songs count as somebody's own work, so updating a mix leaves them alone.
- Next: installing from a repo of packs, by name or from a list in the app. After that, a new look for
  the windows.

## Ideas, not planned

- Preview the steps before opening the game
