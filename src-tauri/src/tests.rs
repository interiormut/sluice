//! The client and connection loop against the real `sluiced` binary, over
//! a Unix socket in a temporary directory. Skipped if the daemon hasn't been
//! built (`cargo build -p sluiced`).

use std::sync::{Arc, Mutex};
use std::time::Duration;

use sluice_proto::app::{CommandErrorCode, Connection, ConnectionState};

use crate::client::DaemonClient;
use crate::conn::{Emit, Manager};

struct Daemon {
    child: std::process::Child,
    sock: String,
    _dir: std::path::PathBuf,
}

impl Drop for Daemon {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self._dir);
    }
}

fn start_daemon(name: &str) -> Option<Daemon> {
    let bin = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../target/debug/sluiced");
    if !bin.exists() {
        eprintln!("skipping: {} not built", bin.display());
        return None;
    }
    let dir = std::env::temp_dir().join(format!("sluice-app-test-{name}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(dir.join("dl")).unwrap();
    let sock = dir.join("d.sock").display().to_string();
    std::fs::write(
        dir.join("sluiced.toml"),
        format!(
            "download_dir = \"{}\"\nunix_socket = \"{sock}\"\nnetns_status = \"{}\"\n",
            dir.join("dl").display(),
            dir.join("status.json").display()
        ),
    )
    .unwrap();
    let child = std::process::Command::new(bin)
        .arg("--config")
        .arg(dir.join("sluiced.toml"))
        .stderr(std::process::Stdio::null())
        .spawn()
        .unwrap();
    for _ in 0..100 {
        if std::path::Path::new(&sock).exists() {
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    Some(Daemon { child, sock, _dir: dir })
}

#[tokio::test(flavor = "multi_thread")]
async fn client_against_real_daemon() {
    let Some(d) = start_daemon("client") else { return };
    let c = DaemonClient::new(&Connection::Unix { path: d.sock.clone() }).unwrap();
    assert_eq!(c.health().await.unwrap().api, sluice_proto::API_VERSION);
    let added = c.add(vec!["https://example.com/a.zip".into()]).await.unwrap();
    assert_eq!(c.list().await.unwrap()[0].id, added[0].id);
    let e = c.add(vec!["http://127.0.0.1/".into()]).await.unwrap_err();
    assert_eq!(e.code, CommandErrorCode::BlockedTarget);
    assert_eq!(c.cancel(&added[0].id).await.unwrap().status, sluice_proto::DownloadStatus::Canceled);
    c.remove(&added[0].id).await.unwrap();
    assert_eq!(c.remove(&added[0].id).await.unwrap_err().code, CommandErrorCode::NotFound);
    // Outside a namespace the self-check must fail.
    assert_eq!(c.vpn().await.unwrap().state, sluice_proto::VpnState::Unsafe);
}

#[tokio::test(flavor = "multi_thread")]
async fn manager_connects_and_forwards_events() {
    let Some(d) = start_daemon("manager") else { return };
    let seen: Arc<Mutex<Vec<(String, serde_json::Value)>>> = Arc::default();
    let rec = seen.clone();
    let emit: Emit = Arc::new(move |n, v| rec.lock().unwrap().push((n.to_owned(), v)));
    let m = Manager::new(emit);
    let state = m.connect(Connection::Unix { path: d.sock.clone() }).await;
    assert!(matches!(state, ConnectionState::Connected { .. }), "{state:?}");
    let names = || seen.lock().unwrap().iter().map(|(n, _)| n.clone()).collect::<Vec<_>>();
    let wait_for = |name: &'static str| {
        async move {
            for _ in 0..100 {
                if names().iter().any(|n| n == name) {
                    return;
                }
                tokio::time::sleep(Duration::from_millis(20)).await;
            }
        }
    };
    // The stream opens after `connect` returns; add once it's up.
    wait_for("downloads://snapshot").await;
    m.client().unwrap().add(vec!["https://example.com/b.zip".into()]).await.unwrap();
    wait_for("downloads://upsert").await;
    let names = names();
    assert_eq!(names[0], "connection://state");
    for n in ["downloads://snapshot", "vpn://status", "downloads://upsert"] {
        assert!(names.contains(&n.to_owned()), "{n} missing from {names:?}");
    }
    let snapshot = seen.lock().unwrap().iter().find(|(n, _)| n == "downloads://snapshot").unwrap().1.clone();
    assert!(snapshot.is_array(), "snapshot payload is a plain Download[]");
}

#[tokio::test(flavor = "multi_thread")]
async fn unreachable_messages() {
    let dir = std::env::temp_dir().join(format!("sluice-app-test-missing-{}", std::process::id()));
    let c = DaemonClient::new(&Connection::Unix { path: dir.join("nope.sock").display().to_string() }).unwrap();
    let e = c.health().await.unwrap_err();
    assert_eq!(e.code, CommandErrorCode::DaemonUnreachable);
    assert!(e.message.contains("isn't installed or isn't running"), "{}", e.message);

    let m = Manager::new(Arc::new(|_, _| {}));
    let state = m.connect(Connection::Unix { path: "/nonexistent/x.sock".into() }).await;
    assert!(matches!(state, ConnectionState::Error { .. }), "{state:?}");
}
