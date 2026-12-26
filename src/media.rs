//! File-name parsing, library paths, and ffprobe / ffmpeg integration.

use anyhow::{bail, Context, Result};
use regex::Regex;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::LazyLock;
use std::time::Duration;
use tokio::process::Command;

pub const VIDEO_EXT: &[&str] = &["mp4", "m4v", "mkv", "webm", "mov", "avi", "mpg", "mpeg", "ts", "ogv", "flv", "3gp"];
pub const AUDIO_EXT: &[&str] = &["mp3", "m4a", "flac", "ogg", "opus", "wav", "aac"];
pub const SUB_EXT: &[&str] = &["srt", "vtt", "ass", "ssa"];

/// Demuxers ffprobe/ffmpeg may use. Playlist formats are excluded because they
/// could make ffmpeg open other URLs or local files.
const FORMATS: &str = "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,avi,mpegts,mpeg,ogg,flv,mp3,flac,wav,aac,ac3,eac3";

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct Release {
    pub title: String,
    pub year: Option<i32>,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    pub height: Option<u32>,
}

static EPISODE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\bs(\d{1,2})[ ._-]?e(\d{1,3})\b").unwrap());
static YEAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(?:18[89]\d|19\d\d|20\d\d)\b").unwrap());
static HEIGHT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:(\d{3,4})p|(4k|uhd)|(8k))\b").unwrap());
static JUNK: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?i)\b(?:x26[45]|h\.?26[45]|hevc|av1|web[- ]?dl|webrip|blu[- ]?ray|bdrip|dvdrip|hdr|512kb)\b").unwrap());

/// Reads title, year, episode and resolution out of a file name or page title.
pub fn parse_release(name: &str) -> Release {
    let (stem, ext) = name.rsplit_once('.').unwrap_or((name, ""));
    let known = |e: &str| VIDEO_EXT.contains(&e) || AUDIO_EXT.contains(&e) || SUB_EXT.contains(&e) || e == "m3u8";
    let s = if known(&ext.to_ascii_lowercase()) { stem } else { name };
    let s = s.replace(['.', '_', '+'], " ");
    let ep = EPISODE.captures(&s);
    // The last year not at the very start, so "2001 A Space Odyssey 1968" works.
    let year = YEAR.find_iter(&s).filter(|m| m.start() > 0).last();
    let height = HEIGHT.captures(&s);
    let cut = [
        ep.as_ref().map(|c| c.get(0).unwrap().start()),
        year.map(|m| m.start()),
        height.as_ref().map(|c| c.get(0).unwrap().start()),
        JUNK.find(&s).map(|m| m.start()),
    ];
    let cut = cut.into_iter().flatten().filter(|p| *p > 0).min().unwrap_or(s.len());
    let title = s[..cut].trim_matches(|c: char| c.is_whitespace() || "([{-".contains(c));
    let title = title.split_whitespace().collect::<Vec<_>>().join(" ");
    Release {
        title: if title.is_empty() { s.trim().to_owned() } else { title },
        year: year.and_then(|m| m.as_str().parse().ok()),
        season: ep.as_ref().and_then(|c| c[1].parse().ok()),
        episode: ep.as_ref().and_then(|c| c[2].parse().ok()),
        height: height.and_then(|c| match (c.get(1), c.get(2)) {
            (Some(p), _) => p.as_str().parse().ok(),
            (_, Some(_)) => Some(2160),
            _ => Some(4320),
        }),
    }
}

/// Makes a string safe as one path component on Windows, macOS and Linux.
pub fn safe_name(s: &str) -> String {
    let cleaned: String = s.chars().map(|c| if c.is_control() || "<>:\"/\\|?*".contains(c) { ' ' } else { c }).collect();
    let mut out = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    while out.len() > 150 {
        out.pop();
    }
    let out = out.trim_matches(|c: char| c == '.' || c == ' ').to_owned();
    let stem = out.split('.').next().unwrap_or("").to_ascii_uppercase();
    let reserved = matches!(stem.as_str(), "CON" | "PRN" | "AUX" | "NUL")
        || (stem.len() == 4 && (stem.starts_with("COM") || stem.starts_with("LPT")) && stem.as_bytes()[3].is_ascii_digit());
    if out.is_empty() {
        "Untitled".into()
    } else if reserved {
        format!("_{out}")
    } else {
        out
    }
}

