//! Local HTTP API and dashboard. Listens on loopback only; every /api call needs the token.

use crate::download::{friendly, AddError, Manager, Request as NewDownload, Status};
use crate::media::{self, SUB_EXT};
use crate::providers::{archive, commons, opensubtitles, tmdb::Tmdb, Bases, Ctx, Detail, Item};
use crate::recommend::{Recommender, Saved};
use crate::{policy, subs};
use axum::extract::{Path as P, Query, Request, State};
use axum::http::{header, StatusCode};
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::Deserialize;
use serde_json::{json, Value};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tower::ServiceExt;

#[derive(Clone)]
pub struct App {
    pub mgr: Arc<Manager>,
    pub bases: Bases,
    pub token: Arc<str>,
    pub logins: Logins,
}

/// Single-use codes that open the dashboard. Unlike the token, a code that ends up in
/// a process list or browser history is worthless once used, or after two minutes.
#[derive(Clone, Default)]
pub struct Logins(Arc<Mutex<HashMap<String, Instant>>>);

impl Logins {
    pub fn issue(&self) -> anyhow::Result<String> {
        let code = crate::db::random_hex()?;
        let mut m = self.0.lock().unwrap_or_else(|e| e.into_inner());
        m.retain(|_, t| t.elapsed() < LOGIN_TTL);
        m.insert(code.clone(), Instant::now());
        Ok(code)
    }

    fn redeem(&self, code: &str) -> bool {
        self.0.lock().unwrap_or_else(|e| e.into_inner()).remove(code).is_some_and(|t| t.elapsed() < LOGIN_TTL)
    }
}

const LOGIN_TTL: Duration = Duration::from_secs(120);

pub struct Error(StatusCode, Value);

impl<E: Into<anyhow::Error>> From<E> for Error {
    fn from(e: E) -> Self {
        Error(StatusCode::BAD_REQUEST, json!({"error": friendly(&e.into())}))
    }
}

impl IntoResponse for Error {
    fn into_response(self) -> Response {
        (self.0, Json(self.1)).into_response()
    }
}

type Res = Result<Json<Value>, Error>;

fn bad(msg: &str) -> Error {
    Error(StatusCode::BAD_REQUEST, json!({"error": msg}))
}

fn ok() -> Res {
    Ok(Json(json!({"ok": true})))
}

pub fn router(app: App) -> Router {
    let api = Router::new()
        .route("/status", get(status))
        .route("/settings", get(get_settings).post(set_settings))
        .route("/sources", post(add_source))
        .route("/sources/{host}", get(check_source).delete(remove_source))
        .route("/inspect", post(inspect))
        .route("/downloads", get(list).post(add))
        .route("/downloads/{id}/{action}", post(act))
        .route("/files/{id}", get(file))
        .route("/discover", get(discover))
        .route("/search", get(search))
        .route("/title/{provider}/{id}", get(title))
        .route("/recommend", get(recommend))
        .route("/ask", post(ask))
        .route("/saved", get(saved).post(save))
        .route("/subtitles/search", get(sub_search))
        .route("/subtitles/{id}", get(sub_list).post(sub_edit))
        .route("/code", post(code))
        .layer(middleware::from_fn_with_state(app.clone(), auth))
        // Added after the token check: this is how the dashboard gets the token.
        .route("/login", post(login))
        .with_state(app);
    let page = |ctype: &'static str, body: &'static str| get(move || async move { ([(header::CONTENT_TYPE, ctype)], body) });
    Router::new()
        .route("/", page("text/html; charset=utf-8", include_str!("../ui/index.html")))
        .route("/app.js", page("text/javascript; charset=utf-8", include_str!("../ui/app.js")))
        .route("/style.css", page("text/css; charset=utf-8", include_str!("../ui/style.css")))
        .nest("/api", api)
        .layer(middleware::from_fn(harden))
}

