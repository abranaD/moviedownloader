//! Recommendations and the movie assistant.
//!
//! The assistant is a rule-based reader, not a language model: it turns a question
//! into catalog queries and says which ones it ran, so it cannot invent titles or links.

use crate::providers::{
    archive,
    tmdb::{self, Tmdb},
    Bases, Ctx, Item,
};
use anyhow::Result;
use regex::Regex;
use reqwest::Client;
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::LazyLock;

/// A title the user saved or marked.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Saved {
    pub item: Item,
    pub watch_later: bool,
    pub favorite: bool,
    pub watched: bool,
}

impl Saved {
    pub fn key(&self) -> String {
        format!("{}:{}", self.item.provider, self.item.id)
    }
}

#[derive(Debug, Default, PartialEq)]
pub struct Intent {
    pub similar_to: Option<String>,
    /// Who streams, sells or offers this title.
    pub availability_of: Option<String>,
    pub genres: Vec<u32>,
    pub from: Option<i32>,
    pub to: Option<i32>,
    pub language: Option<&'static str>,
    pub hidden_gems: bool,
    pub best: bool,
    pub public_domain: bool,
    pub personal: bool,
    /// Asked about something no catalog reports, such as 4K or dual audio.
    pub unreported: bool,
    /// Whether anything in the question was understood.
    pub understood: bool,
}

const LANGS: &[(&str, &str)] = &[
    ("english", "en"),
    ("hindi", "hi"),
    ("nepali", "ne"),
    ("korean", "ko"),
    ("japanese", "ja"),
    ("french", "fr"),
    ("spanish", "es"),
    ("german", "de"),
    ("italian", "it"),
    ("tamil", "ta"),
    ("telugu", "te"),
    ("malayalam", "ml"),
    ("bengali", "bn"),
    ("chinese", "zh"),
];

/// Moods and loose wording, mapped to TMDB genre ids.
const MOODS: &[(&str, &[u32])] = &[
    ("mind-bending", &[878, 53]),
    ("mind bending", &[878, 53]),
    ("sci-fi", &[878]),
    ("science-fiction", &[878]),
    ("scifi", &[878]),
    ("funny", &[35]),
    ("laugh", &[35]),
    ("feel-good", &[35, 10751]),
    ("feel good", &[35, 10751]),
    ("scary", &[27]),
    ("spooky", &[27]),
    ("romantic", &[10749]),
    ("sad", &[18]),
    ("emotional", &[18]),
    ("tense", &[53]),
    ("suspense", &[53]),
    ("animated", &[16]),
    ("kids", &[10751]),
    ("epic", &[12, 28]),
    ("historical", &[36]),
    ("detective", &[9648, 80]),
];

pub fn understand(q: &str) -> Intent {
    static SIMILAR: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?i)\b(?:similar to|movies like|films like|something like|shows like)\s+(.+)").unwrap());
    static WHERE: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?i)\b(?:where (?:can|could|do) i (?:watch|see|stream|rent|buy|download|find|get)|which (?:providers?|services?) (?:offers?|has|have|streams?)|find legal (?:4k )?versions of|availability of|who streams)\s+(.+)").unwrap()
    });
    static AFTER: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?:after|since|from)\s+((?:19|20)\d\d)").unwrap());
    static BEFORE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"before\s+((?:19|20)\d\d)").unwrap());
    static DECADE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\b(?:(19|20)(\d)0|([2-9])0)s\b").unwrap());
    let low = q.to_lowercase();
    let name = |c: regex::Captures| c[1].trim().trim_matches(|c: char| "?.!\"'“”".contains(c)).trim().to_owned();
    let mut i = Intent { similar_to: SIMILAR.captures(q).map(name), ..Default::default() };
    if i.similar_to.is_none() {
        i.availability_of = WHERE.captures(q).map(name);
    }
    if i.similar_to.is_none() && i.availability_of.is_none() {
        let word = |w: &str| Regex::new(&format!(r"\b{}\b", regex::escape(w))).unwrap().is_match(&low);
        let moods = MOODS.iter().filter(|m| word(m.0)).flat_map(|m| m.1.iter().copied());
        i.genres = tmdb::GENRES.iter().filter(|g| word(g.0)).map(|g| g.1).chain(moods).collect();
        i.genres.sort();
        i.genres.dedup();
        i.language = LANGS.iter().find(|l| word(l.0)).map(|l| l.1);
        let year = |r: &Regex| r.captures(&low).and_then(|c| c[1].parse::<i32>().ok());
        i.from = year(&AFTER).map(|y| if low.contains("after") { y + 1 } else { y });
        i.to = year(&BEFORE).map(|y| y - 1);
        if let Some(c) = DECADE.captures(&low) {
            let start = match c.get(3) {
                Some(d) if d.as_str() > "2" => 1900 + d.as_str().parse::<i32>().unwrap() * 10,
                Some(_) => 2020,
                None => c[1].parse::<i32>().unwrap() * 100 + c[2].parse::<i32>().unwrap() * 10,
            };
            (i.from, i.to) = (Some(start), Some(start + 9));
        }
        i.hidden_gems = ["underrated", "hidden gem", "overlooked"].iter().any(|w| low.contains(w));
        i.best = ["best", "top rated", "excellent", "greatest"].iter().any(|w| low.contains(w));
        i.public_domain = ["public domain", "public-domain", "free movies", "free films"].iter().any(|w| low.contains(w));
        i.personal = ["my watch history", "based on my", "for me", "my taste"].iter().any(|w| low.contains(w));
    }
    i.unreported = ["4k", "1080p", "dual audio", "dual-audio", "quality", " audio"].iter().any(|w| low.contains(w));
    let blank = Intent { unreported: i.unreported, ..Default::default() };
    i.understood = i != blank;
    i
}

