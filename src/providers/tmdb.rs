//! TMDB metadata, plus streaming / rental availability that TMDB gets from JustWatch.
//! Needs a free API key. IDs look like `movie-603` or `tv-1396`.

use super::*;
use reqwest::RequestBuilder;

pub const GENRES: &[(&str, u32)] = &[
    ("action", 28),
    ("adventure", 12),
    ("animation", 16),
    ("comedy", 35),
    ("crime", 80),
    ("documentary", 99),
    ("drama", 18),
    ("family", 10751),
    ("fantasy", 14),
    ("history", 36),
    ("horror", 27),
    ("music", 10402),
    ("mystery", 9648),
    ("romance", 10749),
    ("science fiction", 878),
    ("thriller", 53),
    ("war", 10752),
    ("western", 37),
];

pub struct Tmdb<'a> {
    pub cx: Ctx<'a>,
    pub key: &'a str,
}

impl Tmdb<'_> {
    fn req(&self, path: &str) -> RequestBuilder {
        let r = self.cx.client.get(format!("{}{path}", self.cx.bases.tmdb));
        // Long keys are v4 bearer tokens, short ones v3 keys.
        if self.key.len() > 40 {
            r.bearer_auth(self.key)
        } else {
            r.query(&[("api_key", self.key)])
        }
    }

    pub async fn list(&self, path: &str, params: &[(&str, String)]) -> Result<Vec<Item>> {
        let v = get_json("TMDB", self.req(path).query(params)).await?;
        Ok(items(&v))
    }

    pub async fn search(&self, q: &str) -> Result<Vec<Item>> {
        self.list("/search/multi", &[("query", q.to_owned()), ("include_adult", "false".into())]).await
    }

    pub async fn recommendations(&self, id: &str) -> Result<Vec<Item>> {
        let (kind, n) = split(id)?;
        self.list(&format!("/{kind}/{n}/recommendations"), &[]).await
    }

    pub async fn detail(&self, id: &str, region: &str) -> Result<Detail> {
        let (kind, n) = split(id)?;
        let r = self.req(&format!("/{kind}/{n}")).query(&[("append_to_response", "videos,credits,watch/providers,recommendations")]);
        let v = get_json("TMDB", r).await?;
        let mut item = item(&v, kind).ok_or_else(|| anyhow::anyhow!("TMDB has no such title"))?;
        item.genres = names(&v["genres"], usize::MAX);
        let crew = v["credits"]["crew"].as_array().into_iter().flatten().filter(|c| c["job"] == "Director");
        let mut people: Vec<String> = crew.filter_map(|c| c["name"].as_str()).map(|n| format!("{n} (director)")).collect();
        people.extend(names(&v["credits"]["cast"], 5));
        let trailer = v["videos"]["results"].as_array().into_iter().flatten().find(|t| t["site"] == "YouTube" && t["type"] == "Trailer");
        let avail = &v["watch/providers"]["results"][region];
        let link = avail["link"].as_str().map(str::to_owned);
        let mut sources = vec![];
        for (key, label) in [("flatrate", "Stream"), ("free", "Free"), ("ads", "Free with ads"), ("rent", "Rent"), ("buy", "Buy")] {
            for name in avail[key].as_array().into_iter().flatten().filter_map(|p| p["provider_name"].as_str()) {
                sources.push(Source { provider: name.into(), availability: label.into(), link: link.clone(), ..Default::default() });
            }
        }
        Ok(Detail {
            runtime: v["runtime"].as_u64().filter(|m| *m > 0).map(|m| format!("{m} min")),
            trailer: trailer.and_then(|t| t["key"].as_str()).map(|k| format!("https://www.youtube.com/watch?v={k}")),
            link: Some(format!("https://www.themoviedb.org/{kind}/{n}")),
            similar: items(&v["recommendations"]),
            people,
            sources,
            item,
            ..Default::default()
        })
    }
}

fn split(id: &str) -> Result<(&str, u64)> {
    match id.split_once('-') {
        Some((k @ ("movie" | "tv"), n)) => Ok((k, n.parse()?)),
        _ => bail!("That is not a valid TMDB title"),
    }
}

fn names(v: &Value, max: usize) -> Vec<String> {
    v.as_array().into_iter().flatten().filter_map(|x| x["name"].as_str().map(str::to_owned)).take(max).collect()
}

fn items(v: &Value) -> Vec<Item> {
    let list = v["results"].as_array().into_iter().flatten();
    list.filter(|x| x["adult"] != true).filter_map(|x| item(x, x["media_type"].as_str().unwrap_or("movie"))).collect()
}

fn item(v: &Value, kind: &str) -> Option<Item> {
    if !matches!(kind, "movie" | "tv") {
        return None;
    }
    let title = v["title"].as_str().or(v["name"].as_str())?;
    let date = v["release_date"].as_str().or(v["first_air_date"].as_str()).unwrap_or("");
    let ids = v["genre_ids"].as_array().into_iter().flatten().filter_map(|g| g.as_u64());
    Some(Item {
        provider: "tmdb".into(),
        id: format!("{kind}-{}", v["id"].as_u64()?),
        title: title.into(),
        year: date.get(..4).and_then(|y| y.parse().ok()),
        overview: v["overview"].as_str().unwrap_or("").into(),
        poster: v["poster_path"].as_str().map(|p| format!("https://image.tmdb.org/t/p/w342{p}")),
        genres: ids.filter_map(|g| GENRES.iter().find(|x| x.1 as u64 == g)).map(|g| title_case(g.0)).collect(),
        rating: v["vote_average"].as_f64().filter(|r| *r > 0.0).map(|r| (r * 10.0).round() / 10.0),
        language: v["original_language"].as_str().map(str::to_owned),
        reason: None,
    })
}

pub fn title_case(s: &str) -> String {
    s.split(' ').map(|w| w[..1].to_uppercase() + &w[1..]).collect::<Vec<_>>().join(" ")
}
