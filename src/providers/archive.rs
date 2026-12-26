//! Internet Archive: public search and metadata APIs, no key needed.

use super::*;
use crate::media;
use percent_encoding::{utf8_percent_encode, AsciiSet, CONTROLS};

/// Curated film collections. Searching everything would surface unvetted uploads.
const COLLECTIONS: &str =
    "collection:(feature_films OR silent_films OR prelinger OR short_films OR animationandcartoons OR film_noir OR scifi_horror OR comedy_films)";
const PATH: &AsciiSet = &CONTROLS
    .add(b' ')
    .add(b'"')
    .add(b'#')
    .add(b'%')
    .add(b'<')
    .add(b'>')
    .add(b'?')
    .add(b'`')
    .add(b'{')
    .add(b'}')
    .add(b'[')
    .add(b']')
    .add(b'\\')
    .add(b'^')
    .add(b'|');

fn valid_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 200 && id.bytes().all(|b| b.is_ascii_alphanumeric() || b"._-".contains(&b)) && !id.starts_with('.')
}

/// Keeps letters and digits only, so user text cannot add query operators.
fn words(q: &str) -> String {
    let clean: String = q.chars().map(|c| if c.is_alphanumeric() { c } else { ' ' }).collect();
    clean.split_whitespace().filter(|w| !matches!(*w, "AND" | "OR" | "NOT" | "TO")).collect::<Vec<_>>().join(" ")
}

#[derive(Default)]
pub struct Query<'a> {
    pub title: &'a str,
    pub subject: &'a str,
    pub from: Option<i32>,
    pub to: Option<i32>,
}

pub async fn search(cx: &Ctx<'_>, q: Query<'_>, rows: u32) -> Result<Vec<Item>> {
    let mut s = format!("mediatype:movies AND {COLLECTIONS}");
    for (field, text) in [("title", words(q.title)), ("subject", words(q.subject))] {
        if !text.is_empty() {
            s += &format!(" AND {field}:({text})");
        }
    }
    if q.from.is_some() || q.to.is_some() {
        s += &format!(" AND year:[{} TO {}]", q.from.unwrap_or(1870), q.to.unwrap_or(2100));
    }
    let r = cx.client.get(format!("{}/advancedsearch.php", cx.bases.archive)).query(&[
        ("q", s.as_str()),
        ("rows", &rows.to_string()),
        ("page", "1"),
        ("output", "json"),
        ("sort[]", "downloads desc"),
        ("fl[]", "identifier"),
        ("fl[]", "title"),
        ("fl[]", "year"),
        ("fl[]", "description"),
        ("fl[]", "subject"),
        ("fl[]", "language"),
    ]);
    let v = get_json("Internet Archive", r).await?;
    Ok(v["response"]["docs"].as_array().into_iter().flatten().filter_map(|d| item(cx, d, d["identifier"].as_str()?)).collect())
}

fn item(cx: &Ctx, d: &Value, id: &str) -> Option<Item> {
    if !valid_id(id) {
        return None;
    }
    let first = |k: &str| strings(&d[k]).into_iter().next();
    let raw = first("title").unwrap_or_else(|| id.to_owned());
    let year = first("year").or_else(|| first("date")).and_then(|y| y.get(..4).and_then(|y| y.parse().ok()));
    let mut genres: Vec<String> =
        strings(&d["subject"]).iter().flat_map(|s| s.split([';', ','])).map(|s| s.trim().to_owned()).filter(|s| !s.is_empty()).collect();
    genres.truncate(6);
    Some(Item {
        provider: "archive".into(),
        id: id.into(),
        title: plain(&raw),
        year,
        overview: plain(&strings(&d["description"]).join(" ")).chars().take(600).collect(),
        poster: Some(format!("{}/services/img/{id}", cx.bases.archive)),
        genres,
        language: first("language"),
        ..Default::default()
    })
}

fn num(v: &Value) -> Option<u64> {
    v.as_u64().or_else(|| v.as_str()?.parse::<f64>().ok().map(|f| f as u64)).filter(|n| *n > 0)
}

fn language_of(name: &str) -> String {
    let stem = name.rsplit_once('.').map_or(name, |x| x.0);
    let tag = stem.rsplit(['.', '_', '-']).next().unwrap_or("").to_ascii_lowercase();
    let ok = tag.len() < stem.len() && (2..=3).contains(&tag.len()) && tag.bytes().all(|b| b.is_ascii_lowercase()) && tag != "asr";
    if ok {
        tag
    } else {
        "und".into()
    }
}

