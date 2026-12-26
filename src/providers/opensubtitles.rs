//! OpenSubtitles.com REST API. Needs the user's own free API key.

use super::*;

pub async fn search(cx: &Ctx<'_>, key: &str, q: &str, year: Option<i32>, episode: Option<(u32, u32)>, langs: &[String]) -> Result<Value> {
    let mut langs = langs.to_vec();
    langs.sort();
    // The API wants parameters in alphabetical order and lower case.
    let mut p: Vec<(&str, String)> = vec![];
    if let Some((_, e)) = episode {
        p.push(("episode_number", e.to_string()));
    }
    p.push(("languages", langs.join(",").to_lowercase()));
    p.push(("query", q.to_lowercase()));
    if let Some((s, _)) = episode {
        p.push(("season_number", s.to_string()));
    }
    if let Some(y) = year {
        p.push(("year", y.to_string()));
    }
    let r = cx.client.get(format!("{}/subtitles", cx.bases.opensubtitles)).header("Api-Key", key).query(&p);
    let v = get_json("OpenSubtitles", r).await?;
    let rows = v["data"].as_array().into_iter().flatten().filter_map(|d| {
        let a = &d["attributes"];
        Some(serde_json::json!({
            "file_id": a["files"][0]["file_id"].as_u64()?,
            "language": a["language"],
            "release": a["release"],
            "downloads": a["download_count"],
            "hearing_impaired": a["hearing_impaired"],
        }))
    });
    Ok(rows.collect())
}

/// Asks for a temporary link to one subtitle file. Counts against the user's daily quota.
pub async fn link(cx: &Ctx<'_>, key: &str, file_id: u64) -> Result<String> {
    let r = cx
        .client
        .post(format!("{}/download", cx.bases.opensubtitles))
        .header("Api-Key", key)
        .header("Accept", "application/json")
        .json(&serde_json::json!({"file_id": file_id}));
    let v = get_json("OpenSubtitles", r).await?;
    v["link"].as_str().map(str::to_owned).ok_or_else(|| anyhow::anyhow!("OpenSubtitles did not return a file"))
}
