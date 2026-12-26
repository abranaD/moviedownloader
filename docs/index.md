[Overview](index.md) · [User guide](guide.md) · [Development](development.md) · [Security](security.md)

# Overview

CineVault has two parts that work together:

- **The desktop app** downloads files, organizes them, and searches movie catalogs. It is written in Rust, and its dashboard opens in your browser.
- **The browser extension** for Chrome, Brave and Edge finds video files on a page and sends them to the app.

![The Downloads page, with one download running and one finished](images/downloads.png)

## What it does

- Downloads over up to 16 connections, with pause, resume after a restart, automatic retry, speed limits and scheduling
- Shows the real quality of a file or stream before you download, up to 4K or 8K when the source has it
- Detects dual audio, and keeps every language or only the ones you choose
- Finds, extracts, converts and re-times subtitles
- Shows where a film can be streamed, rented, bought or downloaded
- Recommends films based on what you save
- Sorts files into movie and TV show folders

## Get started

Follow the [user guide](guide.md). The source code is on [GitHub](https://github.com/abranaD/moviedownloader).
