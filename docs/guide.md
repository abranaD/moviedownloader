[Overview](index.md) · [User guide](guide.md) · [Development](development.md) · [Security](security.md)

# User guide

## Install

### 1. FFmpeg

CineVault uses FFmpeg to read quality and audio details, pick audio tracks and save streams.

| System | Command |
| --- | --- |
| Windows | `winget install Gyan.FFmpeg` |
| macOS | `brew install ffmpeg` |
| Ubuntu, Debian | `sudo apt install ffmpeg` |

### 2. The app

If the [releases page](https://github.com/abranaD/moviedownloader/releases) has a download for your system, unzip it and run `cinevault`. The app is not code-signed, so Windows and macOS may warn you the first time.

To build it yourself, install [Rust](https://rustup.rs) 1.88 or newer and run this in the project folder:

```bash
cargo run --release
```

The dashboard opens in your browser. Keep the app's window open while downloading.

### 3. The extension

1. Open `chrome://extensions` (`brave://extensions` in Brave).
2. Turn on **Developer mode**.
3. Choose **Load unpacked** and select the `extension` folder.
4. Open the extension's options and paste the access token shown in the app's window.

### 4. Free keys (recommended)

Add these in **Settings**.

| Key | Turns on |
| --- | --- |
| [TMDB](https://www.themoviedb.org/settings/api) | Current films, ratings, trailers, similar films, and where to watch |
| [OpenSubtitles](https://www.opensubtitles.com/consumers) | Subtitle search |

## Download a film

**From search:** open **Search** or **Discover**, choose a title, and pick a version under **Download**.

**From a link:** paste a video or `.m3u8` link in **Downloads** and choose **Check link**. You see what the file really contains before it starts.

![Choosing audio languages before a download](images/choose.png)

**From a web page:** open the extension on the page. To get a floating download button on a site, tick **Show the download button** in the extension.

<img src="images/extension.png" alt="The extension showing a detected video with its audio and subtitle languages" width="380">

## Which sites work

Internet Archive, Wikimedia, Blender, NASA and the Library of Congress work straight away. You can add any other site after confirming that you have the right to download from it.

These do not work:

- Sites known for distributing films without permission
- Encrypted or DRM-protected video, such as Netflix
- Live streams

On such a page, use **Where to watch** in the extension to find the film on a licensed service.

## Subtitles

Open **Subtitles** and choose a finished film. You can save built-in subtitles as files, convert between SRT and VTT, search OpenSubtitles, and fix timing: a positive number shows subtitles later, a negative one earlier.

## Movie assistant

Ask things such as "movies similar to Interstellar", "best mystery movies after 2020" or "where can I watch The Way Back (2020)". The assistant follows fixed rules and is not an AI model, so it only shows titles that the catalogs return.

## Problems

| What you see | What to do |
| --- | --- |
| The desktop app is not running | Start CineVault and leave its window open |
| Port 7878 is in use | CineVault is probably already running. Otherwise start it with `--port 7900` and set the same port in the extension's options |
| Track details are not available | Install FFmpeg, then restart CineVault |
| The site is not on your authorized sources list | Add it in **Settings**, if you have the right to download from it |
| The file did not match the checksum | The download was damaged. Choose **Retry** |
| TMDB rejected the request | Check the key in **Settings** |

## Command-line options

| Option | Purpose |
| --- | --- |
| `--port <n>` | Dashboard port. The default is 7878 |
| `--data-dir <folder>` | Where settings and history are stored |
| `--no-open` | Do not open the dashboard at startup |
