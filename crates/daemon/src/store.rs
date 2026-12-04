//! The queue on disk: one JSON file, written atomically.

use std::fs::{self, File, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::OpenOptionsExt as _;
use std::path::Path;

use serde::{Deserialize, Serialize};
use sluice_proto::Download;

/// A download plus what the engine needs to resume it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Record {
    pub download: Download,
    /// Strong `ETag` or `Last-Modified`, for `If-Range`.
    #[serde(default)]
    pub validator: Option<String>,
    /// Failed attempts in a row without progress, for backoff.
    #[serde(default)]
    pub attempts: u32,
    /// Insertion order: ties in `createdAt` within one paste.
    #[serde(default)]
    pub seq: u64,
}

#[derive(Serialize, Deserialize)]
struct QueueFile {
    version: u32,
    downloads: Vec<Record>,
}

const FILE: &str = "queue.json";

/// Loads the queue. A file that doesn't parse is renamed to
/// `queue.json.bad-<unix time>` and the daemon starts with an empty queue,
/// rather than refusing to start at all.
pub fn load(dir: &Path) -> Result<Vec<Record>, String> {
    let path = dir.join(FILE);
    match fs::read(&path) {
        Ok(bytes) => match serde_json::from_slice::<QueueFile>(&bytes) {
            Ok(q) => Ok(q.downloads),
            Err(e) => {
                let aside = dir.join(format!("{FILE}.bad-{}", chrono::Utc::now().timestamp()));
                fs::rename(&path, &aside).map_err(|re| format!("{}: {e}; moving it aside failed: {re}", path.display()))?;
                eprintln!(
                    "{} was unreadable ({e}); moved it to {} and started with an empty queue",
                    path.display(),
                    aside.display()
                );
                Ok(Vec::new())
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(Vec::new()),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

pub fn save(dir: &Path, records: &[Record]) -> std::io::Result<()> {
    fs::create_dir_all(dir)?;
    let data = serde_json::to_vec(&QueueFile { version: 1, downloads: records.to_vec() }).map_err(std::io::Error::other)?;
    let path = dir.join(FILE);
    let tmp = dir.join(format!(".{FILE}.tmp"));
    let mut f = OpenOptions::new().write(true).create(true).truncate(true).mode(0o640).open(&tmp)?;
    f.write_all(&data)?;
    f.sync_all()?;
    drop(f);
    fs::rename(&tmp, &path)?;
    File::open(dir)?.sync_all()
}

#[cfg(test)]
mod tests {
    use super::*;
    use sluice_proto::{DownloadId, DownloadStatus, Host};

    #[test]
    fn round_trip() {
        let dir = tempfile::tempdir().unwrap();
        assert!(load(dir.path()).unwrap().is_empty());
        let rec = Record {
            download: Download {
                id: DownloadId("a".into()),
                url: "https://e.com/a".into(),
                host: Host::Direct,
                resolved_url: Some("https://e.com/a".into()),
                filename: None,
                status: DownloadStatus::Queued,
                bytes_received: 0,
                bytes_total: None,
                resumable: false,
                error: None,
                next_retry_at: None,
                created_at: chrono::Utc::now(),
            },
            validator: Some("\"etag\"".into()),
            attempts: 2,
            seq: 7,
        };
        save(dir.path(), std::slice::from_ref(&rec)).unwrap();
        assert_eq!(load(dir.path()).unwrap(), vec![rec]);
    }

    #[test]
    fn corrupt_queue_is_moved_aside() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join(FILE), br#"{"version":1,"downl"#).unwrap();
        assert!(load(dir.path()).unwrap().is_empty());
        assert!(!dir.path().join(FILE).exists());
        let moved = fs::read_dir(dir.path())
            .unwrap()
            .filter(|e| e.as_ref().unwrap().file_name().to_string_lossy().starts_with("queue.json.bad-"))
            .count();
        assert_eq!(moved, 1);
    }
}
