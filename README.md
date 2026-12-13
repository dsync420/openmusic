# OpenMusic

A tiny, fast, offline music player for local files, written in Rust.

OpenMusic is a rewrite of the original Python/Tkinter version, built with one goal in mind: **use as little RAM and CPU as possible** while keeping the features that matter.

## Features

- **Local library**: automatically scans the folder next to the executable (`music/`, `musica/`, `songs/`, `canciones/`, or any audio found beside it)
- **Wide format support**: MP3, OGG, WAV, FLAC and M4A (AAC/ALAC), with no external tools like ffmpeg required
- **Playlists**: create, delete, add and remove songs. Playlists are plain folders, so nothing is ever deleted from your original library
- **Cover art**: embedded covers are shown as thumbnails in the song list and in full size under the title of the current song
- **Playback controls**: play/pause, previous/next, shuffle, seek bar and volume
- **Media keys**: global hotkeys for Previous / Play-Pause / Next (e.g. `Fn+F5/F6/F7` on many laptops), working even when the window is not focused
- **Keyboard shortcuts** for quick control (see below)
- **Light / Dark theme**, switchable from the settings panel and remembered between sessions
- **Vector icons**: all buttons are drawn as vectors, so they look the same on any system with no font dependencies
- **Crash log**: unexpected errors are written to `crash.log` instead of failing silently

## Performance

Quick measurements while playing music, compared with the original Python version:

| Version | RAM (avg) | CPU (avg) |
|---------|-----------|-----------|
| Rust    | ~7.8 MB   | < 1%      |
| Python  | ~27.9 MB  | < 1%      |

RAM usage is roughly **3.6x lower**. CPU usage is near zero in both versions and the small differences are within measurement noise. These are informal tests on a small number of samples, so your results may vary.

How it stays light:

- Slint UI with the software renderer (no GPU, no web view)
- Covers decoded on a background thread and downscaled before being kept in memory
- A single 250 ms timer that only does work while a song is playing
- Size-optimized release build with LTO and stripped symbols

## Controls

| Action | Input |
|--------|-------|
| Play / pause | `Space`, `F6`, or the play button |
| Previous track | `F5` or the previous button |
| Next track | `F7` or the next button |
| Play a song | Double-click it |
| Select a song | Click it |
| Seek | Click or drag the progress bar |
| Close settings | `Esc` or click outside the panel |
| Global media keys | Previous / Play-Pause / Next |

Pressing "previous" after the first 3 seconds of a song restarts it instead of going back.

## Project layout

```
OpenMusic/
├── assets/
│   ├── icon.ico        # executable icon
│   └── icon.png        # window icon
├── src/
│   └── main.rs
├── ui/
│   └── main.slint
├── build.rs
└── Cargo.toml
```

At runtime, the executable looks for these folders next to it:

```
openmusic.exe
music/            # your songs (or musica/, songs/, canciones/)
playlists/        # created automatically
settings.ini      # created automatically (theme)
crash.log         # only created if something goes wrong
```

## Building

Requirements:

- [Rust](https://www.rust-lang.org/tools/install) (stable)
- On Windows: the MSVC toolchain (Visual Studio Build Tools)

```
cargo run --release
```

The optimized executable is produced at `target/release/openmusic.exe`.

### Setting the executable icon

Place `icon.ico` in `assets/`. `build.rs` embeds it using `winresource`, and the window icon is loaded from `assets/icon.png`. If the icon does not update in Explorer after rebuilding, it is Windows' icon cache: rename or move the `.exe`.

## Tech stack

| Purpose | Crate |
|---------|-------|
| GUI | [Slint](https://slint.dev) (software renderer) |
| Audio output and decoding | [rodio](https://github.com/RustAudio/rodio) |
| M4A decoding | [symphonia](https://github.com/pdeljanov/Symphonia) |
| Tags and cover art | [lofty](https://github.com/Serial-ATA/lofty-rs) |
| Image resizing | [image](https://github.com/image-rs/image) |
| Global media keys | [global-hotkey](https://github.com/tauri-apps/global-hotkey) |
| Shuffle | [rand](https://github.com/rust-random/rand) |

## Notes and limitations

- Seeking in M4A files is approximate (it can land a fraction of a second before the target)
- Global media keys can be unavailable if another application has already claimed them
- Songs are matched by file name when marking the currently playing track in a playlist
- Primarily developed and tested on Windows

## License

Add your license here.