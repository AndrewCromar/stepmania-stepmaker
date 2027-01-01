# What's being built

Each feature has an issue, which says how far it is. This file is the overview and how it's meant to work.

| Feature | Issue | State |
| --- | --- | --- |
| A window that's just a link box and a progress bar | #5 | replaced by #11 |
| Say when a long list is finished | #6 | in v2.1.0-alpha.1, to be tried by hand |
| Choose which versions to update to | #7 | in v2.1.0-alpha.1, to be tried by hand |
| Share songs as files, without the music | #8 | in v2.1.0-alpha.2, to be tried by hand |
| One window for everything | #11 | in v2.2.0-alpha.1, to be tried by hand |
| Get songs from repos | #12 | in v2.2.0-alpha.1, to be tried by hand |

Work happens on the `next` branch. Test versions (`-alpha`) are released from there. A finished version
is only released once it has been tried by hand.

## The window

One window instead of the easy, simple and advanced ones: **mixes | songs | options**.

- Nothing is there that isn't a button, a name or how a song is doing. The bar at the bottom only shows while
  something's going on, or when there's an update.
- Songs are added to the picked mix: links, a whole playlist, music files and `.steppack` files, all in one go. A
  new mix can also be made from a link to a playlist, which names it.
- A new name or timing is just saved. Anything else about the steps means making the song again.
- Deleting goes to the system's trash. Steps somebody changed by hand are only replaced after asking, and kept as a backup.
- What wasn't finished is saved and carries on the next time.
- Songs that weren't made with Stepmaker can only be looked at, and a mix with any of those can't be renamed or
  deleted. New songs can still be added next to them.

## Repos

- A repo has a folder for each mix, with a file for each song. The app asks GitHub what's in it when it opens,
  which takes one or two requests, and only gets a song's file when it's added.
- Songs are matched one by one: by where they came from, their name, or their link. So a song is never added
  twice, whatever mix it's in. A repo's mix and your own mix with the same name stay two things.
- GitHub gives every file a fingerprint. When it's another one than the song was added with, there's an update.

## Notifications

One when nothing is left to do, unless the window is in front or it was stopped by hand. Clicking it
isn't needed for anything. If the system can't show it, nothing happens.

## Updates

The check when the app opens stays. In the settings there's also a list of releases, a button to
look again, and an option for test versions, which starts out on for people who already use one.
Older versions are in the list too, to go back when a test version turns out bad.

## Sharing

- Every song is saved as a file of its own. Files with several songs, from before, still work.
- Music and pictures are never in it.
- To find a song in somebody's files, a pack describes which pitches get louder at every moment. That
  can't be played. It also finds the place where a song was shortened, so that isn't stored.
- The music is moved to fit the steps, never the other way round.
- Added songs count as somebody's own work, so updating a mix leaves them alone.

## Ideas, not planned

- Preview the steps before opening the game