pub async fn detail(cx: &Ctx<'_>, id: &str) -> Result<Detail> {
    if !valid_id(id) {
        bail!("That is not a valid Internet Archive title");
    }
    let v = get_json("Internet Archive", cx.client.get(format!("{}/metadata/{id}", cx.bases.archive))).await?;
    let m = &v["metadata"];
    if m.is_null() {
        bail!("Internet Archive has no such title");
    }
    if v["is_dark"] == true || strings(&m["access-restricted-item"]).iter().any(|s| s == "true") {
        bail!("Internet Archive has restricted access to this title");
    }
    let mut out = Detail { item: item(cx, m, id).unwrap_or_default(), ..Default::default() };
    for f in v["files"].as_array().into_iter().flatten() {
        let Some(name) = f["name"].as_str() else { continue };
        if f["private"] == "true" || f["private"] == true {
            continue;
        }
        let ext = name.rsplit_once('.').map(|x| x.1.to_ascii_lowercase()).unwrap_or_default();
        let url = format!("{}/download/{id}/{}", cx.bases.archive, utf8_percent_encode(name, PATH));
        if media::VIDEO_EXT.contains(&ext.as_str()) {
            let dim = |k: &str| num(&f[k]).map(|n| n as u32);
            out.files.push(FileOption {
                url,
                name: name.into(),
                format: f["format"].as_str().unwrap_or(&ext).into(),
                size: num(&f["size"]),
                width: dim("width"),
                height: dim("height"),
                sha1: f["sha1"].as_str().map(str::to_owned),
                original: f["source"] == "original",
            });
            if out.runtime.is_none() {
                out.runtime = f["length"].as_str().map(|l| match l.parse::<f64>() {
                    Ok(s) => format!("{} min", (s / 60.0).round()),
                    Err(_) => l.to_owned(),
                });
            }
        } else if media::SUB_EXT.contains(&ext.as_str()) {
            out.subtitles.push(SubtitleOption { url, language: language_of(name), name: name.into() });
        }
    }
    out.files.sort_by_key(|f| std::cmp::Reverse((f.height, f.size)));
    out.people = strings(&m["director"]).into_iter().chain(strings(&m["creator"])).take(5).collect();
    out.license = strings(&m["licenseurl"]).into_iter().next().filter(|l| l.starts_with("http"));
    out.link = Some(format!("{}/details/{id}", cx.bases.archive));
    let best = out.files.iter().filter_map(|f| f.height).max();
    out.sources.push(Source {
        provider: "Internet Archive".into(),
        availability: if out.files.is_empty() { "Stream".into() } else { "Download".into() },
        quality: best.map(|h| format!("Up to {h}p")),
        audio: out.item.language.clone(),
        subtitles: Some(if out.subtitles.is_empty() { "None listed".into() } else { format!("{} files", out.subtitles.len()) }),
        link: out.link.clone(),
        open: None,
    });
    Ok(out)
}

/// Finds a downloadable copy with the same title and a matching year.
pub async fn find_same(cx: &Ctx<'_>, title: &str, year: Option<i32>) -> Result<Option<Item>> {
    let key = |s: &str| words(s).to_lowercase();
    let want = key(title);
    let hits = search(cx, Query { title, ..Default::default() }, 25).await?;
    Ok(hits.into_iter().find(|i| {
        let parsed = media::parse_release(&i.title);
        let same_title = key(&i.title) == want || key(&parsed.title) == want;
        // Without a year on both sides a remake could be mistaken for the original.
        same_title && matches!((year, i.year.or(parsed.year)), (Some(a), Some(b)) if (a - b).abs() <= 1)
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sanitizes_queries_and_ids() {
        assert_eq!(words("a) OR collection:(x \"y\""), "a collection x y");
        assert!(valid_id("night_of-the.living"));
        assert!(!valid_id("../etc") && !valid_id("a/b") && !valid_id(""));
        assert_eq!(language_of("movie.en.srt"), "en");
        assert_eq!(language_of("movie.srt"), "und");
        assert_eq!(language_of("a_long_name.srt"), "und");
    }
}
