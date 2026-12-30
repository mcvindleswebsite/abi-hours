# Load In

Puts your own audio files into the Music app, on the iPhone itself. No computer, no iTunes.

Pick files (or share them to Load In), fix the details if you like, tap **Add to Music**. The iPhone restarts at the end, and the songs are in Music under Recently Added, next to everything from Apple Music.

**Install:** paste this into Signulous. It's always the newest build.
https://github.com/mcvindleswebsite/load-in/releases/latest/download/LoadIn.ipa

## What it needs

- iOS 27 or later, because that's when an iPhone learned to pair with itself.
- [LocalDevVPN](https://github.com/jkcoxson/LocalDevVPN). It lets an app reach the phone it's running on. Load In turns it on when needed.
- Developer Mode, under Settings › Privacy & Security.
- Wi-Fi while adding songs. iOS closes this door when the phone is only on mobile data.

## Setting up, once

1. Open Load In and tap **Set up your iPhone**.
2. Turn on LocalDevVPN when it asks.
3. Tap **Get a code**, then go to Settings › Privacy & Security › Developer Mode, scroll to the bottom and tap **Pair with Load In**. Enter your passcode and the code.

## Good to know

- MP3, M4A (AAC and Apple Lossless), FLAC, WAV and AIFF go in untouched. Videos, Opus and other files iOS can read are converted first.
- Leave **Sync Library** on if you use Apple Music. Turning it off removes your downloads.
- Songs added this way are on this iPhone only. They don't sync to your other devices, and with Sync Library on, marking them as a favourite may not stick.
- To take a song out, delete it in Music like any other.
- Before every change, Load In keeps a copy of Music's library. Settings › Earlier libraries goes back to one.

## How it works

Apple gives apps no way to add songs to Music, so Load In does what a computer does. It pairs with the iPhone, copies the files into Music's folder, and adds them to Music's library, a SQLite database, with the same entries iOS writes when a computer syncs a song. Nothing that's already there is changed, and that's checked before the new library takes the old one's place: every row of the old one has to be in the new one. The restart makes Music open it.

Apple doesn't support any of this, and a future iOS may keep its library differently. Load In checks the layout first and leaves the library alone if it doesn't recognise it.

| | |
| --- | --- |
| `core/` | The Rust half: reading files, pairing, the connection, the library. `cargo test` runs it against a copy of iOS 27.2's library layout, and `tests/end-to-end.sh` (Linux, as root) adds songs to a stand-in iPhone the whole way: pairing, tunnel, files, library, restart. |
| `LoadIn/` | The app, in SwiftUI. |
| `.github/workflows/` | *Build IPA* makes the unsigned IPA. *Checks* runs the tests and puts pictures of every screen on the `screenshots` branch. |

## Thanks

To [idevice](https://github.com/jkcoxson/idevice) for the way into the phone, to [rustunes](https://github.com/fbiba/rustunes) for working out what iOS writes to its library, and to [ByeTunes](https://github.com/EduAlexxis/ByeTunes) for showing that it can all be done on the phone. Licences are in `THIRD_PARTY.txt` and in the app.