#[derive(Serialize, Default)]
pub struct Answer {
    pub summary: String,
    pub notes: Vec<String>,
    pub items: Vec<Item>,
    /// The client should open this title's availability page.
    pub open: Option<Item>,
}

pub struct Recommender<'a> {
    pub client: &'a Client,
    pub bases: &'a Bases,
    pub tmdb_key: &'a str,
}

impl<'a> Recommender<'a> {
    fn cx(&self) -> Ctx<'a> {
        Ctx { client: self.client, bases: self.bases }
    }

    fn tmdb(&self) -> Option<Tmdb<'a>> {
        (!self.tmdb_key.is_empty()).then(|| Tmdb { cx: self.cx(), key: self.tmdb_key })
    }

    /// Ranks catalog suggestions by how well they match what the user saved.
    pub async fn personal(&self, saved: &[Saved]) -> Result<Vec<Item>> {
        let known: HashSet<String> = saved.iter().map(|s| s.key()).collect();
        let mut taste: HashMap<String, f64> = HashMap::new();
        for s in saved {
            let w = if s.favorite {
                3.0
            } else if s.watched {
                1.5
            } else {
                1.0
            };
            for g in &s.item.genres {
                *taste.entry(g.to_lowercase()).or_default() += w;
            }
        }
        let mut seeds: Vec<&Saved> = saved.iter().collect();
        seeds.sort_by_key(|s| (!s.favorite, !s.watched));
        let mut pool: HashMap<String, (Item, f64)> = HashMap::new();
        let mut add = |list: Vec<Item>, weight: f64, why: String| {
            for (rank, mut it) in list.into_iter().enumerate() {
                let key = format!("{}:{}", it.provider, it.id);
                if known.contains(&key) {
                    continue;
                }
                it.reason.get_or_insert_with(|| why.clone());
                // Suggested by several seeds: the scores add up.
                pool.entry(key).or_insert((it, 0.0)).1 += weight / (1.0 + rank as f64 * 0.1);
            }
        };
        if let Some(t) = self.tmdb() {
            let ids = seeds.iter().filter(|s| s.item.provider == "tmdb").take(6);
            let lists = futures_util::future::join_all(ids.map(|s| async { (*s, t.recommendations(&s.item.id).await) })).await;
            for (s, r) in lists {
                add(r.unwrap_or_default(), if s.favorite { 2.0 } else { 1.0 }, format!("Because you saved {}", s.item.title));
            }
        }
        let mut top: Vec<_> = taste.iter().collect();
        top.sort_by(|a, b| b.1.total_cmp(a.1).then(a.0.cmp(b.0)));
        for (g, _) in top.iter().take(2) {
            let r = archive::search(&self.cx(), archive::Query { subject: g, ..Default::default() }, 20).await;
            add(r.unwrap_or_default(), 0.6, format!("Free to download, and you like {g}"));
        }
        let max = taste.values().cloned().fold(1.0, f64::max);
        let score = |i: &Item, base: f64| {
            let fit: f64 = i.genres.iter().filter_map(|g| taste.get(&g.to_lowercase())).sum::<f64>() / max;
            base + fit.min(2.0) + i.rating.unwrap_or(6.0) / 10.0
        };
        let mut out: Vec<(f64, Item)> = pool.into_values().map(|(i, b)| (score(&i, b), i)).collect();
        out.sort_by(|a, b| b.0.total_cmp(&a.0).then(a.1.id.cmp(&b.1.id)));
        Ok(out.into_iter().map(|x| x.1).take(24).collect())
    }

    pub async fn ask(&self, q: &str, saved: &[Saved]) -> Result<Answer> {
        let i = understand(q);
        let mut a = Answer::default();
        if i.unreported {
            a.notes.push("Catalogs do not report 4K or audio languages for each service. Open a title to see what its download files really contain.".into());
        }
        let Some(t) = self.tmdb() else {
            if i.similar_to.is_some() || i.availability_of.is_some() {
                a.summary = "Add a free TMDB key in Settings to answer this.".into();
                return Ok(a);
            }
            let subject = tmdb::GENRES.iter().find(|g| i.genres.contains(&g.1)).map_or("", |g| g.0);
            let title = if i.understood { "" } else { q };
            a.items = archive::search(&self.cx(), archive::Query { subject, title, from: i.from, to: i.to }, 24).await?;
            a.summary = "Free films from the Internet Archive.".into();
            a.notes.push("Add a free TMDB key in Settings to include current films.".into());
            return Ok(a);
        };
        if let Some(name) = i.similar_to.as_ref().or(i.availability_of.as_ref()) {
            let r = crate::media::parse_release(name);
            let hits = t.search(&r.title).await?;
            let Some(hit) = hits.iter().find(|h| r.year.is_none() || h.year == r.year).or(hits.first()) else {
                a.summary = format!("TMDB has no title matching “{name}”.");
                return Ok(a);
            };
            if i.availability_of.is_some() {
                a.summary = format!("Where to watch {}", hit.title);
                a.open = Some(hit.clone());
            } else {
                a.items = t.recommendations(&hit.id).await?;
                a.summary = format!("Similar to {}{}", hit.title, hit.year.map(|y| format!(" ({y})")).unwrap_or_default());
            }
            return Ok(a);
        }
        if i.personal {
            a.items = self.personal(saved).await?;
            a.summary = if a.items.is_empty() { "Mark a few films as favorites or watched first." } else { "Based on your saved titles" }.into();
            return Ok(a);
        }
        if i.public_domain {
            let subject = tmdb::GENRES.iter().find(|g| i.genres.contains(&g.1)).map_or("", |g| g.0);
            a.items = archive::search(&self.cx(), archive::Query { subject, from: i.from, to: i.to, ..Default::default() }, 24).await?;
            a.summary = "Free films from the Internet Archive".into();
            return Ok(a);
        }
        if !i.understood {
            a.items = t.search(q).await?;
            a.summary = format!("Titles matching “{}”", q.trim());
            return Ok(a);
        }
        let mut p: Vec<(&str, String)> = vec![("include_adult", "false".into())];
        let mut said = vec![];
        if !i.genres.is_empty() {
            p.push(("with_genres", i.genres.iter().map(|g| g.to_string()).collect::<Vec<_>>().join(",")));
            said.extend(tmdb::GENRES.iter().filter(|g| i.genres.contains(&g.1)).map(|g| g.0.to_owned()));
        }
        if let Some(y) = i.from {
            p.push(("primary_release_date.gte", format!("{y}-01-01")));
            said.push(format!("from {y}"));
        }
        if let Some(y) = i.to {
            p.push(("primary_release_date.lte", format!("{y}-12-31")));
            said.push(format!("up to {y}"));
        }
        if let Some(l) = i.language {
            p.push(("with_original_language", l.into()));
            said.push(format!("originally in {}", LANGS.iter().find(|x| x.1 == l).unwrap().0));
        }
        if i.hidden_gems {
            p.extend([("vote_average.gte", "7".into()), ("vote_count.gte", "100".into()), ("vote_count.lte", "1500".into())]);
            said.push("well rated but little seen".into());
        } else if i.best {
            p.extend([("vote_count.gte", "500".into()), ("sort_by", "vote_average.desc".into())]);
            said.push("highest rated first".into());
        }
        a.items = t.list("/discover/movie", &p).await?;
        a.summary = format!("Films: {}", said.join(", "));
        Ok(a)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn understands_the_example_questions() {
        assert_eq!(understand("Recommend movies similar to Interstellar.").similar_to.as_deref(), Some("Interstellar"));
        assert_eq!(understand("Where can I watch The Way Back (2020)?").availability_of.as_deref(), Some("The Way Back (2020)"));
        let i = understand("Best mystery movies released after 2020");
        assert_eq!((i.genres.clone(), i.from, i.best), (vec![9648], Some(2021), true));
        let i = understand("Underrated science-fiction movies");
        assert!(i.hidden_gems && i.genres == [878]);
        assert_eq!(understand("funny 90s films").from, Some(1990));
        assert!(understand("Find free public-domain movies").public_domain);
        assert!(understand("Recommend something based on my watch history").personal);
        assert!(understand("Best movies available in 4K").unreported);
        assert!(!understand("casablanca").understood);
    }
}
