use anyhow::{bail, Context, Result};
use cinevault::{api, db::Db, download::Manager, media, providers::Bases};
use std::path::PathBuf;
use std::sync::Arc;

const HELP: &str = "CineVault: media discovery and download manager

Usage: cinevault [options]
  --port <n>        Port for the local dashboard (default 7878)
  --data-dir <dir>  Where settings and history are stored
  --no-open         Do not open the dashboard in a browser
  --help            Show this text";

#[tokio::main]
async fn main() -> Result<()> {
    let mut port = 7878u16;
    let mut data: Option<PathBuf> = None;
    let mut open_ui = true;
    let mut args = std::env::args().skip(1);
    while let Some(a) = args.next() {
        match a.as_str() {
            "--port" => port = args.next().and_then(|p| p.parse().ok()).context("--port needs a number")?,
            "--data-dir" => data = Some(args.next().context("--data-dir needs a folder")?.into()),
            "--no-open" => open_ui = false,
            "--help" | "-h" => {
                println!("{HELP}");
                return Ok(());
            }
            _ => bail!("Unknown option {a}\n\n{HELP}"),
        }
    }
    let data = data.or_else(|| dirs::data_dir().map(|d| d.join("CineVault"))).context("No data folder found. Use --data-dir")?;
    // Bind first: a second copy must not touch the first one's downloads.
    let listener =
        tokio::net::TcpListener::bind(("127.0.0.1", port)).await.with_context(|| format!("Port {port} is in use. CineVault may already be running"))?;
    let db = Arc::new(Db::open(&data.join("cinevault.db"))?);
    let token: Arc<str> = db.token()?.into();
    let mgr = Manager::new(db, false)?;
    tokio::spawn(mgr.clone().run());

    let logins = api::Logins::default();
    let url = format!("http://127.0.0.1:{port}/");
    println!("CineVault is running.\n\n  Dashboard:     {url}\n  Access token:  {token}\n\nPaste the token into the extension's options, or into the dashboard if it asks. Press Ctrl+C to stop.");
    if !media::has_ffmpeg() {
        println!("\nFFmpeg was not found. Track details, audio selection and stream downloads need it.");
    }
    if open_ui {
        let _ = open::that_detached(format!("{url}#code={}", logins.issue()?));
    }
    let app = api::router(api::App { mgr, bases: Bases::default(), token, logins });
    axum::serve(listener, app)
        .with_graceful_shutdown(async {
            let _ = tokio::signal::ctrl_c().await;
        })
        .await?;
    Ok(())
}
