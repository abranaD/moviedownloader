# CineVault

[![CI](https://github.com/abranaD/moviedownloader/actions/workflows/ci.yml/badge.svg)](https://github.com/abranaD/moviedownloader/actions/workflows/ci.yml)

A download manager and movie finder in two parts:

- **Desktop app** (Rust): downloads, library, subtitles, movie search and recommendations. The dashboard opens in your browser.
- **Browser extension** (Chrome, Brave, Edge): finds video files on a page and sends them to the app.

## Install

1. Install [FFmpeg](https://ffmpeg.org/download.html) and make sure `ffmpeg` and `ffprobe` are on your PATH. On Windows: `winget install Gyan.FFmpeg`.
2. Install [Rust](https://rustup.rs) 1.88 or newer, then build and start the app:

   ```bash
   cargo run --release
   ```

   The dashboard opens at `http://127.0.0.1:7878`. Keep the window open while downloading. Unfinished downloads continue the next time you start it.
3. Open `chrome://extensions`, turn on **Developer mode**, choose **Load unpacked** and select the `extension` folder.
4. Open the extension's **Options** and paste the access token shown in the app window.

Options: `--port <n>`, `--data-dir <folder>`, `--no-open`.

## API keys

Add these in Settings. Both are free.

| Key | Needed for |
| --- | --- |
| [TMDB](https://www.themoviedb.org/settings/api) | Current films, ratings, trailers, where to stream, rent or buy, and similar films |
| [OpenSubtitles](https://www.opensubtitles.com/consumers) | Subtitle search |

Without keys, Internet Archive and Wikimedia Commons search still work.

## Where it downloads from

Internet Archive, Wikimedia, Blender, NASA and the Library of Congress work straight away. Any other site can be added in Settings, or from the extension, once you confirm you have the right to download from it.

It does not download from sites known for distributing films without permission (see `src/policy.rs`), from encrypted or DRM-protected streams, from live streams, or from addresses on your local network. On a page it can't download from, use **Where to watch** in the extension to find the film on a licensed service.

## Features

- Up to 16 connections per download, pause and resume (also after a restart), automatic retry, speed limit, scheduling, queue, duplicate detection and checksum verification
- Quality choice for streams and catalog files. Resolutions are read from the source, never guessed
- Audio track detection and selection, without re-encoding
- Subtitles: built-in track extraction, SRT, VTT and ASS input, conversion, timing changes, OpenSubtitles search
- Files sorted into `Movies/Name (Year)/` and `TV Shows/Name/Season 01/`
- Source comparison, personal recommendations and a movie assistant

The assistant is rule-based, not an AI model. It turns questions such as "best mystery movies after 2020" into catalog searches, so it can't make up titles or links. Catalogs don't report quality or audio languages for each streaming service, so those cells say "Not reported".

## Documentation

- [User guide](docs/guide.md): installing, downloading, subtitles, troubleshooting
- [Development](docs/development.md): code layout, tests, CI and releases
- [Security](docs/security.md): audit results and known limits
