//! HLS playlist parsing. Only finished, unencrypted streams are supported:
//! anything carrying an encryption key is refused rather than worked around.

use anyhow::{bail, Context, Result};
use serde::Serialize;
use std::collections::HashMap;
use url::Url;

#[derive(Clone, Debug, Serialize)]
pub struct Variant {
    pub url: Url,
    pub bandwidth: u64,
    pub height: Option<u32>,
    pub width: Option<u32>,
    pub codecs: Option<String>,
    pub fps: Option<f64>,
    pub hdr: bool,
    #[serde(skip)]
    pub audio_group: Option<String>,
}

#[derive(Clone, Debug, Serialize)]
pub struct AudioTrack {
    pub url: Option<Url>,
    pub language: Option<String>,
    pub name: String,
    pub default: bool,
    #[serde(skip)]
    pub group: String,
}

#[derive(Debug)]
pub struct Master {
    pub variants: Vec<Variant>,
    pub audio: Vec<AudioTrack>,
}

#[derive(Debug)]
pub struct Media {
    /// Initialization section, when the stream is fragmented MP4.
    pub init: Option<Url>,
    pub segments: Vec<Url>,
    pub duration: f64,
}

pub enum Playlist {
    Master(Master),
    Media(Media),
}

fn attrs(s: &str) -> HashMap<String, String> {
    let mut out = HashMap::new();
    let mut rest = s;
    while let Some((k, v)) = rest.split_once('=') {
        let (val, next) = match v.strip_prefix('"') {
            Some(q) => match q.split_once('"') {
                Some((val, n)) => (val, n.trim_start_matches(',')),
                None => (q, ""),
            },
            None => v.split_once(',').unwrap_or((v, "")),
        };
        out.insert(k.trim().to_owned(), val.to_owned());
        rest = next;
    }
    out
}

pub fn parse(text: &str, base: &Url) -> Result<Playlist> {
    if !text.trim_start_matches('\u{feff}').trim_start().starts_with("#EXTM3U") {
        bail!("This is not a valid stream playlist");
    }
    let mut master = Master { variants: vec![], audio: vec![] };
    let mut media = Media { init: None, segments: vec![], duration: 0.0 };
    let mut pending: Option<HashMap<String, String>> = None;
    let mut ended = false;
    for line in text.lines().map(str::trim).filter(|l| !l.is_empty()) {
        let tag = |t: &str| line.strip_prefix(t);
        if tag("#EXT-X-KEY:").or(tag("#EXT-X-SESSION-KEY:")).is_some_and(|a| attrs(a).get("METHOD").is_none_or(|m| m != "NONE")) {
            bail!("This stream is encrypted. CineVault does not bypass copy protection");
        } else if let Some(a) = tag("#EXT-X-STREAM-INF:") {
            pending = Some(attrs(a));
        } else if let Some(a) = tag("#EXT-X-MEDIA:") {
            let a = attrs(a);
            if a.get("TYPE").is_some_and(|t| t == "AUDIO") {
                master.audio.push(AudioTrack {
                    url: a.get("URI").map(|u| base.join(u)).transpose()?,
                    language: a.get("LANGUAGE").cloned(),
                    name: a.get("NAME").cloned().unwrap_or_default(),
                    default: a.get("DEFAULT").is_some_and(|d| d == "YES"),
                    group: a.get("GROUP-ID").cloned().unwrap_or_default(),
                });
            }
        } else if let Some(a) = tag("#EXT-X-MAP:") {
            let a = attrs(a);
            if a.contains_key("BYTERANGE") {
                bail!("Byte-range streams are not supported");
            }
            let init = base.join(a.get("URI").context("The stream playlist is incomplete")?)?;
            if media.init.as_ref().is_some_and(|i| *i != init) {
                bail!("Streams that change format part-way are not supported");
            }
            media.init = Some(init);
        } else if line.starts_with("#EXT-X-BYTERANGE") {
            bail!("Byte-range streams are not supported");
        } else if let Some(d) = tag("#EXTINF:") {
            media.duration += d.split(',').next().and_then(|d| d.parse::<f64>().ok()).unwrap_or(0.0);
        } else if line == "#EXT-X-ENDLIST" {
            ended = true;
        } else if !line.starts_with('#') {
            let url = base.join(line)?;
            match pending.take() {
                Some(a) => {
                    let res = a.get("RESOLUTION").and_then(|r| r.split_once('x'));
                    master.variants.push(Variant {
                        url,
                        bandwidth: a.get("AVERAGE-BANDWIDTH").or(a.get("BANDWIDTH")).and_then(|b| b.parse().ok()).unwrap_or(0),
                        width: res.and_then(|r| r.0.parse().ok()),
                        height: res.and_then(|r| r.1.parse().ok()),
                        codecs: a.get("CODECS").cloned(),
                        fps: a.get("FRAME-RATE").and_then(|f| f.parse().ok()),
                        hdr: a.get("VIDEO-RANGE").is_some_and(|r| r != "SDR"),
                        audio_group: a.get("AUDIO").cloned(),
                    })
                }
                None => media.segments.push(url),
            }
        }
    }
    if !master.variants.is_empty() {
        master.variants.sort_by_key(|v| std::cmp::Reverse((v.height.unwrap_or(0), v.bandwidth)));
        return Ok(Playlist::Master(master));
    }
    if media.segments.is_empty() {
        bail!("The stream playlist is empty");
    }
    if !ended {
        bail!("Live streams cannot be downloaded");
    }
    Ok(Playlist::Media(media))
}

