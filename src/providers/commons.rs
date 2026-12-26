//! Wikimedia Commons: freely licensed video, no key needed.

use super::*;
use crate::media;

pub async fn search(cx: &Ctx<'_>, q: &str, rows: u32) -> Result<Vec<Item>> {
    let term = format!("filetype:video {}", q.replace([':', '"'], " "));
    let v = query(cx, &[("generator", "search"), ("gsrnamespace", "6"), ("gsrsearch", &term), ("gsrlimit", &rows.to_string())]).await?;
    let mut pages: Vec<&Value> = v["query"]["pages"].as_array().into_iter().flatten().collect();
    pages.sort_by_key(|p| p["index"].as_i64().unwrap_or(i64::MAX));
    Ok(pages.into_iter().filter_map(|p| parse(p).map(|d| d.item)).collect())
}

pub async fn detail(cx: &Ctx<'_>, id: &str) -> Result<Detail> {
    if id.is_empty() || !id.bytes().all(|b| b.is_ascii_digit()) {
        bail!("That is not a valid Wikimedia Commons title");
    }
    let v = query(cx, &[("pageids", id)]).await?;
    v["query"]["pages"].as_array().and_then(|p| p.first()).and_then(parse).ok_or_else(|| anyhow::anyhow!("Wikimedia Commons has no such video"))
}

async fn query(cx: &Ctx<'_>, extra: &[(&str, &str)]) -> Result<Value> {
    let r = cx.client.get(format!("{}/w/api.php", cx.bases.commons)).query(&[
        ("action", "query"),
        ("format", "json"),
        ("formatversion", "2"),
        ("prop", "videoinfo"),
        ("viprop", "url|size|mime|sha1|extmetadata|derivatives"),
        ("viurlwidth", "400"),
    ]);
    get_json("Wikimedia Commons", r.query(extra)).await
}

fn parse(p: &Value) -> Option<Detail> {
    let i = p["videoinfo"].as_array()?.first()?;
    let file = p["title"].as_str()?.trim_start_matches("File:");
    let url = i["url"].as_str()?;
    let meta = |k: &str| i["extmetadata"][k]["value"].as_str().map(plain).filter(|s| !s.is_empty());
    let dim = |v: &Value| v.as_u64().filter(|n| *n > 0).map(|n| n as u32);
    let release = media::parse_release(file);
    let mut files = vec![FileOption {
        url: url.into(),
        name: file.into(),
        format: i["mime"].as_str().unwrap_or("video").into(),
        size: i["size"].as_u64(),
        width: dim(&i["width"]),
        height: dim(&i["height"]),
        sha1: i["sha1"].as_str().map(str::to_owned),
        original: true,
    }];
    for d in i["derivatives"].as_array().into_iter().flatten() {
        let Some(src) = d["src"].as_str().filter(|s| *s != url) else { continue };
        files.push(FileOption {
            url: src.into(),
            name: src.rsplit('/').next().unwrap_or(file).into(),
            format: d["shorttitle"].as_str().or(d["type"].as_str()).unwrap_or("video").into(),
            width: dim(&d["width"]),
            height: dim(&d["height"]),
            ..Default::default()
        });
    }
    files.sort_by_key(|f| std::cmp::Reverse((f.height, f.original)));
    let link = i["descriptionurl"].as_str().map(str::to_owned);
    Some(Detail {
        item: Item {
            provider: "commons".into(),
            id: p["pageid"].as_u64()?.to_string(),
            title: release.title,
            year: release.year,
            overview: meta("ImageDescription").unwrap_or_default().chars().take(600).collect(),
            poster: i["thumburl"].as_str().map(str::to_owned),
            ..Default::default()
        },
        runtime: i["duration"].as_f64().map(|d| format!("{} min", (d / 60.0).ceil())),
        license: meta("LicenseShortName"),
        people: meta("Artist").into_iter().collect(),
        sources: vec![Source {
            provider: "Wikimedia Commons".into(),
            availability: "Download".into(),
            quality: files.iter().filter_map(|f| f.height).max().map(|h| format!("Up to {h}p")),
            link: link.clone(),
            ..Default::default()
        }],
        link,
        files,
        ..Default::default()
    })
}
