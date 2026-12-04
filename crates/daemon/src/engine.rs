//! The download engine: the queue in memory, scheduling, and one task per
//! running download.

use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use chrono::Utc;
use reqwest::StatusCode;
use reqwest::header::{ACCEPT_RANGES, CONTENT_DISPOSITION, CONTENT_LENGTH, CONTENT_RANGE, ETAG, IF_RANGE, LAST_MODIFIED, RANGE};
use sluice_proto::{ApiError, Download, DownloadId, DownloadStatus, ErrorCode, Event, Removed, Vpn, VpnState};
use tokio::io::AsyncWriteExt as _;
use tokio::sync::{Notify, broadcast, watch};
use tokio_util::sync::CancellationToken;

use crate::config::Config;
use crate::filename;
use crate::hosts;
use crate::net::{self, Net, UrlProblem};
use crate::store::{self, Record};

/// Progress `upsert`s per download: at most one per this interval.
const PROGRESS_EVERY: Duration = Duration::from_millis(250);
const BACKOFF_FIRST: Duration = Duration::from_secs(5);
const BACKOFF_MAX: Duration = Duration::from_secs(300);
const MAX_URLS: usize = 1000;

/// How an attempt ended badly.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum TaskError {
    /// Network trouble, timeouts, 5xx, 408, 429: retry with backoff.
    Retry(String),
    /// Retrying won't help.
    Fatal(String),
    /// 403/404/410 on a resolved URL: resolve again once.
    Expired(String),
}

impl TaskError {
    pub fn from_reqwest(e: reqwest::Error) -> Self {
        if let Some(m) = net::is_blocked(&e) {
            return Self::Fatal(format!("blocked target: {m}"));
        }
        if e.is_builder() {
            return Self::Fatal(format!("invalid request: {e}"));
        }
        Self::Retry(describe(&e))
    }

    /// For a non-success status. `resolved` is true when the URL came from a
    /// host handler, so a 403/404/410 may only mean the link expired.
    pub fn from_status(status: StatusCode, resolved: bool) -> Self {
        let code = status.as_u16();
        let msg = format!("HTTP {status}");
        if resolved && hosts::looks_expired(status) {
            Self::Expired(msg)
        } else if code == 408 || code == 429 || status.is_server_error() {
            Self::Retry(msg)
        } else if status.is_client_error() {
            Self::Fatal(msg)
        } else {
            Self::Retry(msg)
        }
    }
}