/// `Movies/Name (Year)/Name (Year) [1080p].mkv` or `TV Shows/Name/Season 01/Name S01E02.mkv`.
pub fn library_path(root: &Path, r: &Release, ext: &str) -> PathBuf {
    let title = safe_name(&r.title);
    let quality = r.height.map(|h| format!(" [{h}p]")).unwrap_or_default();
    if let Some(ep) = r.episode {
        let season = r.season.unwrap_or(1);
        return root.join("TV Shows").join(&title).join(format!("Season {season:02}")).join(format!("{title} S{season:02}E{ep:02}{quality}.{ext}"));
    }
    let base = match r.year {
        Some(y) => format!("{title} ({y})"),
        None => title,
    };
    root.join("Movies").join(&base).join(format!("{base}{quality}.{ext}"))
}

/// Appends " (2)", " (3)"… until the path is free.
pub fn free_path(p: PathBuf) -> PathBuf {
    if !p.exists() {
        return p;
    }
    let stem = p.file_stem().unwrap_or_default().to_string_lossy().into_owned();
    let ext = p.extension().map(|e| format!(".{}", e.to_string_lossy())).unwrap_or_default();
    (2..).map(|n| p.with_file_name(format!("{stem} ({n}){ext}"))).find(|q| !q.exists()).unwrap()
}

