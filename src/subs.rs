//! Subtitle parsing, conversion and timing. SRT, WebVTT and ASS/SSA in; SRT and VTT out.

use anyhow::{bail, Result};
use regex::Regex;
use std::fmt::Write;
use std::sync::LazyLock;

#[derive(Clone, Debug, PartialEq)]
pub struct Cue {
    pub start: i64,
    pub end: i64,
    pub text: String,
}

fn ms(s: &str) -> Option<i64> {
    let s = s.trim().replace(',', ".");
    let (whole, frac) = s.split_once('.').unwrap_or((&s, "0"));
    let mut secs = 0i64;
    for part in whole.split(':') {
        secs = secs.checked_mul(60)?.checked_add(part.trim().parse::<u32>().ok()? as i64)?;
    }
    let digits: String = frac.chars().take(3).collect();
    Some(secs.checked_mul(1000)? + format!("{digits:0<3}").parse::<i64>().ok()?)
}

fn stamp(t: i64, sep: char) -> String {
    format!("{:02}:{:02}:{:02}{sep}{:03}", t / 3_600_000, t / 60_000 % 60, t / 1000 % 60, t % 1000)
}

/// Decodes UTF-8 (with or without BOM), UTF-16, or falls back to Latin-1.
pub fn decode(b: &[u8]) -> String {
    let wide = |b: &[u8], f: fn([u8; 2]) -> u16| {
        String::from_utf16_lossy(&b.chunks_exact(2).map(|c| f([c[0], c[1]])).collect::<Vec<_>>())
    };
    match b {
        [0xff, 0xfe, rest @ ..] => wide(rest, u16::from_le_bytes),
        [0xfe, 0xff, rest @ ..] => wide(rest, u16::from_be_bytes),
        _ => match std::str::from_utf8(b.strip_prefix(b"\xef\xbb\xbf").unwrap_or(b)) {
            Ok(s) => s.to_owned(),
            Err(_) => b.iter().map(|c| *c as char).collect(),
        },
    }
}

pub fn parse(input: &str) -> Result<Vec<Cue>> {
    let text = input.replace("\r\n", "\n").replace('\r', "\n");
    let cues = if text.contains("[Events]") { parse_ass(&text) } else { parse_blocks(&text) };
    if cues.is_empty() {
        bail!("No subtitles were found in this file");
    }
    Ok(cues)
}

fn parse_blocks(text: &str) -> Vec<Cue> {
    let mut cues: Vec<Cue> = vec![];
    let mut lines = text.lines().peekable();
    while let Some(line) = lines.next() {
        let Some((a, b)) = line.split_once("-->") else { continue };
        let (Some(start), Some(end)) = (ms(a), b.split_whitespace().next().and_then(ms)) else { continue };
        let mut body = vec![];
        while let Some(l) = lines.next_if(|l| !l.trim().is_empty() && !l.contains("-->")) {
            body.push(l);
        }
        cues.push(Cue { start, end, text: body.join("\n") });
    }
    cues
}

fn parse_ass(text: &str) -> Vec<Cue> {
    static TAGS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\{[^}]*\}").unwrap());
    let mut cues = vec![];
    let mut fields: Vec<String> = vec![];
    for line in text.lines().skip_while(|l| l.trim() != "[Events]") {
        if let Some(f) = line.strip_prefix("Format:") {
            fields = f.split(',').map(|s| s.trim().to_ascii_lowercase()).collect();
        } else if let Some(d) = line.strip_prefix("Dialogue:") {
            let vals: Vec<&str> = d.splitn(fields.len().max(1), ',').collect();
            let get = |n: &str| fields.iter().position(|f| f == n).and_then(|i| vals.get(i)).copied();
            if let (Some(start), Some(end), Some(t)) = (get("start").and_then(ms), get("end").and_then(ms), get("text")) {
                let t = TAGS.replace_all(t, "").replace("\\N", "\n").replace("\\n", "\n").replace("\\h", " ");
                cues.push(Cue { start, end, text: t.trim().to_owned() });
            }
        }
    }
    cues.sort_by_key(|c| c.start);
    cues
}

/// Moves every cue by `delta` ms. Cues that would end before zero are dropped.
pub fn shift(cues: &[Cue], delta: i64) -> Vec<Cue> {
    cues.iter()
        .map(|c| Cue { start: c.start.saturating_add(delta).max(0), end: c.end.saturating_add(delta), text: c.text.clone() })
        .filter(|c| c.end > 0)
        .collect()
}

pub fn to_srt(cues: &[Cue]) -> String {
    let mut o = String::new();
    for (i, c) in cues.iter().enumerate() {
        let _ = write!(o, "{}\n{} --> {}\n{}\n\n", i + 1, stamp(c.start, ','), stamp(c.end, ','), c.text);
    }
    o
}

pub fn to_vtt(cues: &[Cue]) -> String {
    let mut o = String::from("WEBVTT\n\n");
    for c in cues {
        let _ = write!(o, "{} --> {}\n{}\n\n", stamp(c.start, '.'), stamp(c.end, '.'), c.text);
    }
    o
}

#[cfg(test)]
mod tests {
    use super::*;

    const SRT: &str = "1\r\n00:00:01,500 --> 00:00:03,000\r\nHello\r\nthere\r\n\r\n2\r\n01:00:00,000 --> 01:00:02,250\r\nBye\r\n";

    #[test]
    fn round_trips_srt_and_vtt() {
        let c = parse(SRT).unwrap();
        assert_eq!(c[0], Cue { start: 1500, end: 3000, text: "Hello\nthere".into() });
        assert_eq!(parse(&to_srt(&c)).unwrap(), c);
        assert_eq!(parse(&to_vtt(&c)).unwrap(), c);
        assert_eq!(parse("WEBVTT\n\n00:01.500 --> 00:03.000 align:start\nHi").unwrap()[0].start, 1500);
    }

    #[test]
    fn reads_ass() {
        let a = "[Script Info]\n[Events]\nFormat: Layer, Start, End, Style, Text\nDialogue: 0,0:00:01.50,0:00:02.00,Default,{\\i1}Hi, you\\Nthere";
        assert_eq!(parse(a).unwrap()[0], Cue { start: 1500, end: 2000, text: "Hi, you\nthere".into() });
    }

    #[test]
    fn shifts_and_clamps() {
        let c = parse(SRT).unwrap();
        assert_eq!(shift(&c, 500)[0].start, 2000);
        let s = shift(&c, -2000);
        assert_eq!((s[0].start, s[0].end), (0, 1000));
        assert_eq!(shift(&c, -4000).len(), 1);
    }

    #[test]
    fn rejects_non_subtitles() {
        assert!(parse("<html></html>").is_err());
        assert_eq!(decode(b"\xff\xfeH\0i\0"), "Hi");
        assert_eq!(decode(b"caf\xe9"), "café");
    }
}
