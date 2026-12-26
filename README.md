# CineVault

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

## Development

```bash
cargo test
```

Tests need FFmpeg and use a local mock server. To work on the dashboard with sample data, run this and open `http://127.0.0.1:7979/#token=secret`:

```bash
cargo test --test engine demo -- --ignored
```

| Path | Contents |
| --- | --- |
| `src/download.rs` | Queue, transfers, resume, post-processing |
| `src/hls.rs` | Stream playlists |
| `src/policy.rs` | Which addresses may be fetched |
| `src/media.rs`, `src/subs.rs` | FFmpeg, file names, subtitles |
| `src/providers/` | One adapter per catalog |
| `src/recommend.rs` | Recommendations and the assistant |
| `src/api.rs`, `ui/` | Local API and dashboard |
| `extension/` | Browser extension |

To add a catalog, write a module in `src/providers/` that returns `Item` and `Detail`, and call it from `search` and `title` in `src/api.rs`.

## Security

The app listens only on your own computer and requires the access token for every request. API keys are stored unencrypted in the app's database; on Linux and macOS only your account can read that file. The extension reads a page only when you open it, or on sites where you turn on the download button.