/// Rejects DNS-rebinding requests and sets security headers.
async fn harden(req: Request, next: Next) -> Response {
    let host = req.headers().get(header::HOST).and_then(|h| h.to_str().ok()).unwrap_or("");
    let name = host.rsplit_once(':').map_or(host, |x| x.0);
    if !matches!(name, "127.0.0.1" | "localhost") {
        return StatusCode::FORBIDDEN.into_response();
    }
    let mut r = next.run(req).await;
    let h = r.headers_mut();
    let csp = "default-src 'self'; img-src 'self' https: data:; frame-ancestors 'none'; base-uri 'none'; form-action 'none'";
    h.insert("content-security-policy", csp.parse().unwrap());
    h.insert("x-content-type-options", "nosniff".parse().unwrap());
    h.insert("referrer-policy", "no-referrer".parse().unwrap());
    h.insert("cache-control", "no-store".parse().unwrap());
    r
}

async fn auth(State(app): State<App>, req: Request, next: Next) -> Response {
    let bearer = req.headers().get(header::AUTHORIZATION).and_then(|h| h.to_str().ok()).and_then(|h| h.strip_prefix("Bearer "));
    // <video> elements cannot send headers, so file playback may use a query token.
    let query = req.uri().path().contains("/files/").then(|| req.uri().query()).flatten().and_then(|q| q.strip_prefix("token="));
    let given = bearer.or(query).unwrap_or("").as_bytes();
    let want = app.token.as_bytes();
    let same = given.len() == want.len() && given.iter().zip(want).fold(0, |a, (x, y)| a | (x ^ y)) == 0;
    if !same {
        return Error(StatusCode::UNAUTHORIZED, json!({"error": "Not connected. Open CineVault from the desktop app, or paste the access token"}))
            .into_response();
    }
    next.run(req).await
}

impl App {
    fn cx(&self) -> Ctx<'_> {
        Ctx { client: &self.mgr.client, bases: &self.bases }
    }
}

async fn code(State(app): State<App>) -> Res {
    Ok(Json(json!({"code": app.logins.issue()?})))
}

#[derive(Deserialize)]
struct Login {
    code: String,
}

async fn login(State(app): State<App>, Json(l): Json<Login>) -> Res {
    if !app.logins.redeem(&l.code) {
        return Err(Error(StatusCode::UNAUTHORIZED, json!({"error": "This link was already used or has expired"})));
    }
    Ok(Json(json!({"token": &*app.token})))
}

async fn status(State(app): State<App>) -> Json<Value> {
    let v = app.mgr.views();
    let done = v.iter().filter(|x| x.job.status == Status::Done);
    Json(json!({
        "version": env!("CARGO_PKG_VERSION"),
        "ffmpeg": media::has_ffmpeg(),
        "active": v.iter().filter(|x| x.job.status == Status::Running).count(),
        "speed": v.iter().map(|x| x.speed).sum::<u64>(),
        "done": done.clone().count(),
        "total_bytes": done.map(|x| x.job.downloaded).sum::<u64>(),
    }))
}

fn public_settings(s: &crate::db::Settings) -> Value {
    let mut v = json!(s);
    let o = v.as_object_mut().unwrap();
    // Keys can be replaced but never read back.
    for k in ["tmdb_key", "opensubtitles_key"] {
        let set = o.remove(k).is_some_and(|x| x != "");
        o.insert(format!("{k}_set"), set.into());
    }
    o.insert("builtin_hosts".into(), json!(policy::BUILTIN_HOSTS));
    v
}

async fn get_settings(State(app): State<App>) -> Json<Value> {
    Json(public_settings(&app.mgr.settings()))
}

async fn set_settings(State(app): State<App>, Json(patch): Json<serde_json::Map<String, Value>>) -> Res {
    let s = app.mgr.update_settings(|s| {
        let mut v = json!(s);
        for (k, x) in patch {
            // Sources are changed only through /sources, which asks for confirmation.
            if k != "trusted_hosts" && v.get(&k).is_some() {
                v[&k] = x;
            }
        }
        *s = serde_json::from_value(v).map_err(|_| anyhow::anyhow!("One of the settings has an invalid value"))?;
        s.region = s.region.trim().to_uppercase();
        s.tmdb_key = s.tmdb_key.trim().into();
        s.opensubtitles_key = s.opensubtitles_key.trim().into();
        Ok(())
    })?;
    Ok(Json(public_settings(&s)))
}

#[derive(Deserialize)]
struct NewSource {
    host: String,
    #[serde(default)]
    rights_confirmed: bool,
}

