//! SQLite persistence. Jobs and saved titles are stored as JSON documents.

use anyhow::Result;
use rusqlite::{params, Connection, OptionalExtension};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

pub struct Db(Mutex<Connection>);

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub download_dir: PathBuf,
    pub max_active: usize,
    pub connections: usize,
    /// KiB per second across all downloads; 0 means unlimited.
    pub rate_limit_kib: u64,
    pub max_retries: u32,
    pub region: String,
    pub subtitle_languages: Vec<String>,
    pub trusted_hosts: Vec<String>,
    pub tmdb_key: String,
    pub opensubtitles_key: String,
}

impl Default for Settings {
    fn default() -> Self {
        let base = dirs::video_dir().or_else(dirs::download_dir).or_else(dirs::home_dir).unwrap_or_else(|| ".".into());
        Settings {
            download_dir: base.join("CineVault"),
            max_active: 3,
            connections: 8,
            rate_limit_kib: 0,
            max_retries: 8,
            region: "US".into(),
            subtitle_languages: vec!["en".into()],
            trusted_hosts: vec![],
            tmdb_key: String::new(),
            opensubtitles_key: String::new(),
        }
    }
}

/// 192 random bits, for tokens and login codes.
pub fn random_hex() -> Result<String> {
    let mut b = [0u8; 24];
    getrandom::fill(&mut b).map_err(|e| anyhow::anyhow!("no secure randomness: {e}"))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

impl Db {
    pub fn open(path: &Path) -> Result<Db> {
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir)?;
        }
        let c = Connection::open(path)?;
        #[cfg(unix)]
        {
            // The database holds API keys and the access token.
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600))?;
        }
        c.execute_batch(
            "PRAGMA journal_mode=WAL; PRAGMA synchronous=NORMAL;
             CREATE TABLE IF NOT EXISTS kv(k TEXT PRIMARY KEY, v TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS jobs(id INTEGER PRIMARY KEY AUTOINCREMENT, data TEXT NOT NULL);
             CREATE TABLE IF NOT EXISTS saved(key TEXT PRIMARY KEY, data TEXT NOT NULL, updated INTEGER NOT NULL);",
        )?;
        Ok(Db(Mutex::new(c)))
    }

    fn c(&self) -> MutexGuard<'_, Connection> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    pub fn get<T: DeserializeOwned>(&self, key: &str) -> Result<Option<T>> {
        let v: Option<String> = self.c().query_row("SELECT v FROM kv WHERE k=?1", [key], |r| r.get(0)).optional()?;
        Ok(v.map(|s| serde_json::from_str(&s)).transpose()?)
    }

    pub fn set<T: Serialize>(&self, key: &str, v: &T) -> Result<()> {
        self.c().execute("INSERT OR REPLACE INTO kv(k,v) VALUES(?1,?2)", params![key, serde_json::to_string(v)?])?;
        Ok(())
    }

    /// The access token that the dashboard and the extension must present.
    pub fn token(&self) -> Result<String> {
        if let Some(t) = self.get("token")? {
            return Ok(t);
        }
        let t = random_hex()?;
        self.set("token", &t)?;
        Ok(t)
    }

    pub fn new_job_id(&self) -> Result<i64> {
        let c = self.c();
        c.execute("INSERT INTO jobs(data) VALUES('null')", [])?;
        Ok(c.last_insert_rowid())
    }

    pub fn save_job<T: Serialize>(&self, id: i64, job: &T) -> Result<()> {
        self.c().execute("UPDATE jobs SET data=?2 WHERE id=?1", params![id, serde_json::to_string(job)?])?;
        Ok(())
    }

    pub fn delete_job(&self, id: i64) -> Result<()> {
        self.c().execute("DELETE FROM jobs WHERE id=?1", [id])?;
        Ok(())
    }

    pub fn jobs<T: DeserializeOwned>(&self) -> Result<Vec<T>> {
        let c = self.c();
        let mut st = c.prepare("SELECT data FROM jobs ORDER BY id")?;
        let rows = st.query_map([], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows.iter().filter_map(|s| serde_json::from_str(s).ok()).collect())
    }

    pub fn put_saved<T: Serialize>(&self, key: &str, v: &T) -> Result<()> {
        self.c().execute("INSERT OR REPLACE INTO saved(key,data,updated) VALUES(?1,?2,?3)", params![key, serde_json::to_string(v)?, crate::now()])?;
        Ok(())
    }

    pub fn delete_saved(&self, key: &str) -> Result<()> {
        self.c().execute("DELETE FROM saved WHERE key=?1", [key])?;
        Ok(())
    }

    pub fn saved<T: DeserializeOwned>(&self) -> Result<Vec<T>> {
        let c = self.c();
        let mut st = c.prepare("SELECT data FROM saved ORDER BY updated DESC, rowid DESC")?;
        let rows = st.query_map([], |r| r.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()?;
        Ok(rows.iter().filter_map(|s| serde_json::from_str(s).ok()).collect())
    }
}