fn describe(e: &(dyn std::error::Error + 'static)) -> String {
    let mut msg = e.to_string();
    let mut cur = e.source();
    while let Some(s) = cur {
        let s_msg = s.to_string();
        if !msg.contains(&s_msg) {
            msg.push_str(": ");
            msg.push_str(&s_msg);
        }
        cur = s.source();
    }
    msg
}

fn io_error(e: std::io::Error) -> TaskError {
    if e.raw_os_error() == Some(libc::ENOSPC) {
        TaskError::Fatal("the disk is full".into())
    } else {
        TaskError::Fatal(format!("can't write the file: {e}"))
    }
}

pub fn backoff(attempts: u32) -> Duration {
    let base = BACKOFF_FIRST.saturating_mul(1 << attempts.saturating_sub(1).min(10)).min(BACKOFF_MAX);
    let jitter = rand::random_range(0..=base.as_millis() as u64 / 5);
    (base + Duration::from_millis(jitter)).min(BACKOFF_MAX)
}

struct RunHandle {
    id: u64,
    cancel: CancellationToken,
    progressed: bool,
}

struct Entry {
    rec: Record,
    run: Option<RunHandle>,
    last_emit: Option<Instant>,
}

#[derive(Default)]
struct State {
    entries: HashMap<DownloadId, Entry>,
    /// Filenames chosen by unfinished downloads.
    reserved: HashSet<String>,
    next_seq: u64,
}

pub struct Engine {
    cfg: Arc<Config>,
    net: Arc<Net>,
    state: Mutex<State>,
    events: broadcast::Sender<Event>,
    vpn: watch::Receiver<Vpn>,
    wake: Notify,
    dirty: Notify,
    /// Pinged when a download goes `waiting`, so the VPN monitor re-checks.
    pub vpn_check: Arc<Notify>,
    run_seq: AtomicU64,
    /// One save at a time, so an older snapshot never lands last and two
    /// writers never share the temporary file.
    save_lock: tokio::sync::Mutex<()>,
}

fn not_found(id: &DownloadId) -> ApiError {
    ApiError::new(ErrorCode::NotFound, format!("no download {id}"))
}

impl Engine {
    pub fn new(
        cfg: Arc<Config>,
        net: Arc<Net>,
        records: Vec<Record>,
        events: broadcast::Sender<Event>,
        vpn: watch::Receiver<Vpn>,
        vpn_check: Arc<Notify>,
    ) -> Arc<Self> {
        let mut state = State::default();
        for mut rec in records {
            let d = &mut rec.download;
            if matches!(d.status, DownloadStatus::Resolving | DownloadStatus::Downloading) {
                d.status = DownloadStatus::Queued;
            }
            if d.status != DownloadStatus::Done {
                d.bytes_received = d
                    .filename
                    .as_ref()
                    .and_then(|n| std::fs::metadata(cfg.download_dir.join(format!("{n}.part"))).ok())
                    .map_or(0, |m| m.len());
                if let Some(n) = &d.filename {
                    state.reserved.insert(n.clone());
                }
            }
            state.next_seq = state.next_seq.max(rec.seq + 1);
            state.entries.insert(d.id.clone(), Entry { rec, run: None, last_emit: None });
        }
        Arc::new(Self {
            cfg,
            net,
            state: Mutex::new(state),
            events,
            vpn,
            wake: Notify::new(),
            dirty: Notify::new(),
            vpn_check,
            run_seq: AtomicU64::new(1),
            save_lock: tokio::sync::Mutex::new(()),
        })
    }

    fn part_path(&self, name: &str) -> PathBuf {
        self.cfg.download_dir.join(format!("{name}.part"))
    }

    fn emit(&self, e: &mut Entry) {
        e.last_emit = Some(Instant::now());
        let _ = self.events.send(Event::Upsert(e.rec.download.clone()));
    }

    fn changed(&self) {
        self.dirty.notify_one();
        self.wake.notify_one();
    }

    fn sorted(state: &State) -> Vec<Download> {
        let mut v: Vec<&Record> = state.entries.values().map(|e| &e.rec).collect();
        v.sort_by_key(|r| std::cmp::Reverse((r.download.created_at, r.seq)));
        v.into_iter().map(|r| r.download.clone()).collect()
    }

    /// Newest first.
    pub fn list(&self) -> Vec<Download> {
        Self::sorted(&self.state.lock().expect("not poisoned"))
    }

    /// The list and an event receiver, taken together so nothing is missed
    /// in between.
    pub fn subscribe(&self) -> (Vec<Download>, broadcast::Receiver<Event>) {
        let state = self.state.lock().expect("not poisoned");
        (Self::sorted(&state), self.events.subscribe())
    }

    pub fn add(&self, urls: &[String]) -> Result<Vec<Download>, ApiError> {
        if urls.len() > MAX_URLS {
            return Err(ApiError::new(ErrorCode::InvalidUrl, format!("at most {MAX_URLS} URLs at once")));
        }
        let mut parsed = Vec::with_capacity(urls.len());
        for (i, raw) in urls.iter().enumerate() {
            let raw = raw.trim();
            let url = url::Url::parse(raw).map_err(|e| {
                ApiError::new(ErrorCode::InvalidUrl, format!("{raw:?} is not a valid URL: {e}")).with_detail("index", i)
            })?;
            net::check_url(&url, &self.net.filter).map_err(|p| match p {
                UrlProblem::Invalid(m) => ApiError::new(ErrorCode::InvalidUrl, m).with_detail("index", i),
                UrlProblem::Blocked(m) => ApiError::new(ErrorCode::BlockedTarget, m).with_detail("index", i),
            })?;
            parsed.push((raw.to_owned(), hosts::claim(&url)));
        }
        let now = Utc::now();
        let mut state = self.state.lock().expect("not poisoned");
        let mut out = Vec::with_capacity(parsed.len());
        for (url, host) in parsed {
            let seq = state.next_seq;
            state.next_seq += 1;
            let download = Download {
                id: DownloadId(uuid::Uuid::new_v4().simple().to_string()),
                resolved_url: (!hosts::needs_resolve(host)).then(|| url.clone()),
                url,
                host,
                filename: None,
                status: DownloadStatus::Queued,
                bytes_received: 0,
                bytes_total: None,
                resumable: false,
                error: None,
                next_retry_at: None,
                created_at: now,
            };
            let mut entry = Entry { rec: Record { download, validator: None, attempts: 0, seq }, run: None, last_emit: None };
            self.emit(&mut entry);
            out.push(entry.rec.download.clone());
            state.entries.insert(entry.rec.download.id.clone(), entry);
        }
        drop(state);
        self.changed();
        Ok(out)
    }

    pub fn cancel(&self, id: &DownloadId) -> Result<Download, ApiError> {
        let mut state = self.state.lock().expect("not poisoned");
        let e = state.entries.get_mut(id).ok_or_else(|| not_found(id))?;
        if e.rec.download.status.is_finished() {
            return Err(ApiError::new(ErrorCode::Conflict, format!("download is already {:?}", e.rec.download.status).to_lowercase()));
        }
        if let Some(run) = e.run.take() {
            run.cancel.cancel();
        }
        if let Some(n) = &e.rec.download.filename {
            let _ = std::fs::remove_file(self.part_path(n));
        }
        let d = &mut e.rec.download;
        d.status = DownloadStatus::Canceled;
        d.bytes_received = 0;
        d.error = None;
        d.next_retry_at = None;
        e.rec.validator = None;
        self.emit(e);
        let out = e.rec.download.clone();
        drop(state);
        self.changed();
        Ok(out)
    }

    pub fn retry(&self, id: &DownloadId) -> Result<Download, ApiError> {
        let mut state = self.state.lock().expect("not poisoned");
        let e = state.entries.get_mut(id).ok_or_else(|| not_found(id))?;
        let d = &mut e.rec.download;
        match d.status {
            DownloadStatus::Failed | DownloadStatus::Canceled | DownloadStatus::Waiting => {
                if d.status == DownloadStatus::Canceled {
                    d.bytes_received = 0;
                }
                if d.status != DownloadStatus::Waiting && hosts::needs_resolve(d.host) {
                    // A fresh link: the old one has probably expired.
                    d.resolved_url = None;
                }
                d.status = DownloadStatus::Queued;
                d.error = None;
                d.next_retry_at = None;
                e.rec.attempts = 0;
            }
            s => {
                return Err(ApiError::new(ErrorCode::Conflict, format!("can't retry a download that is {s:?}").to_lowercase()));
            }
        }
        self.emit(e);
        let out = e.rec.download.clone();
        drop(state);
        self.changed();
        Ok(out)
    }

    pub fn remove(&self, id: &DownloadId) -> Result<(), ApiError> {
        let mut state = self.state.lock().expect("not poisoned");
        let mut e = state.entries.remove(id).ok_or_else(|| not_found(id))?;
        if let Some(run) = e.run.take() {
            run.cancel.cancel();
        }
        if let Some(n) = &e.rec.download.filename {
            if e.rec.download.status != DownloadStatus::Done {
                let _ = std::fs::remove_file(self.part_path(n));
            }
            state.reserved.remove(n);
        }
        let _ = self.events.send(Event::Remove(Removed { id: id.clone() }));
        drop(state);
        self.changed();
        Ok(())
    }

    /// Writes the queue to disk whenever it changes, at most once a second.
    pub async fn run_saver(self: Arc<Self>) {
        loop {
            self.dirty.notified().await;
            tokio::time::sleep(Duration::from_secs(1)).await;
            self.save().await;
        }
    }

    pub async fn save(&self) {
        let _guard = self.save_lock.lock().await;
        let records: Vec<Record> = {
            let state = self.state.lock().expect("not poisoned");
            let mut v: Vec<Record> = state.entries.values().map(|e| e.rec.clone()).collect();
            v.sort_by_key(|r| r.seq);
            v
        };
        let dir = self.cfg.state_dir();
        match tokio::task::spawn_blocking(move || store::save(&dir, &records)).await {
            Ok(Ok(())) => {}
            Ok(Err(e)) => eprintln!("saving the queue: {e}"),
            Err(e) => eprintln!("saving the queue: {e}"),
        }
    }

    /// Starts, holds and retries downloads as the VPN state and the queue
    /// change.
    pub async fn run_scheduler(self: Arc<Self>) {
        let mut vpn = self.vpn.clone();
        let mut last = vpn.borrow().state;
        loop {
            let state_now = vpn.borrow().state;
            let became_usable = runnable(state_now) && !runnable(last) || (state_now == VpnState::Up && last != VpnState::Up);
            last = state_now;
            let next = self.tick(state_now, became_usable);
            let sleep = next.map_or(Duration::from_secs(3600), |t| t.saturating_duration_since(Instant::now()));
            tokio::select! {
                () = self.wake.notified() => {}
                r = vpn.changed() => if r.is_err() { return },
                () = tokio::time::sleep(sleep) => {}
            }
        }
    }

    /// One scheduling pass. Returns when the next `waiting` download is due.
    fn tick(self: &Arc<Self>, vpn: VpnState, became_usable: bool) -> Option<Instant> {
        let mut state = self.state.lock().expect("not poisoned");
        let now = Utc::now();
        if vpn == VpnState::Unsafe {
            for e in state.entries.values_mut() {
                if let Some(run) = e.run.take() {
                    run.cancel.cancel();
                    let d = &mut e.rec.download;
                    d.status = DownloadStatus::Waiting;
                    d.error = Some("stopped: the VPN self-check failed".into());
                    d.next_retry_at = None;
                    self.emit(e);
                    self.dirty.notify_one();
                }
            }
            return None;
        }
        if !runnable(vpn) {
            return None;
        }
        let mut next_due: Option<chrono::DateTime<Utc>> = None;
        for e in state.entries.values_mut() {
            let d = &mut e.rec.download;
            if d.status != DownloadStatus::Waiting {
                continue;
            }
            if became_usable {
                d.next_retry_at = Some(now);
            }
            match d.next_retry_at {
                Some(t) if t > now => next_due = Some(next_due.map_or(t, |n| n.min(t))),
                _ => {
                    d.status = DownloadStatus::Queued;
                    d.next_retry_at = None;
                    self.emit(e);
                }
            }
        }
        let running = state.entries.values().filter(|e| e.run.is_some()).count();
        let mut queued: Vec<(u64, DownloadId)> = state
            .entries
            .values()
            .filter(|e| e.rec.download.status == DownloadStatus::Queued && e.run.is_none())
            .map(|e| (e.rec.seq, e.rec.download.id.clone()))
            .collect();
        queued.sort();
        for (_, id) in queued.into_iter().take(self.cfg.concurrency.saturating_sub(running)) {
            let e = state.entries.get_mut(&id).expect("listed above");
            let run_id = self.run_seq.fetch_add(1, Ordering::Relaxed);
            let cancel = CancellationToken::new();
            e.run = Some(RunHandle { id: run_id, cancel: cancel.clone(), progressed: false });
            let d = &mut e.rec.download;
            d.status = if d.resolved_url.is_none() { DownloadStatus::Resolving } else { DownloadStatus::Downloading };
            d.error = None;
            self.emit(e);
            let engine = self.clone();
            tokio::spawn(async move {
                let outcome = tokio::select! {
                    () = cancel.cancelled() => return,
                    r = engine.attempt(&id, run_id) => r,
                };
                engine.finish(&id, run_id, outcome);
            });
        }
        next_due.map(|t| Instant::now() + (t - now).to_std().unwrap_or_default())
    }

    /// Changes a running download's record. `false` if the run is no longer
    /// current (canceled, removed).
    fn update(&self, id: &DownloadId, run_id: u64, emit: bool, f: impl FnOnce(&mut Record, &mut HashSet<String>)) -> bool {
        let mut state = self.state.lock().expect("not poisoned");
        let State { entries, reserved, .. } = &mut *state;
        let Some(e) = entries.get_mut(id) else { return false };
        if e.run.as_ref().map(|r| r.id) != Some(run_id) {
            return false;
        }
        f(&mut e.rec, reserved);
        if emit {
            self.emit(e);
        }
        true
    }

    fn progress(&self, id: &DownloadId, run_id: u64, received: u64) -> bool {
        let mut state = self.state.lock().expect("not poisoned");
        let Some(e) = state.entries.get_mut(id) else { return false };
        let Some(run) = e.run.as_mut().filter(|r| r.id == run_id) else { return false };
        run.progressed = true;
        e.rec.download.bytes_received = received;
        if e.last_emit.is_none_or(|t| t.elapsed() >= PROGRESS_EVERY) {
            self.emit(e);
        }
        true
    }

    fn snapshot(&self, id: &DownloadId) -> Option<Record> {
        self.state.lock().expect("not poisoned").entries.get(id).map(|e| e.rec.clone())
    }

    fn finish(&self, id: &DownloadId, run_id: u64, outcome: Result<(), TaskError>) {
        let mut state = self.state.lock().expect("not poisoned");
        let State { entries, reserved, .. } = &mut *state;
        let Some(e) = entries.get_mut(id) else { return };
        if e.run.as_ref().map(|r| r.id) != Some(run_id) {
            return;
        }
        let run = e.run.take().expect("checked");
        let d = &mut e.rec.download;
        match outcome {
            Ok(()) => {
                d.status = DownloadStatus::Done;
                d.error = None;
                d.next_retry_at = None;
                d.bytes_total = Some(d.bytes_received);
                e.rec.attempts = 0;
                if let Some(n) = &d.filename {
                    reserved.remove(n);
                }
            }
            Err(TaskError::Retry(m)) => {
                e.rec.attempts = if run.progressed { 1 } else { e.rec.attempts + 1 };
                d.status = DownloadStatus::Waiting;
                d.error = Some(m);
                d.next_retry_at = Some(Utc::now() + backoff(e.rec.attempts));
                self.vpn_check.notify_one();
            }
            Err(TaskError::Fatal(m) | TaskError::Expired(m)) => {
                d.status = DownloadStatus::Failed;
                d.error = Some(m);
                d.next_retry_at = None;
            }
        }
        self.emit(e);
        drop(state);
        self.changed();
    }

    /// One attempt: resolve if needed, download, and resolve once more if
    /// the resolved link turns out to have expired.
    async fn attempt(&self, id: &DownloadId, run_id: u64) -> Result<(), TaskError> {
        let mut re_resolved = false;
        loop {
            let rec = self.snapshot(id).ok_or_else(|| TaskError::Fatal("removed".into()))?;
            let host = rec.download.host;
            let url = match rec.download.resolved_url.clone() {
                Some(u) => u,
                None => {
                    self.update(id, run_id, true, |r, _| r.download.status = DownloadStatus::Resolving);
                    let resolved = hosts::resolve(&self.net, host, &rec.download.url).await?;
                    let parsed = url::Url::parse(&resolved.url).map_err(|e| TaskError::Fatal(format!("the host gave an invalid file URL: {e}")))?;
                    if let Err(p) = net::check_url(&parsed, &self.net.filter) {
                        return Err(TaskError::Fatal(format!("blocked target: {p}")));
                    }
                    let dir = self.cfg.download_dir.clone();
                    self.update(id, run_id, true, |r, reserved| {
                        r.download.resolved_url = Some(resolved.url.clone());
                        if r.download.filename.is_none()
                            && let Some(n) = &resolved.filename
                        {
                            let n = filename::unique(&dir, n, reserved);
                            reserved.insert(n.clone());
                            r.download.filename = Some(n);
                        }
                        r.download.status = DownloadStatus::Downloading;
                    });
                    resolved.url
                }
            };
            match self.download(id, run_id, &url, hosts::needs_resolve(host)).await {
                Err(TaskError::Expired(_)) if hosts::needs_resolve(host) && !re_resolved => {
                    re_resolved = true;
                    self.update(id, run_id, false, |r, _| {
                        r.download.resolved_url = None;
                        r.validator = None;
                    });
                }
                other => return other,
            }
        }
    }

    async fn download(&self, id: &DownloadId, run_id: u64, url: &str, resolved: bool) -> Result<(), TaskError> {
        let rec = self.snapshot(id).ok_or_else(|| TaskError::Fatal("removed".into()))?;
        let dir = self.cfg.download_dir.clone();
        let mut offset = match &rec.download.filename {
            Some(n) => tokio::fs::metadata(dir.join(format!("{n}.part"))).await.map_or(0, |m| m.len()),
            None => 0,
        };
        let mut req = self.net.client.get(url);
        if offset > 0 {
            req = req.header(RANGE, format!("bytes={offset}-"));
            if let Some(v) = &rec.validator {
                req = req.header(IF_RANGE, v);
            }
        }
        let resp = req.send().await.map_err(TaskError::from_reqwest)?;
        let status = resp.status();
        let headers = resp.headers().clone();
        let header = |name| headers.get(name).and_then(|v: &reqwest::header::HeaderValue| v.to_str().ok());
        let content_length: Option<u64> = header(CONTENT_LENGTH).and_then(|v| v.parse().ok());
        let total = match status {
            StatusCode::PARTIAL_CONTENT => {
                let (start, total) = header(CONTENT_RANGE).and_then(parse_content_range).ok_or_else(|| {
                    TaskError::Retry("the server sent a partial response without a valid Content-Range".into())
                })?;
                if start != offset {
                    self.discard_part(id, run_id).await;
                    return Err(TaskError::Retry(format!("the server resumed at byte {start} instead of {offset}; restarting")));
                }
                total.or(content_length.map(|l| offset + l))
            }
            StatusCode::OK => {
                offset = 0;
                content_length
            }
            StatusCode::RANGE_NOT_SATISFIABLE if offset > 0 => {
                if rec.download.bytes_total == Some(offset) {
                    return self.complete(id, run_id).await;
                }
                self.discard_part(id, run_id).await;
                return Err(TaskError::Retry("the server refused to resume; restarting".into()));
            }
            s if s.is_success() => return Err(TaskError::Retry(format!("unexpected HTTP {s}"))),
            s => return Err(TaskError::from_status(s, resolved)),
        };
        let resumable = status == StatusCode::PARTIAL_CONTENT
            || header(ACCEPT_RANGES).is_some_and(|v| v.split(',').any(|u| u.trim().eq_ignore_ascii_case("bytes")));
        let validator = header(ETAG)
            .filter(|e| !e.starts_with("W/"))
            .or_else(|| header(LAST_MODIFIED))
            .map(str::to_owned);
        let suggested = header(CONTENT_DISPOSITION)
            .and_then(filename::from_content_disposition)
            .or_else(|| filename::from_url(resp.url()))
            .or_else(|| url::Url::parse(&rec.download.url).ok().as_ref().and_then(filename::from_url))
            .unwrap_or_else(|| "download".to_owned());

        let mut name = None;
        let ok = self.update(id, run_id, true, |r, reserved| {
            let d = &mut r.download;
            if d.filename.is_none() {
                let n = filename::unique(&dir, &suggested, reserved);
                reserved.insert(n.clone());
                d.filename = Some(n);
            }
            name = d.filename.clone();
            d.status = DownloadStatus::Downloading;
            d.bytes_received = offset;
            d.bytes_total = total;
            d.resumable = resumable;
            d.error = None;
            r.validator = validator;
        });
        let (true, Some(name)) = (ok, name) else { return Err(TaskError::Fatal("canceled".into())) };

        let part = dir.join(format!("{name}.part"));
        let mut opts = tokio::fs::OpenOptions::new();
        opts.create(true);
        if offset > 0 {
            opts.append(true);
        } else {
            opts.write(true).truncate(true);
        }
        let mut file = opts.open(&part).await.map_err(io_error)?;
        let mut received = offset;
        let mut resp = resp;
        while let Some(chunk) = resp.chunk().await.map_err(TaskError::from_reqwest)? {
            file.write_all(&chunk).await.map_err(io_error)?;
            received += chunk.len() as u64;
            if !self.progress(id, run_id, received) {
                return Err(TaskError::Fatal("canceled".into()));
            }
        }
        file.flush().await.map_err(io_error)?;
        file.sync_all().await.map_err(io_error)?;
        drop(file);
        self.update(id, run_id, false, |r, _| r.download.bytes_received = received);
        if let Some(t) = total
            && received != t
        {
            if received > t {
                self.discard_part(id, run_id).await;
            }
            return Err(TaskError::Retry(format!("the connection closed after {received} of {t} bytes")));
        }
        self.complete(id, run_id).await
    }

    /// Renames `<name>.part` to its final name, picking a new one if the
    /// name was taken in the meantime.
    async fn complete(&self, id: &DownloadId, run_id: u64) -> Result<(), TaskError> {
        let dir = self.cfg.download_dir.clone();
        let mut plan = None;
        self.update(id, run_id, false, |r, reserved| {
            if let Some(n) = r.download.filename.clone() {
                let final_name = if dir.join(&n).exists() {
                    reserved.remove(&n);
                    let fresh = filename::unique(&dir, &n, reserved);
                    reserved.insert(fresh.clone());
                    r.download.filename = Some(fresh.clone());
                    fresh
                } else {
                    n.clone()
                };
                plan = Some((n, final_name));
            }
        });
        let Some((part_name, final_name)) = plan else { return Err(TaskError::Fatal("canceled".into())) };
        tokio::fs::rename(dir.join(format!("{part_name}.part")), dir.join(&final_name)).await.map_err(io_error)?;
        Ok(())
    }

    async fn discard_part(&self, id: &DownloadId, run_id: u64) {
        let mut name = None;
        self.update(id, run_id, false, |r, _| {
            name = r.download.filename.clone();
            r.download.bytes_received = 0;
            r.validator = None;
        });
        if let Some(n) = name {
            let _ = tokio::fs::remove_file(self.part_path(&n)).await;
        }
    }
}

/// Downloads run when the VPN is up, and also when it's down (they fail and
/// wait like any network error). Never when unconfigured or unsafe.
fn runnable(state: VpnState) -> bool {
    matches!(state, VpnState::Up | VpnState::Down)
}

/// `bytes 100-199/1000` → (100, Some(1000)); `bytes 100-199/*` → (100, None).
pub fn parse_content_range(v: &str) -> Option<(u64, Option<u64>)> {
    let rest = v.trim().strip_prefix("bytes ")?;
    let (range, total) = rest.split_once('/')?;
    let (start, end) = range.split_once('-')?;
    let start: u64 = start.trim().parse().ok()?;
    let end: u64 = end.trim().parse().ok()?;
    if end < start {
        return None;
    }
    let total = match total.trim() {
        "*" => None,
        t => Some(t.parse().ok()?),
    };
    Some((start, total))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn statuses_classify() {
        let f = TaskError::from_status;
        assert!(matches!(f(StatusCode::NOT_FOUND, true), TaskError::Expired(_)));
        assert!(matches!(f(StatusCode::NOT_FOUND, false), TaskError::Fatal(_)));
        assert!(matches!(f(StatusCode::FORBIDDEN, false), TaskError::Fatal(_)));
        assert!(matches!(f(StatusCode::BAD_REQUEST, true), TaskError::Fatal(_)));
        assert!(matches!(f(StatusCode::REQUEST_TIMEOUT, false), TaskError::Retry(_)));
        assert!(matches!(f(StatusCode::TOO_MANY_REQUESTS, false), TaskError::Retry(_)));
        assert!(matches!(f(StatusCode::BAD_GATEWAY, true), TaskError::Retry(_)));
    }

    #[test]
    fn backoff_grows_and_caps() {
        assert!(backoff(1) >= Duration::from_secs(5) && backoff(1) <= Duration::from_secs(6));
        assert!(backoff(3) >= Duration::from_secs(20));
        assert_eq!(backoff(30), BACKOFF_MAX);
        assert!(backoff(7) <= BACKOFF_MAX);
    }

    #[test]
    fn content_range() {
        assert_eq!(parse_content_range("bytes 100-199/1000"), Some((100, Some(1000))));
        assert_eq!(parse_content_range("bytes 0-0/*"), Some((0, None)));
        assert_eq!(parse_content_range("bytes 5-1/10"), None);
        assert_eq!(parse_content_range("items 0-1/2"), None);
    }
}