/// Rejects content that is not media, whatever its name claims.
pub fn check_magic(head: &[u8]) -> Result<()> {
    let bad = head.starts_with(b"MZ")
        || head.starts_with(b"\x7fELF")
        || head.starts_with(b"#!")
        || head.starts_with(b"PK\x03\x04")
        || head.starts_with(&[0xcf, 0xfa, 0xed, 0xfe])
        || head.starts_with(&[0xca, 0xfe, 0xba, 0xbe]);
    if bad {
        bail!("The file is a program or archive, not a video. It was deleted");
    }
    let text = String::from_utf8_lossy(&head[..head.len().min(256)]).trim_start().to_ascii_lowercase();
    if text.starts_with("<!doctype") || text.starts_with("<html") {
        bail!("The link returned a web page instead of a video");
    }
    Ok(())
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct Track {
    pub index: u32,
    /// video, audio or subtitle
    pub kind: String,
    pub codec: String,
    pub language: Option<String>,
    pub title: Option<String>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub fps: Option<f64>,
    pub hdr: bool,
    pub channels: Option<u32>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct MediaInfo {
    pub container: String,
    pub duration: Option<f64>,
    pub tracks: Vec<Track>,
    pub dual_audio: bool,
}

impl MediaInfo {
    pub fn height(&self) -> Option<u32> {
        // Letterboxed films are shorter than their nominal class, so use width too.
        let v = self.tracks.iter().find(|t| t.kind == "video")?;
        let (w, h) = (v.width?, v.height?);
        let class = [4320, 2160, 1440, 1080, 720, 480, 360];
        Some(class.into_iter().find(|c| h >= *c || w >= c * 16 / 9).unwrap_or(h))
    }
}

pub fn has_ffmpeg() -> bool {
    static OK: LazyLock<bool> = LazyLock::new(|| {
        ["ffmpeg", "ffprobe"]
            .iter()
            .all(|b| std::process::Command::new(b).arg("-version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success()))
    });
    *OK
}

/// Inspects a local path, or a loopback relay URL from `Manager::inspect`. Never pass
/// a remote URL: ffprobe follows redirects without applying the source policy.
pub async fn probe(input: &str) -> Result<MediaInfo> {
    if !has_ffmpeg() {
        bail!("FFmpeg is not installed");
    }
    let relay = input.starts_with("http://127.0.0.1:");
    let out = Command::new("ffprobe")
        .args(["-v", "error", "-format_whitelist", FORMATS, "-protocol_whitelist"])
        .arg(if relay { "http,tcp" } else { "file" })
        .args(["-show_format", "-show_streams", "-of", "json", "-i", input])
        .env_remove("http_proxy")
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output();
    let out = tokio::time::timeout(Duration::from_secs(25), out).await.context("Reading the file details took too long")??;
    if !out.status.success() {
        bail!("The file could not be read as media");
    }
    Ok(parse_probe(&serde_json::from_slice(&out.stdout)?))
}

fn parse_probe(v: &Value) -> MediaInfo {
    let text = |v: &Value| v.as_str().filter(|s| !s.is_empty()).map(str::to_owned);
    let num = |v: &Value| v.as_u64().map(|n| n as u32);
    let mut tracks = vec![];
    for s in v["streams"].as_array().into_iter().flatten() {
        let kind = s["codec_type"].as_str().unwrap_or("");
        if !matches!(kind, "video" | "audio" | "subtitle") || s["disposition"]["attached_pic"] == 1 {
            continue;
        }
        let fps = s["avg_frame_rate"].as_str().and_then(|r| r.split_once('/')).and_then(|(a, b)| {
            let (a, b): (f64, f64) = (a.parse().ok()?, b.parse().ok()?);
            (b > 0.0 && a > 0.0).then(|| (a / b * 1000.0).round() / 1000.0)
        });
        tracks.push(Track {
            index: num(&s["index"]).unwrap_or(0),
            kind: kind.into(),
            codec: text(&s["codec_name"]).unwrap_or_else(|| "unknown".into()),
            language: text(&s["tags"]["language"]).filter(|l| l != "und"),
            title: text(&s["tags"]["title"]),
            width: num(&s["width"]),
            height: num(&s["height"]),
            fps: if kind == "video" { fps } else { None },
            hdr: matches!(s["color_transfer"].as_str(), Some("smpte2084" | "arib-std-b67")),
            channels: num(&s["channels"]),
        });
    }
    let mut langs: Vec<_> = tracks.iter().filter(|t| t.kind == "audio").filter_map(|t| t.language.clone()).collect();
    langs.sort();
    langs.dedup();
    MediaInfo {
        container: v["format"]["format_name"].as_str().unwrap_or("").into(),
        duration: v["format"]["duration"].as_str().and_then(|d| d.parse().ok()),
        dual_audio: langs.len() > 1,
        tracks,
    }
}

async fn ffmpeg(args: Vec<String>) -> Result<()> {
    if !has_ffmpeg() {
        bail!("FFmpeg is needed for this step but is not installed");
    }
    let out = Command::new("ffmpeg")
        .args(["-nostdin", "-v", "error", "-y", "-protocol_whitelist", "file"])
        .args(&args)
        .stdin(Stdio::null())
        .kill_on_drop(true)
        .output()
        .await?;
    if !out.status.success() {
        let err = String::from_utf8_lossy(&out.stderr);
        bail!("FFmpeg failed: {}", err.lines().last().unwrap_or("unknown error"));
    }
    Ok(())
}

fn p(path: &Path) -> String {
    path.to_string_lossy().into_owned()
}

/// ISO 639-1 and 639-2 spellings of a language compare equal.
pub fn same_lang(a: &str, b: &str) -> bool {
    const PAIRS: &[(&str, &[&str])] = &[
        ("en", &["eng"]),
        ("hi", &["hin"]),
        ("ne", &["nep"]),
        ("es", &["spa"]),
        ("fr", &["fra", "fre"]),
        ("de", &["deu", "ger"]),
        ("it", &["ita"]),
        ("ja", &["jpn"]),
        ("ko", &["kor"]),
        ("zh", &["zho", "chi"]),
        ("pt", &["por"]),
        ("ru", &["rus"]),
        ("ar", &["ara"]),
        ("ta", &["tam"]),
        ("te", &["tel"]),
        ("bn", &["ben"]),
        ("ur", &["urd"]),
        ("mr", &["mar"]),
        ("ml", &["mal"]),
    ];
    let norm = |s: &str| {
        let s = s.to_ascii_lowercase();
        let s = s.split(['-', '_']).next().unwrap_or("").to_owned();
        PAIRS.iter().find(|(k, v)| *k == s || v.contains(&s.as_str())).map(|(k, _)| k.to_string()).unwrap_or(s)
    };
    norm(a) == norm(b)
}

/// Copies `src` to `dst` keeping only the chosen audio languages. No re-encoding.
pub async fn keep_audio(src: &Path, dst: &Path, info: &MediaInfo, langs: &[String]) -> Result<()> {
    let mut args = vec!["-format_whitelist".into(), FORMATS.into(), "-i".into(), p(src), "-map".into(), "0:v?".into(), "-map".into(), "0:s?".into()];
    let keep: Vec<_> =
        info.tracks.iter().filter(|t| t.kind == "audio" && t.language.as_deref().is_some_and(|l| langs.iter().any(|w| same_lang(l, w)))).collect();
    if keep.is_empty() {
        bail!("None of the chosen audio languages are in this file");
    }
    for t in keep {
        args.extend(["-map".into(), format!("0:{}", t.index)]);
    }
    args.extend(["-c".into(), "copy".into(), p(dst)]);
    ffmpeg(args).await
}

/// Joins one video input and any number of separate audio inputs into a file.
pub async fn mux(video: &Path, audios: &[(PathBuf, Option<String>)], dst: &Path) -> Result<()> {
    // The segments came from the network, so playlist-like formats must not be recognized.
    let input = |f: &Path| ["-format_whitelist".into(), FORMATS.into(), "-i".into(), p(f)];
    let mut args: Vec<String> = input(video).into();
    for (a, _) in audios {
        args.extend(input(a));
    }
    if audios.is_empty() {
        args.extend(["-map".into(), "0:v?".into(), "-map".into(), "0:a?".into()]);
    } else {
        args.extend(["-map".into(), "0:v".into()]);
    }
    for (i, (_, lang)) in audios.iter().enumerate() {
        args.extend(["-map".into(), format!("{}:a", i + 1)]);
        if let Some(l) = lang {
            args.extend([format!("-metadata:s:a:{i}"), format!("language={l}")]);
        }
    }
    args.extend(["-c".into(), "copy".into(), p(dst)]);
    ffmpeg(args).await
}

/// Saves an embedded text subtitle track as SRT.
pub async fn extract_subtitle(src: &Path, index: u32, dst: &Path) -> Result<()> {
    ffmpeg(vec!["-format_whitelist".into(), FORMATS.into(), "-i".into(), p(src), "-map".into(), format!("0:{index}"), "-c:s".into(), "srt".into(), p(dst)])
        .await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_names() {
        let r = parse_release("Night.of.the.Living.Dead.1968.1080p.BluRay.x264.mp4");
        assert_eq!((r.title.as_str(), r.year, r.height), ("Night of the Living Dead", Some(1968), Some(1080)));
        let r = parse_release("2001 A Space Odyssey (1968) 4K.mkv");
        assert_eq!((r.title.as_str(), r.year, r.height), ("2001 A Space Odyssey", Some(1968), Some(2160)));
        let r = parse_release("Some_Show_S02E05_720p.webm");
        assert_eq!((r.title.as_str(), r.season, r.episode), ("Some Show", Some(2), Some(5)));
        assert_eq!(parse_release("sintel.mp4").title, "sintel");
        assert_eq!(parse_release("1917.mkv").title, "1917");
        assert_eq!(parse_release("Mr. Smith Goes").title, "Mr Smith Goes");
    }

    #[test]
    fn builds_safe_library_paths() {
        let root = Path::new("/lib");
        let r = Release { title: "../../etc: a/b".into(), year: Some(1999), ..Default::default() };
        let path = library_path(root, &r, "mkv");
        assert!(path.starts_with("/lib/Movies"));
        assert!(!path.components().any(|c| c == std::path::Component::ParentDir), "{path:?}");
        let r = Release { title: "Show".into(), season: Some(1), episode: Some(2), height: Some(720), ..Default::default() };
        assert_eq!(library_path(root, &r, "mp4"), Path::new("/lib/TV Shows/Show/Season 01/Show S01E02 [720p].mp4"));
        assert_eq!(safe_name("con"), "_con");
        assert_eq!(safe_name("..."), "Untitled");
    }

    #[test]
    fn detects_non_media() {
        assert!(check_magic(b"MZ\x90").is_err());
        assert!(check_magic(b"  <!DOCTYPE html>").is_err());
        assert!(check_magic(b"\0\0\0\x20ftypisom").is_ok());
    }

    #[test]
    fn matches_language_codes() {
        assert!(same_lang("eng", "en") && same_lang("hin", "hi") && same_lang("en-US", "eng"));
        assert!(!same_lang("en", "hi"));
    }
}
