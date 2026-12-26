[Overview](index.md) · [User guide](guide.md) · [Development](development.md) · [Security](security.md)

# Security

## Audit, December 2026

This was a source review by Claude Code, the AI tool that also wrote the code, together with dependency scans. It is not an independent audit or a penetration test.

### Found and fixed

| Severity | Finding | Fix |
| --- | --- | --- |
| Medium | **Checks bypassed by redirects.** FFmpeg read remote files itself, so an authorized site could redirect it to an address the app refuses, including the local network. Confirmed with a working test | FFmpeg now reads through the app, which checks every request. Regression test added |
| Medium | **Vulnerable SQLite** in a dependency ([RUSTSEC-2026-0459](https://rustsec.org/advisories/RUSTSEC-2026-0459)) | Upgraded |
| Low | **Access token in URLs.** It was visible in process lists and could stay in browser history | URLs now carry a code that works once and expires after two minutes. Regression test added |
| Low | **Memory use.** A hostile stream could make the app hold up to 4 GB | Limit per segment cut from 256 MB to 64 MB |
| Low | **Some reserved addresses allowed**, including IPv4 addresses embedded in IPv6 | Now refused. Test added |
| Low | **A malformed link could break the Downloads page** or the extension's page scan | Handled safely |
| Hardening | FFmpeg could guess the format of stream segments. No working attack was found | Only media formats are accepted. Test added |

### Checked, no problem found

- Requests need a 192-bit random token, and requests for other host names are refused, which stops other websites from using the local API
- File names from the internet cannot leave the library folder
- Text from catalogs and web pages is never treated as HTML, in the dashboard or the extension
- Programs and archives disguised as videos are deleted
- API keys can be replaced through the API but not read back
- The extension asks for access to a site only when you turn on its download button

### Known limits

- **API keys and the token are stored unencrypted.** On Linux and macOS only your account can read the file. On Windows it relies on the permissions of your user folder
- **The dashboard keeps the token in the browser's storage** for `127.0.0.1:7878`. Another program that later uses that port could read it
- **Downloads over plain `http` can be altered in transit.** They are verified only when the source publishes a checksum
- **FFmpeg processes files from the internet.** Keep it up to date
- **The released apps are not code-signed.** Compare downloads with `SHA256SUMS.txt`

## Ongoing checks

Dependencies are scanned on every push and every Monday. Workflow steps are pinned to exact commits, and only the release job can write to the repository.

## Report a problem

Please report vulnerabilities privately through the [Security tab](https://github.com/abranaD/moviedownloader/security) if private reporting is offered there. Otherwise open an issue that says you found a security problem, without the details.