async fn add_source(State(app): State<App>, Json(n): Json<NewSource>) -> Res {
    let host = policy::normalize_host(&n.host)?;
    if !n.rights_confirmed {
        return Err(bad("Confirm that you have the right to download from this site"));
    }
    let s = app.mgr.update_settings(|s| {
        if !s.trusted_hosts.contains(&host) {
            s.trusted_hosts.push(host);
        }
        Ok(())
    })?;
    Ok(Json(public_settings(&s)))
}

/// Tells the extension what to offer on a site.
async fn check_source(State(app): State<App>, P(host): P<String>) -> Json<Value> {
    let trusted = policy::is_trusted(&host, &app.mgr.settings().trusted_hosts);
    Json(json!({"blocked": policy::is_blocked(&host), "authorized": trusted}))
}

async fn remove_source(State(app): State<App>, P(host): P<String>) -> Res {
    let s = app.mgr.update_settings(|s| {
        s.trusted_hosts.retain(|h| *h != host);
        Ok(())
    })?;
    Ok(Json(public_settings(&s)))
}

#[derive(Deserialize)]
struct Inspect {
    url: String,
    page_url: Option<String>,
}

async fn inspect(State(app): State<App>, Json(i): Json<Inspect>) -> Res {
    Ok(Json(app.mgr.inspect(&i.url, i.page_url.as_deref()).await?))
}

async fn list(State(app): State<App>) -> Json<Value> {
    Json(json!(app.mgr.views()))
}

async fn add(State(app): State<App>, Json(n): Json<NewDownload>) -> Res {
    match app.mgr.add(n) {
        Ok(id) => Ok(Json(json!({"id": id}))),
        Err(AddError::Rejected(e)) => Err(e.into()),
        Err(AddError::Duplicate(id)) => Err(Error(StatusCode::CONFLICT, json!({"error": "This is already in your downloads", "duplicate": id}))),
    }
}

async fn act(State(app): State<App>, P((id, action)): P<(i64, String)>) -> Res {
    let m = &app.mgr;
    match action.as_str() {
        "pause" => m.pause(id)?,
        "resume" => m.resume(id)?,
        "cancel" => m.cancel(id)?,
        "remove" => m.remove(id)?,
        "open" => open::that_detached(finished(&app, id)?)?,
        "folder" => open::that_detached(finished(&app, id)?.parent().unwrap_or(Path::new(".")))?,
        _ => return Err(bad("Unknown action")),
    }
    ok()
}

fn finished(app: &App, id: i64) -> Result<PathBuf, Error> {
    let path = app.mgr.job(id).and_then(|j| j.path).ok_or_else(|| bad("This download is not finished"))?;
    if path.exists() {
        Ok(path)
    } else {
        Err(bad("The file was moved or deleted"))
    }
}

async fn file(State(app): State<App>, P(id): P<i64>, req: Request) -> Result<Response, Error> {
    let r = tower_http::services::ServeFile::new(finished(&app, id)?).oneshot(req).await;
    Ok(r.into_response())
}

async fn discover(State(app): State<App>) -> Json<Value> {
    let (s, cx) = (app.mgr.settings(), app.cx());
    let mut rows = vec![];
    let mut push = |name: &str, r: anyhow::Result<Vec<Item>>| {
        rows.push(match r {
            Ok(items) => json!({"name": name, "items": items}),
            Err(e) => json!({"name": name, "items": [], "error": friendly(&e)}),
        });
    };
    if !s.tmdb_key.is_empty() {
        let t = Tmdb { cx: app.cx(), key: &s.tmdb_key };
        let region = [("region", s.region.clone())];
        let gems = [("vote_average.gte", "7.3".to_owned()), ("vote_count.gte", "100".into()), ("vote_count.lte", "1200".into())];
        let (a, b, c, d) = tokio::join!(
            t.list("/trending/movie/week", &[]),
            t.list("/movie/now_playing", &region),
            t.list("/movie/top_rated", &[]),
            t.list("/discover/movie", &gems),
        );
        push("Trending this week", a);
        push("Recently released", b);
        push("Top rated", c);
        push("Hidden gems", d);
    }
    let q = |subject| archive::Query { subject, ..Default::default() };
    let (a, b, c) = tokio::join!(archive::search(&cx, q(""), 20), archive::search(&cx, q("science fiction"), 20), archive::search(&cx, q("comedy"), 20));
    push("Free to download: most popular", a);
    push("Free to download: science fiction", b);
    push("Free to download: comedy", c);
    Json(json!({"rows": rows, "tmdb": !s.tmdb_key.is_empty()}))
}

