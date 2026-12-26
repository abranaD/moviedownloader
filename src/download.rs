//! Download manager: queue, segmented transfer, resume, retry, throttling and post-processing.

use crate::db::{Db, Settings};
use crate::hls::{self, Playlist};
use crate::media::{self, MediaInfo};
use crate::{now, policy, subs};
use anyhow::{anyhow, bail, Context, Result};
use futures_util::{future::try_join_all, StreamExt};
use reqwest::header::{ACCEPT_ENCODING, ACCEPT_RANGES, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, CONTENT_TYPE, ETAG, IF_RANGE, LAST_MODIFIED, RANGE};
use reqwest::{Client, Response, StatusCode};
use serde::{Deserialize, Serialize};
use sha1::{Digest, Sha1};
use std::collections::{BTreeMap, HashMap, VecDeque};
use std::fs::{File, OpenOptions};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering::Relaxed};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{Duration, Instant};
use tokio::sync::Notify;
use tokio_util::sync::CancellationToken;
use url::Url;

const PIECE: u64 = 8 * 1024 * 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Status {
    Queued,
    Running,
    Paused,
    Done,
    Failed,
    Canceled,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
pub struct SubRef {
    pub url: String,
    pub language: String,
}

/// What a client sends to start a download.
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Request {
    pub url: String,
    pub page_url: Option<String>,
    pub title: Option<String>,
    pub year: Option<i32>,
    pub season: Option<u32>,
    pub episode: Option<u32>,
    /// Preferred height for streams with several versions.
    pub height: Option<u32>,
    /// Audio languages to keep; empty keeps every track.
    pub audio: Vec<String>,
    pub subtitles: Vec<SubRef>,
    pub sha1: Option<String>,
    pub poster: Option<String>,
    pub start_at: Option<i64>,
    pub force: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Job {
    pub id: i64,
    #[serde(flatten)]
    pub req: Request,
    pub status: Status,
    pub error: Option<String>,
    pub warnings: Vec<String>,
    pub total: Option<u64>,
    pub downloaded: u64,
    /// Bytes done in each piece, for resuming.
    #[serde(default)]
    pub pieces: Vec<u64>,
    /// Identifies the remote version, so a resume never mixes two files.
    pub validator: Option<String>,
    pub path: Option<PathBuf>,
    pub media: Option<MediaInfo>,
    pub created_at: i64,
    pub finished_at: Option<i64>,
}

/// A job as shown to clients.
#[derive(Serialize)]
pub struct View {
    #[serde(flatten)]
    pub job: Job,
    pub stage: String,
    pub speed: u64,
    pub eta: Option<u64>,
    pub file_exists: bool,
}

#[derive(Debug)]
pub enum AddError {
    Duplicate(i64),
    Rejected(anyhow::Error),
}

struct Live {
    cancel: CancellationToken,
    downloaded: AtomicU64,
    speed: AtomicU64,
    pieces: Mutex<Arc<Vec<AtomicU64>>>,
    stage: Mutex<&'static str>,
}

/// Shares one bandwidth budget between all connections.
struct Limiter {
    next: tokio::sync::Mutex<Instant>,
}

impl Limiter {
    async fn take(&self, bytes: usize, rate: u64) {
        if rate == 0 {
            return;
        }
        let wait = {
            let mut next = self.next.lock().await;
            let t = Instant::now();
            let at = (*next).max(t);
            *next = at + Duration::from_secs_f64(bytes as f64 / rate as f64);
            at - t
        };
        tokio::time::sleep(wait).await;
    }
}

pub struct Manager {
    pub db: Arc<Db>,
    pub client: Client,
    pub allow_private: bool,
    settings: Mutex<Settings>,
    jobs: Mutex<BTreeMap<i64, Job>>,
    active: Mutex<HashMap<i64, Arc<Live>>>,
    limiter: Limiter,
    wake: Notify,
    /// First retry delay; doubles up to 30 s.
    pub backoff: Duration,
}

/// Errors that retrying cannot fix.
#[derive(Debug)]
struct Fatal(String);
impl std::fmt::Display for Fatal {
    fn fmt(&self, f: &mut std::fmt::Formatter) -> std::fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Fatal {}
fn fatal(s: impl Into<String>) -> anyhow::Error {
    anyhow!(Fatal(s.into()))
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn check_status(r: Response) -> Result<Response> {
    let s = r.status();
    if s.is_success() {
        return Ok(r);
    }
    let msg = match s.as_u16() {
        401 | 403 => "The site refused access to this file".to_owned(),
        404 | 410 => "The file is no longer available".to_owned(),
        _ => format!("The site answered with an error ({s})"),
    };
    if s.is_server_error() || matches!(s.as_u16(), 408 | 425 | 429) {
        Err(anyhow!(msg))
    } else {
        Err(fatal(msg))
    }
}

struct Remote {
    total: Option<u64>,
    ranges: bool,
    validator: Option<String>,
    ext: Option<String>,
    name: String,
    final_url: Url,
    ctype: String,
}

fn header(r: &Response, h: reqwest::header::HeaderName) -> Option<String> {
    r.headers().get(h).and_then(|v| v.to_str().ok()).map(str::to_owned)
}

fn content_range(r: &Response) -> Option<(u64, Option<u64>)> {
    let v = header(r, CONTENT_RANGE)?;
    let (range, total) = v.strip_prefix("bytes ")?.split_once('/')?;
    Some((range.split_once('-')?.0.parse().ok()?, total.parse().ok()))
}

fn describe(r: &Response) -> Remote {
    let partial = r.status() == StatusCode::PARTIAL_CONTENT;
    let disposition = header(r, CONTENT_DISPOSITION).and_then(|d| {
        let i = d.to_ascii_lowercase().find("filename=")?;
        Some(d[i + 9..].split(';').next()?.trim().trim_matches('"').to_owned())
    });
    let from_url = r.url().path_segments().and_then(|mut s| s.next_back()).map(|s| percent_encoding::percent_decode_str(s).decode_utf8_lossy().into_owned());
    let name = disposition.or(from_url).unwrap_or_default();
    let ctype = header(r, CONTENT_TYPE).unwrap_or_default().split(';').next().unwrap_or("").trim().to_ascii_lowercase();
    let by_name = name.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase());
    let by_name = by_name.filter(|e| media::VIDEO_EXT.contains(&e.as_str()) || media::AUDIO_EXT.contains(&e.as_str()));
    let by_type = match ctype.as_str() {
        "video/mp4" => Some("mp4"),
        "video/x-matroska" => Some("mkv"),
        "video/webm" => Some("webm"),
        "video/ogg" => Some("ogv"),
        "video/quicktime" => Some("mov"),
        "video/mp2t" => Some("ts"),
        "audio/mpeg" => Some("mp3"),
        "audio/mp4" => Some("m4a"),
        "audio/ogg" => Some("ogg"),
        _ => None,
    };
    let (total, ranges) = if partial { (content_range(r).and_then(|c| c.1), true) } else { (r.content_length(), false) };
    Remote {
        total,
        ranges: ranges && total.is_some(),
        // Weak ETags do not promise identical bytes.
        validator: header(r, ETAG).filter(|e| !e.starts_with("W/")).or_else(|| header(r, LAST_MODIFIED)),
        ext: by_name.or(by_type.map(str::to_owned)),
        name,
        final_url: r.url().clone(),
        ctype,
    }
}

pub fn is_playlist(url: &Url) -> bool {
    url.path().to_ascii_lowercase().ends_with(".m3u8")
}

impl Manager {
    pub fn new(db: Arc<Db>, allow_private: bool) -> Result<Arc<Manager>> {
        let settings = db.get("settings")?.unwrap_or_default();
        let mut jobs = BTreeMap::new();
        for mut j in db.jobs::<Job>()? {
            // Work interrupted by a crash or shutdown picks up where it left off.
            if j.status == Status::Running {
                j.status = Status::Queued;
            }
            jobs.insert(j.id, j);
        }
        Ok(Arc::new(Manager {
            client: policy::http_client(allow_private)?,
            db,
            allow_private,
            settings: Mutex::new(settings),
            jobs: Mutex::new(jobs),
            active: Default::default(),
            limiter: Limiter { next: tokio::sync::Mutex::new(Instant::now()) },
            wake: Notify::new(),
            backoff: Duration::from_millis(if allow_private { 20 } else { 1000 }),
        }))
    }

    pub fn settings(&self) -> Settings {
        lock(&self.settings).clone()
    }

    pub fn update_settings(&self, f: impl FnOnce(&mut Settings) -> Result<()>) -> Result<Settings> {
        let mut cur = lock(&self.settings);
        let mut s = cur.clone();
        f(&mut s)?;
        s.max_active = s.max_active.clamp(1, 10);
        s.connections = s.connections.clamp(1, 16);
        s.max_retries = s.max_retries.min(50);
        if !s.download_dir.is_absolute() {
            bail!("The download folder must be a full path");
        }
        self.db.set("settings", &s)?;
        *cur = s.clone();
        drop(cur);
        self.wake.notify_one();
        Ok(s)
    }

    pub fn check_source(&self, url: &str, page: Option<&str>) -> Result<Url> {
        policy::check_source(url, page, &self.settings().trusted_hosts, self.allow_private)
    }

    pub fn add(&self, req: Request) -> Result<i64, AddError> {
        self.check_source(&req.url, req.page_url.as_deref()).map_err(AddError::Rejected)?;
        let mut jobs = lock(&self.jobs);
        if !req.force {
            let same = |j: &&Job| {
                j.req.url == req.url
                    && j.req.height == req.height
                    && j.req.audio == req.audio
                    && match j.status {
                        Status::Failed | Status::Canceled => false,
                        Status::Done => j.path.as_ref().is_some_and(|p| p.exists()),
                        _ => true,
                    }
            };
            if let Some(j) = jobs.values().find(same) {
                return Err(AddError::Duplicate(j.id));
            }
        }
        let id = self.db.new_job_id().map_err(AddError::Rejected)?;
        let job = Job {
            id,
            req,
            status: Status::Queued,
            error: None,
            warnings: vec![],
            total: None,
            downloaded: 0,
            pieces: vec![],
            validator: None,
            path: None,
            media: None,
            created_at: now(),
            finished_at: None,
        };
        self.db.save_job(id, &job).map_err(AddError::Rejected)?;
        jobs.insert(id, job);
        drop(jobs);
        self.wake.notify_one();
        Ok(id)
    }

    pub fn job(&self, id: i64) -> Option<Job> {
        lock(&self.jobs).get(&id).cloned()
    }

    fn edit<T>(&self, id: i64, f: impl FnOnce(&mut Job) -> T) -> Result<T> {
        let mut jobs = lock(&self.jobs);
        let j = jobs.get_mut(&id).context("That download does not exist")?;
        let r = f(j);
        self.db.save_job(id, j)?;
        Ok(r)
    }

    pub fn views(&self) -> Vec<View> {
        let jobs: Vec<Job> = lock(&self.jobs).values().rev().cloned().collect();
        let active = lock(&self.active);
        jobs.into_iter()
            .map(|mut job| {
                job.pieces.clear();
                let live = active.get(&job.id).filter(|_| job.status == Status::Running);
                let speed = live.map_or(0, |l| l.speed.load(Relaxed));
                if let Some(l) = live {
                    job.downloaded = l.downloaded.load(Relaxed);
                }
                View {
                    stage: live.map(|l| lock(&l.stage).to_string()).unwrap_or_default(),
                    eta: job.total.filter(|_| speed > 0).map(|t| t.saturating_sub(job.downloaded) / speed),
                    file_exists: job.path.as_ref().is_some_and(|p| p.exists()),
                    speed,
                    job,
                }
            })
            .collect()
    }

    fn stop(&self, id: i64) -> bool {
        lock(&self.active).get(&id).map(|l| l.cancel.cancel()).is_some()
    }

    pub fn pause(&self, id: i64) -> Result<()> {
        self.edit(id, |j| {
            if matches!(j.status, Status::Queued | Status::Running) {
                j.status = Status::Paused;
                Ok(())
            } else {
                Err(anyhow!("Only a waiting or running download can be paused"))
            }
        })??;
        self.stop(id);
        Ok(())
    }

    /// Resumes a paused download, or retries a failed or canceled one.
    pub fn resume(&self, id: i64) -> Result<()> {
        self.edit(id, |j| {
            if matches!(j.status, Status::Paused | Status::Failed | Status::Canceled) {
                j.status = Status::Queued;
                j.error = None;
                j.req.start_at = None;
                Ok(())
            } else {
                Err(anyhow!("This download is already running or finished"))
            }
        })??;
        self.wake.notify_one();
        Ok(())
    }

    pub fn cancel(&self, id: i64) -> Result<()> {
        self.edit(id, |j| {
            if j.status == Status::Done {
                return Err(anyhow!("This download has already finished"));
            }
            j.status = Status::Canceled;
            j.downloaded = 0;
            j.pieces.clear();
            Ok(())
        })??;
        if !self.stop(id) {
            self.clean(id);
        }
        Ok(())
    }

    /// Forgets a stopped download. The finished file stays on disk.
    pub fn remove(&self, id: i64) -> Result<()> {
        let mut jobs = lock(&self.jobs);
        let j = jobs.get(&id).context("That download does not exist")?;
        if matches!(j.status, Status::Queued | Status::Running | Status::Paused) {
            bail!("Cancel this download before removing it");
        }
        self.db.delete_job(id)?;
        jobs.remove(&id);
        drop(jobs);
        self.clean(id);
        Ok(())
    }

    fn tmp(&self, id: i64) -> PathBuf {
        self.settings().download_dir.join(".cinevault").join(id.to_string())
    }

    fn clean(&self, id: i64) {
        let _ = std::fs::remove_dir_all(self.tmp(id));
    }

    /// Starts queued jobs as slots free up. Runs until the process exits.
    pub async fn run(self: Arc<Self>) {
        let meter = self.clone();
        tokio::spawn(async move {
            let mut last: HashMap<i64, u64> = HashMap::new();
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                let active = lock(&meter.active);
                last.retain(|id, _| active.contains_key(id));
                for (id, l) in active.iter() {
                    let n = l.downloaded.load(Relaxed);
                    let inst = n.saturating_sub(*last.get(id).unwrap_or(&n));
                    last.insert(*id, n);
                    l.speed.store((l.speed.load(Relaxed) * 2 + inst) / 3, Relaxed);
                }
            }
        });
        loop {
            self.start_ready();
            tokio::select! {
                _ = self.wake.notified() => {}
                _ = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
        }
    }

    fn start_ready(self: &Arc<Self>) {
        let max = self.settings().max_active;
        let mut jobs = lock(&self.jobs);
        let mut active = lock(&self.active);
        for j in jobs.values_mut() {
            if active.len() >= max {
                break;
            }
            if j.status != Status::Queued || active.contains_key(&j.id) || j.req.start_at.is_some_and(|t| t > now()) {
                continue;
            }
            j.status = Status::Running;
            let live = Arc::new(Live {
                cancel: CancellationToken::new(),
                downloaded: AtomicU64::new(j.downloaded),
                speed: AtomicU64::new(0),
                pieces: Mutex::new(Arc::new(j.pieces.iter().map(|p| AtomicU64::new(*p)).collect())),
                stage: Mutex::new("Connecting"),
            });
            active.insert(j.id, live.clone());
            let (me, id) = (self.clone(), j.id);
            tokio::spawn(async move {
                let result = tokio::select! {
                    biased;
                    _ = live.cancel.cancelled() => Ok(()),
                    r = me.execute(id, &live) => r,
                };
                me.finish(id, &live, result);
            });
        }
    }

    fn checkpoint(&self, id: i64, live: &Live) {
        let pieces: Vec<u64> = lock(&live.pieces).iter().map(|p| p.load(Relaxed)).collect();
        let _ = self.edit(id, |j| {
            if j.status != Status::Canceled {
                j.pieces = pieces;
                j.downloaded = live.downloaded.load(Relaxed);
            }
        });
    }

    fn finish(&self, id: i64, live: &Live, result: Result<()>) {
        if self.job(id).is_some_and(|j| j.status != Status::Done) {
            self.checkpoint(id, live);
        }
        if let Err(e) = result {
            let _ = self.edit(id, |j| {
                if j.status == Status::Running {
                    j.status = Status::Failed;
                    j.error = Some(friendly(&e));
                }
            });
        }
        if self.job(id).is_none_or(|j| j.status == Status::Canceled) {
            self.clean(id);
        }
        lock(&self.active).remove(&id);
        self.wake.notify_one();
    }

    /// Asks the server what a URL is without downloading it.
    async fn head(&self, url: &Url) -> Result<Remote> {
        let r = self.client.get(url.clone()).header(RANGE, "bytes=0-0").header(ACCEPT_ENCODING, "identity").send().await?;
        let r = check_status(r)?;
        let info = describe(&r);
        if matches!(info.ctype.as_str(), "text/html" | "application/xhtml+xml") {
            return Err(fatal("The link opens a web page, not a video file"));
        }
        Ok(info)
    }

    async fn retry<T, F: std::future::Future<Output = Result<T>>>(&self, mut f: impl FnMut() -> F) -> Result<T> {
        let mut n = 0;
        loop {
            match f().await {
                Err(e) if !e.is::<Fatal>() && n < self.settings().max_retries => {
                    tokio::time::sleep((self.backoff * 2u32.pow(n.min(10))).min(Duration::from_secs(30))).await;
                    n += 1;
                }
                r => return r,
            }
        }
    }

    async fn execute(&self, id: i64, live: &Live) -> Result<()> {
        let job = self.job(id).context("missing job")?;
        // Settings may have changed since the job was queued.
        let url = self.check_source(&job.req.url, job.req.page_url.as_deref())?;
        let tmp = self.tmp(id);
        std::fs::create_dir_all(&tmp).context("The download folder cannot be written to")?;
        let (file, ext, name) = if is_playlist(&url) { self.fetch_hls(&job, &url, &tmp, live).await? } else { self.fetch_file(&job, &url, &tmp, live).await? };

        *lock(&live.stage) = "Finishing";
        let mut head = vec![0u8; 512];
        let n = File::open(&file)?.read(&mut head)?;
        if let Err(e) = media::check_magic(&head[..n]) {
            self.discard(id, live, &tmp);
            return Err(e);
        }
        if let Some(want) = &job.req.sha1 {
            *lock(&live.stage) = "Verifying";
            let f = file.clone();
            if !tokio::task::spawn_blocking(move || sha1_file(&f)).await??.eq_ignore_ascii_case(want) {
                self.discard(id, live, &tmp);
                bail!("The file did not match the checksum published by the source, so it was deleted. Retry to download it again");
            }
        }
        let mut warnings = vec![];
        let mut file = file;
        let mut info = media::probe(&file.to_string_lossy()).await.ok();
        if !job.req.audio.is_empty() && !is_playlist(&url) {
            let kept = tmp.join(format!("audio.{ext}"));
            let r = match &info {
                Some(i) => media::keep_audio(&file, &kept, i, &job.req.audio).await,
                None => Err(anyhow!("The audio tracks could not be read")),
            };
            match r {
                Ok(()) => {
                    file = kept;
                    info = media::probe(&file.to_string_lossy()).await.ok();
                }
                Err(e) => warnings.push(format!("All audio tracks were kept. {e}")),
            }
        }

        let parsed = media::parse_release(&name);
        let named = job.req.title.as_deref().map(media::parse_release);
        let release = media::Release {
            title: named.as_ref().map(|r| r.title.clone()).unwrap_or(parsed.title),
            year: job.req.year.or(named.as_ref().and_then(|r| r.year)).or(parsed.year),
            season: job.req.season.or(named.as_ref().and_then(|r| r.season)).or(parsed.season),
            episode: job.req.episode.or(named.as_ref().and_then(|r| r.episode)).or(parsed.episode),
            // Report the real resolution, never the one the name claims.
            height: info.as_ref().and_then(|i| i.height()),
        };
        let mut sidecars = vec![];
        for s in &job.req.subtitles {
            match self.fetch_subtitle(s).await {
                Ok(text) => sidecars.push((media::safe_name(&s.language), text)),
                Err(e) => warnings.push(format!("The {} subtitles could not be saved. {}", s.language, friendly(&e))),
            }
        }

        // From here there are no awaits, so a pause cannot leave a half-finished move.
        let mut jobs = lock(&self.jobs);
        let j = jobs.get_mut(&id).context("missing job")?;
        if j.status != Status::Running {
            return Ok(());
        }
        let dest = media::free_path(media::library_path(&self.settings().download_dir, &release, &ext));
        std::fs::create_dir_all(dest.parent().unwrap())?;
        let size = std::fs::metadata(&file)?.len();
        std::fs::rename(&file, &dest).context("The finished file could not be moved into the library")?;
        for (lang, text) in sidecars {
            if std::fs::write(media::free_path(dest.with_extension(format!("{lang}.srt"))), text).is_err() {
                warnings.push(format!("The {lang} subtitles could not be saved."));
            }
        }
        live.downloaded.store(size, Relaxed);
        *j = Job {
            status: Status::Done,
            path: Some(dest),
            total: Some(size),
            downloaded: size,
            pieces: vec![],
            finished_at: Some(now()),
            media: info,
            warnings,
            req: Request { title: Some(release.title), year: release.year, season: release.season, episode: release.episode, ..j.req.clone() },
            ..j.clone()
        };
        self.db.save_job(id, j)?;
        drop(jobs);
        self.clean(id);
        Ok(())
    }

    /// Throws away transferred data so that a retry starts clean.
    fn discard(&self, id: i64, live: &Live, tmp: &Path) {
        let _ = std::fs::remove_dir_all(tmp);
        *lock(&live.pieces) = Default::default();
        live.downloaded.store(0, Relaxed);
        self.checkpoint(id, live);
    }

    async fn fetch_file(&self, job: &Job, url: &Url, tmp: &Path, live: &Live) -> Result<(PathBuf, String, String)> {
        let info = self.retry(|| self.head(url)).await?;
        let ext = info.ext.clone().ok_or_else(|| fatal("This link is not a supported video or audio file"))?;
        let part = tmp.join("data.part");
        let done = (part, ext, info.name.clone());
        if !info.ranges {
            *lock(&live.pieces) = Default::default();
            self.edit(job.id, |j| j.total = info.total)?;
            *lock(&live.stage) = "Downloading (this site does not support resuming)";
            self.retry(|| self.whole(url, &done.0, info.total, live)).await?;
            return Ok(done);
        }
        let total = info.total.unwrap_or(0);
        let count = total.div_ceil(PIECE) as usize;
        let same = part_matches(&done.0, total) && job.total == Some(total) && job.validator == info.validator && job.pieces.len() == count;
        if !same {
            *lock(&live.pieces) = Arc::new((0..count).map(|_| AtomicU64::new(0)).collect());
            let f = File::create(&done.0)?;
            f.set_len(total).context("There is not enough disk space")?;
        }
        let pieces = lock(&live.pieces).clone();
        live.downloaded.store(pieces.iter().map(|p| p.load(Relaxed)).sum(), Relaxed);
        self.edit(job.id, |j| {
            j.total = Some(total);
            j.validator = info.validator.clone();
        })?;
        self.checkpoint(job.id, live);
        *lock(&live.stage) = "Downloading";

        // Workers take small pieces from a shared queue, so fast connections do more.
        let size = |i: usize| PIECE.min(total - i as u64 * PIECE);
        let queue: Mutex<VecDeque<usize>> = Mutex::new((0..count).filter(|i| pieces[*i].load(Relaxed) < size(*i)).collect());
        let workers = self.settings().connections.min(lock(&queue).len().max(1));
        let work = try_join_all((0..workers).map(|_| async {
            loop {
                let Some(i) = lock(&queue).pop_front() else { return Ok::<_, anyhow::Error>(()) };
                let fails = AtomicU32::new(0);
                loop {
                    let before = pieces[i].load(Relaxed);
                    match self.piece(url, &info, &done.0, i as u64 * PIECE, size(i), &pieces[i], live).await {
                        Ok(()) => break,
                        Err(e) => {
                            // Progress earns a fresh set of retries.
                            if pieces[i].load(Relaxed) > before {
                                fails.store(0, Relaxed);
                            }
                            let n = fails.fetch_add(1, Relaxed);
                            if e.is::<Fatal>() || n >= self.settings().max_retries {
                                return Err(e);
                            }
                            tokio::time::sleep((self.backoff * 2u32.pow(n.min(10))).min(Duration::from_secs(30))).await;
                        }
                    }
                }
            }
        }));
        let saver = async {
            loop {
                tokio::time::sleep(Duration::from_secs(1)).await;
                self.checkpoint(job.id, live);
            }
        };
        tokio::select! { r = work => { r?; } _ = saver => {} }
        Ok(done)
    }

    #[allow(clippy::too_many_arguments)]
    async fn piece(&self, url: &Url, info: &Remote, path: &Path, start: u64, size: u64, done: &AtomicU64, live: &Live) -> Result<()> {
        let have = done.load(Relaxed);
        let from = start + have;
        let mut rq = self.client.get(url.clone()).header(RANGE, format!("bytes={from}-{}", start + size - 1)).header(ACCEPT_ENCODING, "identity");
        if let Some(v) = &info.validator {
            rq = rq.header(IF_RANGE, v);
        }
        let r = check_status(rq.send().await?)?;
        if r.status() != StatusCode::PARTIAL_CONTENT {
            return Err(fatal("The file changed on the site during the download. Retry to start again"));
        }
        if content_range(&r) != Some((from, info.total)) {
            bail!("The site sent the wrong part of the file");
        }
        let mut f = OpenOptions::new().write(true).open(path)?;
        f.seek(SeekFrom::Start(from))?;
        let mut left = size - have;
        let mut body = r.bytes_stream();
        while left > 0 {
            let chunk = body.next().await.context("The connection closed early")??;
            let chunk = &chunk[..chunk.len().min(left as usize)];
            self.limiter.take(chunk.len(), self.settings().rate_limit_kib * 1024).await;
            tokio::task::block_in_place(|| f.write_all(chunk)).context("The file could not be written. Check free disk space")?;
            left -= chunk.len() as u64;
            done.fetch_add(chunk.len() as u64, Relaxed);
            live.downloaded.fetch_add(chunk.len() as u64, Relaxed);
        }
        Ok(())
    }

    /// Single-connection transfer that starts from zero on each attempt.
    async fn whole(&self, url: &Url, path: &Path, total: Option<u64>, live: &Live) -> Result<()> {
        let r = check_status(self.client.get(url.clone()).header(ACCEPT_ENCODING, "identity").send().await?)?;
        let mut f = File::create(path)?;
        let mut body = r.bytes_stream();
        let mut n = 0u64;
        live.downloaded.store(0, Relaxed);
        while let Some(chunk) = body.next().await {
            let chunk = chunk?;
            self.limiter.take(chunk.len(), self.settings().rate_limit_kib * 1024).await;
            tokio::task::block_in_place(|| f.write_all(&chunk)).context("The file could not be written. Check free disk space")?;
            n += chunk.len() as u64;
            live.downloaded.store(n, Relaxed);
        }
        if total.is_some_and(|t| t != n) {
            bail!("The connection closed early");
        }
        Ok(())
    }

    /// Reads a small text resource, up to `max` bytes.
    pub async fn text(&self, url: &Url, max: usize) -> Result<Vec<u8>> {
        policy::check_fetch(url, self.allow_private)?;
        let mut body = check_status(self.client.get(url.clone()).send().await?)?.bytes_stream();
        let mut out = vec![];
        while let Some(c) = body.next().await {
            out.extend_from_slice(&c?);
            if out.len() > max {
                return Err(fatal("The file is larger than expected"));
            }
        }
        Ok(out)
    }

    /// Fetches a subtitle file and converts it to SRT.
    pub async fn fetch_subtitle(&self, s: &SubRef) -> Result<String> {
        let url = self.check_source(&s.url, None)?;
        let raw = self.retry(|| self.text(&url, 5 << 20)).await?;
        Ok(subs::to_srt(&subs::parse(&subs::decode(&raw))?))
    }

    async fn playlist(&self, url: &Url) -> Result<Playlist> {
        let raw = self.retry(|| self.text(url, 8 << 20)).await?;
        hls::parse(&String::from_utf8_lossy(&raw), url)
    }

    async fn media_playlist(&self, url: &Url) -> Result<hls::Media> {
        match self.playlist(url).await? {
            Playlist::Media(m) => Ok(m),
            Playlist::Master(_) => bail!("The stream playlist is nested in an unsupported way"),
        }
    }

    async fn fetch_hls(&self, job: &Job, url: &Url, tmp: &Path, live: &Live) -> Result<(PathBuf, String, String)> {
        if !media::has_ffmpeg() {
            bail!("FFmpeg is needed to save streams but is not installed");
        }
        let (video, audio) = match self.playlist(url).await? {
            Playlist::Media(m) => (m, vec![]),
            Playlist::Master(m) => {
                let v = m.pick(job.req.height);
                let tracks = m.pick_audio(v, &job.req.audio);
                if tracks.is_empty() && !job.req.audio.is_empty() && m.audio.iter().any(|a| a.url.is_some()) {
                    bail!("This stream does not have the audio language you chose");
                }
                let mut audio = vec![];
                for t in tracks {
                    audio.push((self.media_playlist(t.url.as_ref().unwrap()).await?, t.language));
                }
                (self.media_playlist(&v.url).await?, audio)
            }
        };
        *lock(&live.stage) = "Downloading";
        live.downloaded.store(0, Relaxed);
        let video = self.segments(job.id, &video, &tmp.join("video"), live).await?;
        let mut tracks = vec![];
        for (i, (m, lang)) in audio.iter().enumerate() {
            tracks.push((self.segments(job.id, m, &tmp.join(format!("audio{i}")), live).await?, lang.clone()));
        }
        *lock(&live.stage) = "Joining";
        let out = tmp.join("stream.mkv");
        media::mux(&video, &tracks, &out).await?;
        let name = url.path_segments().and_then(|mut s| s.next_back()).unwrap_or("stream").to_owned();
        Ok((out, "mkv".into(), name))
    }

    /// Downloads every segment, keeping finished ones for resume, then joins them.
    async fn segments(&self, id: i64, m: &hls::Media, dir: &Path, live: &Live) -> Result<PathBuf> {
        std::fs::create_dir_all(dir)?;
        let urls: Vec<Url> = m.init.iter().chain(&m.segments).cloned().collect();
        let file = &|i: usize| dir.join(format!("{i:06}"));
        let work = futures_util::stream::iter(urls.clone().into_iter().enumerate())
            .map(|(i, u)| async move {
                let path = file(i);
                if let Ok(meta) = std::fs::metadata(&path) {
                    live.downloaded.fetch_add(meta.len(), Relaxed);
                    return Ok::<_, anyhow::Error>(());
                }
                let data = self.retry(|| self.text(&u, 64 << 20)).await?;
                self.limiter.take(data.len(), self.settings().rate_limit_kib * 1024).await;
                let part = path.with_extension("part");
                tokio::task::block_in_place(|| std::fs::write(&part, &data).and_then(|_| std::fs::rename(&part, &path)))
                    .context("The file could not be written. Check free disk space")?;
                live.downloaded.fetch_add(data.len() as u64, Relaxed);
                Ok(())
            })
            .buffer_unordered(self.settings().connections);
        tokio::pin!(work);
        let mut done = 0;
        while let Some(r) = work.next().await {
            r?;
            done += 1;
            if done % 10 == 0 {
                self.checkpoint(id, live);
            }
        }
        let joined = dir.join("joined");
        tokio::task::block_in_place(|| -> Result<()> {
            let mut out = File::create(&joined)?;
            for i in 0..urls.len() {
                std::io::copy(&mut File::open(file(i))?, &mut out)?;
            }
            Ok(())
        })?;
        Ok(joined)
    }

    /// Lets ffprobe read a remote file through this process, so that every request it
    /// causes, redirects included, goes through the source policy.
    async fn probe_remote(&self, url: Url) -> Result<MediaInfo> {
        use axum::{extract::Request, response::IntoResponse, routing::get, Router};
        let mut b = [0u8; 16];
        getrandom::fill(&mut b).map_err(|e| anyhow!("no secure randomness: {e}"))?;
        let path: String = std::iter::once("/".to_owned()).chain(b.iter().map(|x| format!("{x:02x}"))).collect();
        let client = self.client.clone();
        let relay = get(move |req: Request| async move {
            let mut out = client.get(url).header(ACCEPT_ENCODING, "identity");
            if let Some(r) = req.headers().get(RANGE) {
                out = out.header(RANGE, r);
            }
            let Ok(r) = out.send().await else { return StatusCode::BAD_GATEWAY.into_response() };
            let mut head = axum::http::HeaderMap::new();
            for h in [CONTENT_RANGE, CONTENT_TYPE, CONTENT_LENGTH, ACCEPT_RANGES] {
                if let Some(v) = r.headers().get(&h) {
                    head.insert(h, v.clone());
                }
            }
            (r.status(), head, axum::body::Body::from_stream(r.bytes_stream())).into_response()
        });
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await?;
        let input = format!("http://{}{path}", listener.local_addr()?);
        let app = Router::new().route(&path, relay);
        tokio::select! {
            r = media::probe(&input) => r,
            _ = async { axum::serve(listener, app).await } => bail!("The file details could not be read"),
        }
    }

    /// Reports the real versions, tracks and size behind a link.
    pub async fn inspect(&self, raw: &str, page: Option<&str>) -> Result<serde_json::Value> {
        let url = self.check_source(raw, page)?;
        if is_playlist(&url) {
            return Ok(match self.playlist(&url).await? {
                Playlist::Media(m) => serde_json::json!({"kind": "stream", "duration": m.duration, "variants": [], "audio": []}),
                Playlist::Master(m) => {
                    let duration = self.media_playlist(&m.variants[0].url).await?.duration;
                    let variants: Vec<_> = m
                        .variants
                        .iter()
                        .map(|v| {
                            let mut j = serde_json::json!(v);
                            j["estimated_size"] = ((v.bandwidth as f64 / 8.0 * duration) as u64).into();
                            j
                        })
                        .collect();
                    serde_json::json!({"kind": "stream", "duration": duration, "variants": variants, "audio": m.audio})
                }
            });
        }
        let r = self.head(&url).await?;
        if r.ext.is_none() {
            bail!("This link is not a supported video or audio file");
        }
        let probed = self.probe_remote(r.final_url).await;
        Ok(serde_json::json!({
            "kind": "file",
            "name": r.name,
            "size": r.total,
            "resumable": r.ranges,
            "release": media::parse_release(&r.name),
            "media": probed.as_ref().ok(),
            "note": probed.as_ref().err().map(|e| e.to_string()),
        }))
    }
}

fn part_matches(p: &Path, total: u64) -> bool {
    std::fs::metadata(p).is_ok_and(|m| m.len() == total)
}

fn sha1_file(p: &Path) -> Result<String> {
    let mut f = File::open(p)?;
    let mut h = Sha1::new();
    let mut buf = vec![0; 1 << 20];
    loop {
        let n = f.read(&mut buf)?;
        if n == 0 {
            return Ok(h.finalize().iter().map(|b| format!("{b:02x}")).collect());
        }
        h.update(&buf[..n]);
    }
}

/// A message suitable for the user, without URLs or library internals.
pub fn friendly(e: &anyhow::Error) -> String {
    match e.downcast_ref::<reqwest::Error>() {
        Some(r) if r.is_timeout() => "The site took too long to respond".into(),
        Some(r) if r.is_redirect() => "The link redirects somewhere CineVault does not download from".into(),
        Some(r) if r.is_connect() => "The site could not be reached".into(),
        Some(_) => "The connection was interrupted".into(),
        None => e.to_string(),
    }
}
