[Overview](index.md) · [User guide](guide.md) · [Development](development.md) · [Security](security.md)

# Development

## How it fits together

```
Browser extension ──┐
                    ├── HTTP on 127.0.0.1 with a token ── Rust app ── source policy ── internet
Dashboard ──────────┘                                       │
                                                  SQLite · FFmpeg · library folder
```

| Path | Contents |
| --- | --- |
| `src/download.rs` | Queue, transfers, resume, post-processing |
| `src/hls.rs` | Stream playlists |
| `src/policy.rs` | Which addresses may be fetched |
| `src/media.rs`, `src/subs.rs` | FFmpeg, file names, subtitles |
| `src/providers/` | One adapter per catalog |
| `src/recommend.rs` | Recommendations and the assistant |
| `src/api.rs`, `ui/` | Local API and dashboard |
| `extension/` | Browser extension |

Large files are split into 8 MB pieces that connections take from a shared queue. Progress on each piece is saved every second. A resume continues only if the server confirms that the file has not changed.

## Tests

```bash
cargo test
```

This needs FFmpeg. The end-to-end tests in `tests/engine.rs` run the real engine against a local server that drops connections and returns errors.

The browser tests drive the dashboard and the extension in Chromium:

```bash
cd tests/browser && npm ci && npx playwright install chromium && npm test
```

To work on the dashboard with sample data, run this, open `http://127.0.0.1:7979` and enter the token `secret`:

```bash
cargo test --test engine demo -- --ignored
```

## Continuous integration

`.github/workflows/ci.yml` runs on every push to a `main` or `claude/` branch, on pull requests, and every Monday for new security advisories.

| Job | Checks |
| --- | --- |
| lint | Formatting, clippy with warnings as errors, JavaScript syntax |
| audit | Known vulnerabilities in Rust and npm dependencies |
| test | All Rust tests on Linux, Windows and macOS |
| browser | Dashboard and extension in Chromium |
| package | Builds the app on all three systems, starts it and calls its API |
| release | On version tags only: publishes the builds with checksums |

Every run also keeps the built apps as artifacts on its summary page.

## Release a version

Update `version` in `Cargo.toml` and `extension/manifest.json`, commit, and push a tag:

```bash
git tag v0.1.0 && git push origin v0.1.0
```

The release appears once every other job has passed.

## Add a catalog

Write a module in `src/providers/` that returns `Item` and `Detail`, and call it from `search` and `title` in `src/api.rs`. Report only what the service returns. Leave unknown fields empty so the dashboard shows "Not reported".