#[derive(Deserialize)]
struct Q {
    q: String,
}

async fn search(State(app): State<App>, Query(q): Query<Q>) -> Res {
    let q = q.q.trim();
    if q.is_empty() {
        return Err(bad("Type a title to search for"));
    }
    let (s, cx) = (app.mgr.settings(), app.cx());
    let t = Tmdb { cx: app.cx(), key: &s.tmdb_key };
    let (a, b, c) = tokio::join!(
        async {
            if s.tmdb_key.is_empty() {
                None
            } else {
                Some(t.search(q).await)
            }
        },
        archive::search(&cx, archive::Query { title: q, ..Default::default() }, 24),
        commons::search(&cx, q, 12),
    );
    let mut groups = vec![];
    let mut push = |name: &str, r: anyhow::Result<Vec<Item>>| {
        groups.push(match r {
            Ok(items) => json!({"name": name, "items": items}),
            Err(e) => json!({"name": name, "items": [], "error": friendly(&e)}),
        })
    };
    if let Some(a) = a {
        push("Films and shows: where to watch", a);
    }
    push("Internet Archive: free to download", b);
    push("Wikimedia Commons: free to download", c);
    Ok(Json(json!({"groups": groups, "tmdb": !s.tmdb_key.is_empty()})))
}

async fn title(State(app): State<App>, P((provider, id)): P<(String, String)>) -> Res {
    let (s, cx) = (app.mgr.settings(), app.cx());
    let d: Detail = match provider.as_str() {
        "archive" => archive::detail(&cx, &id).await?,
        "commons" => commons::detail(&cx, &id).await?,
        "tmdb" if s.tmdb_key.is_empty() => return Err(bad("Add a TMDB key in Settings first")),
        "tmdb" => {
            let mut d = Tmdb { cx: app.cx(), key: &s.tmdb_key }.detail(&id, &s.region).await?;
            // Offer an in-app download when an open catalog has the same film.
            if let Ok(Some(hit)) = archive::find_same(&cx, &d.item.title, d.item.year).await {
                d.sources.push(crate::providers::Source {
                    provider: "Internet Archive".into(),
                    availability: "Download".into(),
                    audio: hit.language.clone(),
                    open: Some(hit),
                    ..Default::default()
                });
            }
            d
        }
        _ => return Err(bad("Unknown catalog")),
    };
    let saved = app.mgr.db.saved::<Saved>()?.into_iter().find(|x| x.item.provider == provider && x.item.id == id);
    let mut v = json!(d);
    v["saved"] = json!(saved);
    v["region"] = json!(s.region);
    Ok(Json(v))
}

macro_rules! recommender {
    ($app:expr, $s:expr) => {
        Recommender { client: &$app.mgr.client, bases: &$app.bases, tmdb_key: &$s.tmdb_key }
    };
}

async fn recommend(State(app): State<App>) -> Res {
    let s = app.mgr.settings();
    Ok(Json(json!(recommender!(app, s).personal(&app.mgr.db.saved()?).await?)))
}

async fn ask(State(app): State<App>, Json(q): Json<Q>) -> Res {
    if q.q.trim().is_empty() || q.q.len() > 500 {
        return Err(bad("Ask a question of up to 500 characters"));
    }
    let s = app.mgr.settings();
    Ok(Json(json!(recommender!(app, s).ask(&q.q, &app.mgr.db.saved()?).await?)))
}

async fn saved(State(app): State<App>) -> Res {
    Ok(Json(json!(app.mgr.db.saved::<Saved>()?)))
}

async fn save(State(app): State<App>, Json(s): Json<Saved>) -> Res {
    if s.watch_later || s.favorite || s.watched {
        app.mgr.db.put_saved(&s.key(), &s)?;
    } else {
        app.mgr.db.delete_saved(&s.key())?;
    }
    ok()
}

