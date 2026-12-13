//! The only browser service is an authenticated read-only monitor.
use serde_json::Value;
use std::{path::Path, process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, BufReader},
    process::Command,
};

fn cli(dir: &Path) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_hmesh"));
    c.arg("--data-dir")
        .arg(dir)
        .arg("--json")
        .kill_on_drop(true);
    c
}
#[tokio::test]
async fn no_flags_or_missing_node_can_start_a_daemon_through_panel() {
    let root = tempfile::tempdir().unwrap();
    for extra in [
        vec![],
        vec!["--admin"],
        vec!["--start-daemon"],
        vec!["--monitor"],
    ] {
        let result = tokio::time::timeout(
            Duration::from_secs(10),
            cli(root.path())
                .args(["panel", "--port", "0"])
                .args(extra)
                .output(),
        )
        .await
        .unwrap()
        .unwrap();
        assert!(!result.status.success());
        assert!(!root.path().join("identity.json").exists());
    }
}

#[tokio::test]
async fn independent_monitors_deny_owner_routes_and_writes() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path();
    assert!(
        cli(dir)
            .args(["init", "--name", "studio", "--port", "0"])
            .output()
            .await
            .unwrap()
            .status
            .success()
    );
    let mut daemon = cli(dir)
        .args(["daemon", "start"])
        .stdout(Stdio::null())
        .spawn()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(25), async {
        while !cli(dir)
            .args(["daemon", "status"])
            .output()
            .await
            .unwrap()
            .status
            .success()
        {
            tokio::time::sleep(Duration::from_millis(100)).await;
        }
    })
    .await
    .unwrap();
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    let mut previous = String::new();
    for mode in [vec![], vec!["--monitor"]] {
        let mut monitor = cli(dir)
            .args(["panel", "--port", "0"])
            .args(mode)
            .stdout(Stdio::piped())
            .spawn()
            .unwrap();
        let mut lines = BufReader::new(monitor.stdout.take().unwrap()).lines();
        let line = tokio::time::timeout(Duration::from_secs(15), lines.next_line())
            .await
            .unwrap()
            .unwrap()
            .unwrap();
        let ready: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(ready["scope"], "loopback-monitor");
        assert!(ready["owned_daemon_pid"].is_null());
        let (origin, token) = ready["url"]
            .as_str()
            .unwrap()
            .split_once("/#access=")
            .unwrap();
        assert!(origin.starts_with("http://127.0.0.1:"));
        let url = format!("{origin}/api/monitor");
        assert_eq!(
            http.get(&url)
                .bearer_auth(&previous)
                .send()
                .await
                .unwrap()
                .status(),
            401
        );
        for (key, value) in [
            ("origin", "https://example.invalid"),
            ("host", "example.invalid"),
            ("sec-fetch-site", "cross-site"),
        ] {
            assert_eq!(
                http.get(&url)
                    .bearer_auth(token)
                    .header(key, value)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                403
            );
        }
        let board = http.get(&url).bearer_auth(token).send().await.unwrap();
        assert_eq!(board.status(), 200);
        assert_eq!(board.headers()["cache-control"], "no-store");
        assert!(board.json::<Value>().await.unwrap()["rows"].is_array());
        for path in [
            "api/tasks",
            "api/native/profiles",
            "api/pairs/request",
            "api/panel/stop",
            "api/startup",
            "api/node/display-name",
            "api/overview",
            "api/folders/pick",
        ] {
            let target = format!("{origin}/{path}");
            assert_eq!(
                http.get(&target)
                    .bearer_auth(token)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                404
            );
            assert_eq!(
                http.post(target)
                    .bearer_auth(token)
                    .header("origin", origin)
                    .send()
                    .await
                    .unwrap()
                    .status(),
                403
            );
        }
        previous = token.to_owned();
        monitor.kill().await.unwrap();
        assert!(daemon.try_wait().unwrap().is_none());
    }
    assert!(
        cli(dir)
            .args(["daemon", "stop"])
            .output()
            .await
            .unwrap()
            .status
            .success()
    );
    tokio::time::timeout(Duration::from_secs(15), daemon.wait())
        .await
        .unwrap()
        .unwrap();
}
