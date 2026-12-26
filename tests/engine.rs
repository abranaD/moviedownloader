//! End-to-end tests: the real engine and API against a local, misbehaving media server.

use axum::extract::{Path as P, RawQuery, Request, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::{body::Body, routing::get, Json, Router};
use cinevault::{
    api,
    db::Db,
    download::{Job, Manager, Status},
    media,
    providers::Bases,
};
use serde_json::{json, Value};
use sha1::{Digest, Sha1};
use std::path::Path;
use std::process::Command;
use std::sync::atomic::{AtomicU64, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tempfile::TempDir;
use tower::ServiceExt;

#[derive(Default)]
struct Mock {
    sent: AtomicU64,
    requests: AtomicU64,
    queries: Mutex<Vec<String>>,
}

fn big() -> Vec<u8> {
    let mut v: Vec<u8> = (0..30_000_000u32).map(|i| (i.wrapping_mul(2654435761) >> 24) as u8).collect();
    v[..12].copy_from_slice(b"\0\0\0\x20ftypisom");
    v
}

fn sha(b: &[u8]) -> String {
    Sha1::digest(b).iter().map(|x| format!("{x:02x}")).collect()
}

/// Serves ranges like a normal host; `flaky` cuts most connections short.
fn ranged(m: &Mock, req: &Request, data: &[u8], flaky: bool) -> Response {
    let n = m.requests.fetch_add(1, SeqCst);
    let range = req.headers().get("range").and_then(|r| r.to_str().ok()).and_then(|r| r.strip_prefix("bytes=")).and_then(|r| r.split_once('-'));
    let (a, b) = range.map(|(a, b)| (a.parse().unwrap(), b.parse().unwrap_or(data.len() - 1).min(data.len() - 1))).unwrap_or((0, data.len() - 1));
    if flaky && n % 5 == 1 {
        return StatusCode::SERVICE_UNAVAILABLE.into_response();
    }
    let slice = data[a..=b].to_vec();
    m.sent.fetch_add(slice.len() as u64, SeqCst);
    let cut = flaky && slice.len() > 1_000_000 && !n.is_multiple_of(3);
    let chunks: Vec<Result<Vec<u8>, std::io::Error>> = slice[..if cut { slice.len() / 2 } else { slice.len() }].chunks(65536).map(|c| Ok(c.to_vec())).collect();
    let tail = cut.then(|| Err(std::io::Error::other("cut")));
    let body = Body::from_stream(futures_util::stream::iter(chunks.into_iter().chain(tail)));
    Response::builder()
        .status(if range.is_some() { 206 } else { 200 })
        .header("content-range", format!("bytes {a}-{b}/{}", data.len()))
        .header("etag", "\"v1\"")
        .header("content-type", "application/octet-stream")
        .body(body)
        .unwrap()
}

struct Env {
    dir: TempDir,
    base: String,
    mock: Arc<Mock>,
    mgr: Arc<Manager>,
    app: Router,
}

async fn env() -> Env {
    let dir = TempDir::new().unwrap();
    let files = dir.path().join("srv");
    std::fs::create_dir_all(&files).unwrap();
    let mock = Arc::new(Mock::default());
    let data = Arc::new(big());
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", l.local_addr().unwrap());
    let (d, d2, b, b2) = (data.clone(), data.clone(), base.clone(), base.clone());
    let srv = Router::new()
        .route("/good/{f}", get(move |State(m): State<Arc<Mock>>, r: Request| async move { ranged(&m, &r, &d, false) }))
        .route("/flaky/{f}", get(move |State(m): State<Arc<Mock>>, r: Request| async move { ranged(&m, &r, &d2, true) }))
        .route("/plain/{f}", get(|| async { ([("content-type", "video/mp4")], big()[..3_000_000].to_vec()) }))
        .route("/html.mp4", get(|| async { ([("content-type", "text/html")], "<html>") }))
        .route("/exe.mp4", get(|| async { ([("content-type", "video/mp4")], b"MZ\x90 not a film".to_vec()) }))
        .route("/evil.mp4", get(|| async { (StatusCode::FOUND, [("location", "https://fmovies.to/a.mp4")]) }))
        .route("/bounce.mp4", get(|State(m): State<Arc<Mock>>, r: Request| async move {
            // Behaves for the first request, then redirects to a blocked address.
            if m.requests.fetch_add(1, SeqCst) == 0 { ranged(&m, &r, &big(), false) } else { (StatusCode::FOUND, [("location", format!("http://user:x@{}/inner.mkv", r.headers()["host"].to_str().unwrap()))]).into_response() }
        }))
        .route("/advancedsearch.php", get(|State(m): State<Arc<Mock>>, RawQuery(q): RawQuery| async move {
            m.queries.lock().unwrap().push(q.unwrap_or_default());
            Json(json!({"response": {"docs": [
                {"identifier": "night_1968", "title": "Night of the Living Dead", "year": "1968", "description": "<b>Zombies</b> &amp; co", "subject": ["Horror"], "language": "eng"},
                {"identifier": "../bad", "title": "x"}]}}))
        }))
        .route("/metadata/{id}", get(|P(id): P<String>| async move {
            Json(if id == "night_1968" { json!({"metadata": {"title": "Night of the Living Dead", "date": "1968-10-01", "licenseurl": "http://creativecommons.org/publicdomain/mark/1.0/"},
                "files": [{"name": "night 512kb.mp4", "format": "MPEG4", "size": "1000", "height": "240", "width": "320", "source": "derivative"},
                    {"name": "night.mkv", "format": "Matroska", "size": "9000", "height": "1080", "width": "1440", "source": "original", "sha1": "ab", "length": "5760.2"},
                    {"name": "night.en.srt", "format": "SubRip"}, {"name": "thumb.jpg"}]}) } else { json!({}) })
        }))
        .route("/w/api.php", get(|| async { StatusCode::INTERNAL_SERVER_ERROR }))
        .route("/tmdb/search/multi", get(|| async { Json(json!({"results": [
            {"media_type": "person", "id": 1, "name": "Someone"},
            {"media_type": "movie", "id": 5, "title": "The Way Back", "release_date": "2010-01-01"},
            {"media_type": "movie", "id": 6, "title": "The Way Back", "release_date": "2020-03-05", "vote_average": 6.61, "genre_ids": [18]}]})) }))
        .route("/tmdb/movie/{id}/recommendations", get(|P(_): P<u32>| async { Json(json!({"results": [{"id": 7, "title": "Similar", "release_date": "2015-01-01", "genre_ids": [18]}]})) }))
        .route("/tmdb/movie/{id}", get(|P(id): P<u32>| async move { Json(json!({"id": id, "title": "Night of the Living Dead", "release_date": "1968-10-04", "genres": [{"name": "Horror"}],
            "watch/providers": {"results": {"US": {"link": "https://www.themoviedb.org/x", "rent": [{"provider_name": "Apple TV"}]}}}})) }))
        .route("/os/subtitles", get(|| async { Json(json!({"data": [{"attributes": {"language": "hi", "release": "R", "files": [{"file_id": 9}]}}]})) }))
        .route("/os/download", axum::routing::post(move || async move { Json(json!({"link": format!("{b2}/sub.srt")})) }))
        .route("/sub.srt", get(|| async { "1\n00:00:01,000 --> 00:00:02,000\nNamaste\n" }))
        .with_state(mock.clone())
        .fallback_service(tower_http::services::ServeDir::new(&files));
    tokio::spawn(async move { axum::serve(l, srv).await.unwrap() });
    let mgr = manager(dir.path());
    let bases = Bases { archive: b.clone(), commons: b.clone(), tmdb: format!("{b}/tmdb"), opensubtitles: format!("{b}/os") };
    let app = api::router(api::App { mgr: mgr.clone(), bases, token: "secret".into(), logins: Default::default() });
    Env { dir, base, mock, mgr, app }
}

fn manager(dir: &Path) -> Arc<Manager> {
    let m = Manager::new(Arc::new(Db::open(&dir.join("data/c.db")).unwrap()), true).unwrap();
    m.update_settings(|s| {
        s.download_dir = dir.join("lib");
        s.trusted_hosts = vec!["127.0.0.1".into()];
        Ok(())
    })
    .unwrap();
    tokio::spawn(m.clone().run());
    m
}

impl Env {
    async fn call(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        let r = axum::http::Request::builder()
            .method(method)
            .uri(format!("/api{path}"))
            .header("host", "127.0.0.1:7878")
            .header("authorization", "Bearer secret")
            .header("content-type", "application/json")
            .body(Body::from(body.to_string()))
            .unwrap();
        let r = self.app.clone().oneshot(r).await.unwrap();
        let s = r.status().as_u16();
        let b = axum::body::to_bytes(r.into_body(), 1 << 24).await.unwrap();
        (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
    }
    async fn add(&self, body: Value) -> i64 {
        let (s, v) = self.call("POST", "/downloads", body).await;
        assert_eq!(s, 200, "{v}");
        v["id"].as_i64().unwrap()
    }
    fn srv(&self) -> std::path::PathBuf {
        self.dir.path().join("srv")
    }
}

async fn until(m: &Manager, id: i64, f: impl Fn(&Job) -> bool) -> Job {
    let t = Instant::now();
    loop {
        let j = m.job(id).unwrap();
        if f(&j) {
            return j;
        }
        assert!(t.elapsed() < Duration::from_secs(60), "timed out: {:?} {:?}", j.status, j.error);
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}
fn over(j: &Job) -> bool {
    matches!(j.status, Status::Done | Status::Failed)
}

fn ff(args: &[&str]) {
    let o = Command::new("ffmpeg").args(["-v", "error", "-y"]).args(args).output().unwrap();
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
}

#[tokio::test(flavor = "multi_thread")]
async fn survives_a_flaky_server_and_verifies() {
    let e = env().await;
    let id = e.add(json!({"url": format!("{}/flaky/My.Film.1999.1080p.mp4", e.base), "sha1": sha(&big())})).await;
    let j = until(&e.mgr, id, over).await;
    assert_eq!(j.status, Status::Done, "{:?}", j.error);
    let path = j.path.unwrap();
    // The fake file has no real resolution, so the name must not claim 1080p.
    assert_eq!(path, e.dir.path().join("lib/Movies/My Film (1999)/My Film (1999).mp4"));
    assert!(std::fs::read(path).unwrap() == big());
    assert!(!e.dir.path().join("lib/.cinevault").join(id.to_string()).exists());
}

#[tokio::test(flavor = "multi_thread")]
async fn resumes_after_pause_and_restart() {
    let e = env().await;
    e.mgr
        .update_settings(|s| {
            s.rate_limit_kib = 8000;
            Ok(())
        })
        .unwrap();
    let id = e.add(json!({"url": format!("{}/good/a.mp4", e.base)})).await;
    let t = Instant::now();
    while e.mgr.views()[0].job.downloaded < 6_000_000 {
        assert!(t.elapsed() < Duration::from_secs(30));
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    // 6 MB at about 8 MB/s: the limit is really applied.
    assert!(t.elapsed() > Duration::from_millis(400), "{:?}", t.elapsed());
    e.mgr.pause(id).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    let part = e.mgr.job(id).unwrap();
    assert_eq!(part.status, Status::Paused);
    assert!(part.downloaded >= 6_000_000 && part.downloaded < 30_000_000);
    assert_eq!(part.pieces.iter().sum::<u64>(), part.downloaded);

    let m = manager(e.dir.path());
    m.update_settings(|s| {
        s.rate_limit_kib = 0;
        Ok(())
    })
    .unwrap();
    e.mock.sent.store(0, SeqCst);
    m.resume(id).unwrap();
    let j = until(&m, id, over).await;
    assert_eq!(j.status, Status::Done, "{:?}", j.error);
    assert!(std::fs::read(j.path.unwrap()).unwrap() == big());
    assert_eq!(e.mock.sent.load(SeqCst), 30_000_000 - part.downloaded + 1, "only the missing bytes are requested");
}

#[tokio::test(flavor = "multi_thread")]
async fn cancel_deletes_partial_data() {
    let e = env().await;
    e.mgr
        .update_settings(|s| {
            s.rate_limit_kib = 500;
            Ok(())
        })
        .unwrap();
    let id = e.add(json!({"url": format!("{}/good/a.mp4", e.base)})).await;
    until(&e.mgr, id, |j| j.total.is_some()).await;
    let tmp = e.dir.path().join("lib/.cinevault").join(id.to_string());
    assert!(tmp.exists());
    e.mgr.cancel(id).unwrap();
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!tmp.exists());
    assert_eq!(e.mgr.job(id).unwrap().downloaded, 0);
}

#[tokio::test(flavor = "multi_thread")]
async fn handles_servers_without_ranges_and_bad_files() {
    let e = env().await;
    let id = e.add(json!({"url": format!("{}/plain/x.mp4", e.base)})).await;
    let j = until(&e.mgr, id, over).await;
    assert!(std::fs::read(j.path.unwrap()).unwrap() == big()[..3_000_000]);
    let cases = [
        ("/html.mp4", "", "web page"),
        ("/exe.mp4", "", "program"),
        ("/good/z.mp4", "00", "checksum"),
        ("/missing.mp4", "", "no longer available"),
        ("/evil.mp4", "", "redirects"),
    ];
    for (path, sum, want) in cases {
        let mut b = json!({"url": format!("{}{path}", e.base)});
        if !sum.is_empty() {
            b["sha1"] = sum.into();
        }
        e.mgr
            .update_settings(|s| {
                s.max_retries = 1;
                Ok(())
            })
            .unwrap();
        let id = e.add(b).await;
        let j = until(&e.mgr, id, over).await;
        assert!(j.status == Status::Failed && j.error.as_ref().unwrap().contains(want), "{path}: {:?}", j.error);
        assert!(j.path.is_none());
    }
}

#[tokio::test(flavor = "multi_thread")]
async fn waits_for_the_scheduled_time() {
    let e = env().await;
    let id = e.add(json!({"url": format!("{}/plain/x.mp4", e.base), "start_at": cinevault::now() + 3})).await;
    tokio::time::sleep(Duration::from_millis(1200)).await;
    assert_eq!(e.mgr.job(id).unwrap().status, Status::Queued);
    assert_eq!(until(&e.mgr, id, over).await.status, Status::Done);
}

#[tokio::test(flavor = "multi_thread")]
async fn selects_dual_audio_and_manages_subtitles() {
    let e = env().await;
    let (srt, out) = (e.srv().join("s.srt"), e.srv().join("Dual.2020.mkv"));
    std::fs::write(&srt, "1\n00:00:00,500 --> 00:00:01,500\nHello\n").unwrap();
    ff(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc=s=1280x720:d=2",
        "-f",
        "lavfi",
        "-i",
        "sine=440:d=2",
        "-f",
        "lavfi",
        "-i",
        "sine=880:d=2",
        "-i",
        srt.to_str().unwrap(),
        "-map",
        "0",
        "-map",
        "1",
        "-map",
        "2",
        "-map",
        "3",
        "-c:v",
        "mpeg4",
        "-c:a",
        "aac",
        "-c:s",
        "srt",
        "-metadata:s:a:0",
        "language=eng",
        "-metadata:s:a:1",
        "language=hin",
        "-metadata:s:s:0",
        "language=eng",
        out.to_str().unwrap(),
    ]);
    let url = format!("{}/Dual.2020.mkv", e.base);
    let (s, info) = e.call("POST", "/inspect", json!({"url": url})).await;
    assert_eq!(s, 200, "{info}");
    assert_eq!((&info["media"]["dual_audio"], &info["release"]["year"]), (&json!(true), &json!(2020)));

    let id = e.add(json!({"url": url, "audio": ["hi"], "subtitles": [{"url": format!("{}/s.srt", e.base), "language": "en"}, {"url": format!("{}/none.srt", e.base), "language": "ne"}]})).await;
    let j = until(&e.mgr, id, over).await;
    assert_eq!(j.status, Status::Done, "{:?}", j.error);
    let path = j.path.unwrap();
    assert!(path.ends_with("Movies/Dual (2020)/Dual (2020) [720p].mkv"), "{path:?}");
    let audio: Vec<_> = media::probe(path.to_str().unwrap()).await.unwrap().tracks.into_iter().filter(|t| t.kind == "audio").map(|t| t.language).collect();
    assert_eq!(audio, [Some("hin".to_string())]);
    assert_eq!(j.warnings.len(), 1, "the missing Nepali file is reported: {:?}", j.warnings);

    let p = format!("/subtitles/{id}");
    let name = "Dual (2020) [720p].en.srt";
    let (s, l) = e.call("POST", &p, json!({"action": "shift", "file": name, "ms": 1000})).await;
    assert_eq!((s, &l["files"]), (200, &json!([name])));
    assert!(std::fs::read_to_string(path.with_file_name(name)).unwrap().contains("00:00:01,500 --> 00:00:02,500"));
    assert_eq!(e.call("POST", &p, json!({"action": "shift", "file": "../../../data/c.db", "ms": 1})).await.0, 400);
    assert_eq!(e.call("POST", &p, json!({"action": "convert", "file": name, "to": "vtt"})).await.0, 200);
    let track = l["embedded"][0]["index"].as_u64().unwrap();
    assert_eq!(e.call("POST", &p, json!({"action": "extract", "track": track, "language": "eng"})).await.0, 200);
    e.call("POST", "/settings", json!({"opensubtitles_key": "k"})).await;
    assert_eq!(e.call("GET", "/subtitles/search?q=dual", Value::Null).await.1[0]["file_id"], 9);
    let (_, l) = e.call("POST", &p, json!({"action": "fetch", "file_id": 9, "language": "hi"})).await;
    assert_eq!(l["files"].as_array().unwrap().len(), 4, "{l}");
}

#[tokio::test(flavor = "multi_thread")]
async fn downloads_streams_with_quality_and_audio() {
    let e = env().await;
    let d = e.srv();
    for (n, size) in [("lo", "640x360"), ("hi", "1920x1080")] {
        ff(&[
            "-f",
            "lavfi",
            "-i",
            &format!("testsrc=s={size}:d=4:r=10"),
            "-c:v",
            "libx264",
            "-g",
            "10",
            "-f",
            "hls",
            "-hls_time",
            "1",
            "-hls_playlist_type",
            "vod",
            d.join(format!("{n}.m3u8")).to_str().unwrap(),
        ]);
    }
    for (n, f) in [("en", 440), ("hin", 880)] {
        ff(&[
            "-f",
            "lavfi",
            "-i",
            &format!("sine={f}:d=4"),
            "-c:a",
            "aac",
            "-f",
            "hls",
            "-hls_time",
            "1",
            "-hls_playlist_type",
            "vod",
            d.join(format!("{n}.m3u8")).to_str().unwrap(),
        ]);
    }
    std::fs::write(d.join("film.m3u8"), "#EXTM3U\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"English\",LANGUAGE=\"en\",URI=\"en.m3u8\"\n#EXT-X-MEDIA:TYPE=AUDIO,GROUP-ID=\"a\",NAME=\"Hindi\",LANGUAGE=\"hi\",URI=\"hin.m3u8\"\n#EXT-X-STREAM-INF:BANDWIDTH=300000,RESOLUTION=640x360,AUDIO=\"a\"\nlo.m3u8\n#EXT-X-STREAM-INF:BANDWIDTH=900000,RESOLUTION=1920x1080,AUDIO=\"a\"\nhi.m3u8\n").unwrap();
    std::fs::write(d.join("locked.m3u8"), "#EXTM3U\n#EXT-X-KEY:METHOD=SAMPLE-AES,URI=\"skd://x\"\n#EXTINF:1,\nlo0.ts\n#EXT-X-ENDLIST\n").unwrap();
    let url = format!("{}/film.m3u8", e.base);
    let (_, i) = e.call("POST", "/inspect", json!({"url": url})).await;
    assert_eq!((&i["variants"][0]["height"], &i["variants"][0]["estimated_size"]), (&json!(1080), &json!(450_000)));

    let both = e.add(json!({"url": url, "title": "Film"})).await;
    let hindi = e.add(json!({"url": url, "title": "Film", "height": 360, "audio": ["hi"]})).await;
    for (id, height, langs) in [(both, 1080, vec!["en", "hi"]), (hindi, 360, vec!["hi"])] {
        let j = until(&e.mgr, id, over).await;
        assert_eq!(j.status, Status::Done, "{:?}", j.error);
        let m = j.media.unwrap();
        assert_eq!(m.height(), Some(height));
        let got: Vec<_> = m.tracks.iter().filter(|t| t.kind == "audio").map(|t| t.language.clone().unwrap()).collect();
        assert!(got.len() == langs.len() && got.iter().zip(&langs).all(|(a, b)| media::same_lang(a, b)), "{got:?}");
        assert!((m.duration.unwrap() - 4.0).abs() < 0.3, "{:?}", m.duration);
    }
    let id = e.add(json!({"url": format!("{}/locked.m3u8", e.base)})).await;
    assert!(until(&e.mgr, id, over).await.error.unwrap().contains("encrypted"));
}

#[tokio::test(flavor = "multi_thread")]
async fn api_is_guarded() {
    let e = env().await;
    let raw = |host: &'static str, auth: &'static str, path: &'static str| {
        let r = axum::http::Request::builder().uri(path).header("host", host).header("authorization", auth).body(Body::empty()).unwrap();
        let app = e.app.clone();
        async move { app.oneshot(r).await.unwrap().status().as_u16() }
    };
    assert_eq!(raw("127.0.0.1:1", "Bearer secret", "/api/status").await, 200);
    assert_eq!(raw("127.0.0.1:1", "Bearer nope", "/api/status").await, 401);
    assert_eq!(raw("127.0.0.1:1", "", "/api/status?token=secret").await, 401);
    assert_eq!(raw("evil.example", "Bearer secret", "/api/status").await, 403);

    let (_, s) = e.call("POST", "/settings", json!({"tmdb_key": "abc", "trusted_hosts": ["x.org"]})).await;
    assert!(s["tmdb_key_set"] == true && s.get("tmdb_key").is_none() && s["trusted_hosts"] == json!(["127.0.0.1"]));
    assert_eq!(e.call("POST", "/settings", json!({"download_dir": "relative"})).await.0, 400);
    assert_eq!(e.call("POST", "/sources", json!({"host": "example.org"})).await.0, 400);
    assert_eq!(e.call("POST", "/sources", json!({"host": "https://www.example.org/x", "rights_confirmed": true})).await.1["trusted_hosts"][1], "example.org");
    for h in ["bingebang.sx", "ext.to"] {
        assert_eq!(e.call("POST", "/sources", json!({"host": h, "rights_confirmed": true})).await.0, 400);
        assert_eq!(e.call("GET", &format!("/sources/{h}"), Value::Null).await.1["blocked"], true);
    }
    assert_eq!(e.call("POST", "/downloads", json!({"url": "https://other.example/a.mp4"})).await.0, 400);
    let b = json!({"url": format!("{}/plain/d.mp4", e.base)});
    let id = e.add(b.clone()).await;
    let (s, v) = e.call("POST", "/downloads", b).await;
    assert_eq!((s, v["duplicate"].as_i64()), (409, Some(id)));
}

#[tokio::test(flavor = "multi_thread")]
async fn login_codes_work_once() {
    let e = env().await;
    let code = e.call("POST", "/code", json!({})).await.1["code"].clone();
    let login = |c: Value| {
        let r = axum::http::Request::builder()
            .method("POST")
            .uri("/api/login")
            .header("host", "localhost:1")
            .header("content-type", "application/json")
            .body(Body::from(json!({"code": c}).to_string()))
            .unwrap();
        let app = e.app.clone();
        async move { app.oneshot(r).await.unwrap().status().as_u16() }
    };
    assert_eq!(login(json!("guess")).await, 401);
    assert_eq!(login(code.clone()).await, 200);
    assert_eq!(login(code).await, 401);
    let r = axum::http::Request::builder().method("POST").uri("/api/code").header("host", "localhost:1").body(Body::empty()).unwrap();
    assert_eq!(e.app.clone().oneshot(r).await.unwrap().status(), 401);
}

/// ffprobe must not be led past the source policy by a redirect.
#[tokio::test(flavor = "multi_thread")]
async fn probing_obeys_the_source_policy() {
    let e = env().await;
    ff(&["-f", "lavfi", "-i", "testsrc=d=1", "-c:v", "mpeg4", e.srv().join("inner.mkv").to_str().unwrap()]);
    let (s, v) = e.call("POST", "/inspect", json!({"url": format!("{}/bounce.mp4", e.base)})).await;
    assert!(s == 200 && v["media"].is_null() && v["note"].is_string(), "{v}");
    assert!(e.mock.requests.load(SeqCst) >= 2, "ffprobe did ask for the file");
}

/// A stream segment that is really a playlist must not make FFmpeg read local files.
#[tokio::test(flavor = "multi_thread")]
async fn segments_cannot_include_local_files() {
    let e = env().await;
    let secret = e.dir.path().join("secret.ts");
    ff(&["-f", "lavfi", "-i", "testsrc=d=1", "-c:v", "mpeg4", secret.to_str().unwrap()]);
    std::fs::write(e.srv().join("0.ts"), format!("#EXTM3U\n#EXT-X-TARGETDURATION:1\n#EXTINF:1,\n{}\n#EXT-X-ENDLIST\n", secret.display())).unwrap();
    std::fs::write(e.srv().join("trap.m3u8"), "#EXTM3U\n#EXTINF:1,\n0.ts\n#EXT-X-ENDLIST\n").unwrap();
    let id = e.add(json!({"url": format!("{}/trap.m3u8", e.base)})).await;
    let j = until(&e.mgr, id, over).await;
    assert!(j.status == Status::Failed && j.path.is_none(), "{:?}", j.path);
}

#[tokio::test(flavor = "multi_thread")]
async fn searches_compares_and_recommends() {
    let e = env().await;
    let (_, r) = e.call("GET", "/search?q=night)%20OR%20collection:(x", Value::Null).await;
    assert_eq!(r["groups"][0]["items"].as_array().unwrap().len(), 1);
    assert_eq!(r["groups"][0]["items"][0]["overview"], "Zombies & co");
    assert!(r["groups"][1]["error"].is_string(), "one catalog failing does not break the others");
    assert!(!e.mock.queries.lock().unwrap()[0].contains("%3A%28x"), "user text cannot add operators");
    let (_, d) = e.call("GET", "/title/archive/night_1968", Value::Null).await;
    assert_eq!((&d["files"][0]["height"], &d["runtime"], &d["subtitles"][0]["language"]), (&json!(1080), &json!("96 min"), &json!("en")));
    assert!(d["files"][1]["url"].as_str().unwrap().ends_with("/night%20512kb.mp4"));
    assert_eq!(e.call("GET", "/title/archive/nothing", Value::Null).await.0, 400);

    e.call("POST", "/settings", json!({"tmdb_key": "abc"})).await;
    let (_, d) = e.call("GET", "/title/tmdb/movie-10331", Value::Null).await;
    assert_eq!((&d["sources"][0]["availability"], &d["sources"][1]["open"]["id"]), (&json!("Rent"), &json!("night_1968")));
    let (_, a) = e.call("POST", "/ask", json!({"q": "Where can I watch The Way Back (2020)"})).await;
    assert_eq!(a["open"]["id"], "movie-6", "the year picks the right film");
    let item = a["open"].clone();
    e.call("POST", "/saved", json!({"item": item, "favorite": true})).await;
    let (_, r) = e.call("GET", "/recommend", Value::Null).await;
    assert_eq!((&r[0]["title"], &r[0]["reason"]), (&json!("Similar"), &json!("Because you saved The Way Back")));
    e.call("POST", "/saved", json!({"item": item})).await;
    assert_eq!(e.call("GET", "/saved", Value::Null).await.1, json!([]));
}

/// Serves the dashboard on port 7979 with sample catalogs, for working on the UI:
/// `cargo test --test engine demo -- --ignored`, then open http://127.0.0.1:7979 and enter the token "secret"
#[tokio::test(flavor = "multi_thread")]
#[ignore]
async fn demo_server() {
    let e = env().await;
    ff(&[
        "-f",
        "lavfi",
        "-i",
        "testsrc=s=1920x1080:d=2",
        "-f",
        "lavfi",
        "-i",
        "sine=440:d=2",
        "-f",
        "lavfi",
        "-i",
        "sine=880:d=2",
        "-map",
        "0",
        "-map",
        "1",
        "-map",
        "2",
        "-c:v",
        "mpeg4",
        "-c:a",
        "aac",
        "-metadata:s:a:0",
        "language=eng",
        "-metadata:s:a:1",
        "language=hin",
        e.srv().join("Dual.2020.mkv").to_str().unwrap(),
    ]);
    std::fs::write(e.srv().join("page.html"), "<title>Watch Dual (2020) online free | Example</title><a href='/Dual.2020.mkv'>Dual 1080p</a><video><track src='/sub.srt' srclang='hi' label='Hindi'></video>").unwrap();
    println!("media {}", e.base);
    let l = tokio::net::TcpListener::bind("127.0.0.1:7979").await.unwrap();
    axum::serve(l, e.app.clone()).await.unwrap();
}
