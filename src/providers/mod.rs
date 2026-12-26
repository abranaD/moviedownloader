//! Catalog adapters. Each one returns only what its service reports.

pub mod archive;
pub mod commons;
pub mod opensubtitles;
pub mod tmdb;

use anyhow::{bail, Result};
use reqwest::{Client, RequestBuilder};
use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Service addresses; tests point these at a local server.
#[derive(Clone)]
pub struct Bases {
    pub archive: String,
    pub commons: String,
    pub tmdb: String,
    pub opensubtitles: String,
}

impl Default for Bases {
    fn default() -> Self {
        Bases {
            archive: "https://archive.org".into(),
            commons: "https://commons.wikimedia.org".into(),
            tmdb: "https://api.themoviedb.org/3".into(),
            opensubtitles: "https://api.opensubtitles.com/api/v1".into(),
        }
    }
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Item {
    /// `archive`, `commons` or `tmdb`
    pub provider: String,
    pub id: String,
    pub title: String,
    pub year: Option<i32>,
    pub overview: String,
    pub poster: Option<String>,
    pub genres: Vec<String>,
    pub rating: Option<f64>,
    pub language: Option<String>,
    /// Why this was recommended.
    pub reason: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct FileOption {
    pub url: String,
    pub name: String,
    pub format: String,
    pub size: Option<u64>,
    pub width: Option<u32>,
    pub height: Option<u32>,
    pub sha1: Option<String>,
    pub original: bool,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct SubtitleOption {
    pub url: String,
    pub language: String,
    pub name: String,
}

/// One row of the source comparison table. `None` means "not reported".
#[derive(Clone, Debug, Default, Serialize)]
pub struct Source {
    pub provider: String,
    /// Stream, Free, Free with ads, Rent, Buy or Download
    pub availability: String,
    pub quality: Option<String>,
    pub audio: Option<String>,
    pub subtitles: Option<String>,
    pub link: Option<String>,
    /// Set when the title can be opened and downloaded inside CineVault.
    pub open: Option<Item>,
}

#[derive(Clone, Debug, Default, Serialize)]
pub struct Detail {
    #[serde(flatten)]
    pub item: Item,
    pub link: Option<String>,
    pub license: Option<String>,
    pub runtime: Option<String>,
    pub people: Vec<String>,
    pub trailer: Option<String>,
    pub files: Vec<FileOption>,
    pub subtitles: Vec<SubtitleOption>,
    pub sources: Vec<Source>,
    pub similar: Vec<Item>,
}

pub(crate) async fn get_json(service: &str, r: RequestBuilder) -> Result<Value> {
    let r = match r.send().await {
        Ok(r) => r,
        Err(_) => bail!("{service} could not be reached"),
    };
    match r.status().as_u16() {
        200 => Ok(r.json().await?),
        401 | 403 => bail!("{service} rejected the request. Check the API key in Settings"),
        404 => bail!("{service} has no such title"),
        429 => bail!("{service} is limiting requests. Try again in a minute"),
        s => bail!("{service} answered with an error ({s})"),
    }
}

/// Drops markup from descriptions; the UI shows plain text only.
pub(crate) fn plain(s: &str) -> String {
    static TAGS: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| regex::Regex::new(r"<[^>]*>").unwrap());
    let t = TAGS.replace_all(s, " ").replace("&amp;", "&").replace("&quot;", "\"").replace("&#39;", "'").replace("&nbsp;", " ");
    t.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// Many archive.org fields are either a string or a list of strings.
pub(crate) fn strings(v: &Value) -> Vec<String> {
    match v {
        Value::String(s) => vec![s.clone()],
        Value::Array(a) => a.iter().filter_map(|x| x.as_str().map(str::to_owned)).collect(),
        Value::Number(n) => vec![n.to_string()],
        _ => vec![],
    }
}

pub struct Ctx<'a> {
    pub client: &'a Client,
    pub bases: &'a Bases,
}