/// Subtitle files stored next to a finished video.
fn sidecars(video: &Path) -> Vec<String> {
    let stem = format!("{}.", video.file_stem().unwrap_or_default().to_string_lossy());
    let mut v: Vec<String> = std::fs::read_dir(video.parent().unwrap_or(Path::new(".")))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|e| e.file_name().into_string().ok())
        .filter(|n| n.starts_with(&stem) && n.rsplit_once('.').is_some_and(|x| SUB_EXT.contains(&x.1)))
        .collect();
    v.sort();
    v
}

async fn sub_list(State(app): State<App>, P(id): P<i64>) -> Res {
    let path = finished(&app, id)?;
    let tracks = app.mgr.job(id).and_then(|j| j.media).map(|m| m.tracks).unwrap_or_default();
    let embedded: Vec<_> = tracks.into_iter().filter(|t| t.kind == "subtitle").collect();
    Ok(Json(json!({"files": sidecars(&path), "embedded": embedded})))
}

#[derive(Deserialize)]
#[serde(tag = "action", rename_all = "lowercase")]
enum SubEdit {
    Shift { file: String, ms: i64 },
    Convert { file: String, to: String },
    Extract { track: u32, language: Option<String> },
    Fetch { file_id: u64, language: String },
}

async fn sub_edit(State(app): State<App>, P(id): P<i64>, Json(e): Json<SubEdit>) -> Res {
    let video = finished(&app, id)?;
    // Only names from the listing are accepted, so a request cannot reach other files.
    let find =
        |name: &str| sidecars(&video).into_iter().find(|n| n == name).map(|n| video.with_file_name(n)).ok_or_else(|| bad("That subtitle file does not exist"));
    match e {
        SubEdit::Shift { file, ms } => {
            let path = find(&file)?;
            let cues = subs::shift(&subs::parse(&subs::decode(&std::fs::read(&path)?))?, ms);
            if cues.is_empty() {
                return Err(bad("That shift would remove every subtitle"));
            }
            let vtt = path.extension().is_some_and(|x| x == "vtt");
            if !vtt && path.extension().is_none_or(|x| x != "srt") {
                return Err(bad("Convert this file to SRT before changing its timing"));
            }
            std::fs::write(&path, if vtt { subs::to_vtt(&cues) } else { subs::to_srt(&cues) })?;
        }
        SubEdit::Convert { file, to } => {
            let path = find(&file)?;
            let cues = subs::parse(&subs::decode(&std::fs::read(&path)?))?;
            let text = match to.as_str() {
                "srt" => subs::to_srt(&cues),
                "vtt" => subs::to_vtt(&cues),
                _ => return Err(bad("Subtitles can be converted to SRT or VTT")),
            };
            std::fs::write(media::free_path(path.with_extension(to)), text)?;
        }
        SubEdit::Extract { track, language } => {
            let lang = media::safe_name(language.as_deref().unwrap_or("und"));
            media::extract_subtitle(&video, track, &media::free_path(video.with_extension(format!("{lang}.srt")))).await?;
        }
        SubEdit::Fetch { file_id, language } => {
            let key = app.mgr.settings().opensubtitles_key;
            let link = opensubtitles::link(&app.cx(), &key, file_id).await?;
            let raw = app.mgr.text(&url::Url::parse(&link)?, 5 << 20).await?;
            let text = subs::to_srt(&subs::parse(&subs::decode(&raw))?);
            std::fs::write(media::free_path(video.with_extension(format!("{}.srt", media::safe_name(&language)))), text)?;
        }
    }
    sub_list(State(app), P(id)).await
}

#[derive(Deserialize)]
struct SubQuery {
    q: String,
    year: Option<i32>,
    season: Option<u32>,
    episode: Option<u32>,
}

async fn sub_search(State(app): State<App>, Query(q): Query<SubQuery>) -> Res {
    let s = app.mgr.settings();
    if s.opensubtitles_key.is_empty() {
        return Err(bad("Add a free OpenSubtitles key in Settings to search for subtitles"));
    }
    let ep = q.season.zip(q.episode);
    Ok(Json(opensubtitles::search(&app.cx(), &s.opensubtitles_key, &q.q, q.year, ep, &s.subtitle_languages).await?))
}