impl Master {
    /// The exact height asked for, else the best below it, else the smallest. `None` means best.
    pub fn pick(&self, height: Option<u32>) -> &Variant {
        let v = &self.variants;
        match height {
            None => &v[0],
            Some(h) => v.iter().find(|x| x.height.unwrap_or(0) <= h).unwrap_or(&v[v.len() - 1]),
        }
    }

    /// Separate audio playlists to fetch with `variant`. No languages means all of them.
    pub fn pick_audio(&self, variant: &Variant, langs: &[String]) -> Vec<AudioTrack> {
        let Some(group) = &variant.audio_group else { return vec![] };
        self.audio
            .iter()
            .filter(|a| a.group == *group && a.url.is_some())
            .filter(|a| langs.is_empty() || a.language.as_deref().is_some_and(|l| langs.iter().any(|w| crate::media::same_lang(l, w))))
            .cloned()
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn base() -> Url {
        Url::parse("https://example.org/v/master.m3u8").unwrap()
    }

    #[test]
    fn parses_master_and_picks() {
        let t = "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"Hindi, main\",LANGUAGE=\"hi\",URI=\"hi.m3u8\"\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"English\",LANGUAGE=\"en\",URI=\"en.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=100,RESOLUTION=1280x720,AUDIO=\"a\",CODECS=\"avc1,mp4a\"\nlo.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=900,RESOLUTION=3840x2160,AUDIO=\"a\",VIDEO-RANGE=PQ\nhi/v.m3u8";
        let Playlist::Master(m) = parse(t, &base()).unwrap() else { panic!() };
        assert_eq!(m.pick(None).height, Some(2160));
        assert!(m.pick(None).hdr);
        assert_eq!(m.pick(Some(1080)).height, Some(720));
        assert_eq!(m.pick(Some(100)).height, Some(720));
        assert_eq!(m.pick_audio(m.pick(None), &[]).len(), 2);
        let hi = m.pick_audio(m.pick(None), &["hin".into()]);
        assert_eq!((hi.len(), hi[0].name.as_str()), (1, "Hindi, main"));
    }

    #[test]
    fn refuses_encrypted_and_live() {
        let enc = "#EXTM3U\n#EXT-X-KEY:METHOD=AES-128,URI=\"k\"\n#EXTINF:4,\na.ts\n#EXT-X-ENDLIST";
        assert!(parse(enc, &base()).err().unwrap().to_string().contains("encrypted"));
        assert!(parse("#EXTM3U\n#EXTINF:4,\na.ts", &base()).err().unwrap().to_string().contains("Live"));
        assert!(parse("#EXTM3U\n#EXT-X-KEY:METHOD=NONE\n#EXTINF:4,\na.ts\n#EXT-X-ENDLIST", &base()).is_ok());
    }
}
