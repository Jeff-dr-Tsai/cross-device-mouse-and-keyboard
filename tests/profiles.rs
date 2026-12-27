//! Profile tests use isolated directories and loopback only. Never start a
//! desktop backend or read a real user's profile directory.
use cross_device_mouse_and_keyboard::{link::Link, profile::Store, router::Edge};
use std::{
    io::{BufRead, BufReader},
    net::{Ipv4Addr, SocketAddrV4},
    path::Path,
    process::{Command, Stdio},
    time::Duration,
};
use tokio::{net::TcpListener, time::timeout};

fn stores(root: &Path) -> (Store, Store) {
    let store = |name: &str| {
        Store::at(
            root.join(name)
                .join(env!("CARGO_PKG_NAME"))
                .join("profiles"),
        )
    };
    (store("host"), store("join"))
}

async fn fresh(port: u16) -> (Link, Link) {
    let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port))
        .await
        .unwrap();
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, listener.local_addr().unwrap().port());
    let (a, b) = tokio::try_join!(Link::host(listener, false), Link::join(addr)).unwrap();
    assert_eq!(a.code().unwrap(), b.code().unwrap());
    (a, b)
}
async fn save(root: &Path, port: u16, only: bool) {
    let (s, t) = stores(root);
    let (a, b) = fresh(port).await;
    let (ca, cb) = tokio::try_join!(
        a.remember(Edge::Right, 1.5, only, &s, "工作站 書桌"),
        b.remember(Edge::Right, 0.75, only, &t, "Windows")
    )
    .unwrap();
    assert_eq!(ca.edge, Edge::Right);
    assert_eq!(cb.edge, Edge::Left);
    tokio::try_join!(ca.probe(), cb.probe()).unwrap();
    tokio::join!(a.shutdown(), b.shutdown());
}

#[tokio::test]
async fn save_reopen_reconnect_and_forget() {
    let d = tempfile::tempdir().unwrap();
    save(d.path(), 0, false).await;
    let (s, t) = stores(d.path());
    assert_eq!(s.names().unwrap(), ["工作站 書桌"]);
    assert_eq!(t.names().unwrap(), ["Windows"]);
    assert!(s.available("工作站 書桌").is_err());
    let host = s.load("工作站 書桌").unwrap();
    assert!(host.is_host());
    assert_eq!(host.edge(), Edge::Right);
    assert_eq!(host.speed(), 1.5);
    assert!(
        t.set_address("Windows", Ipv4Addr::new(192, 0, 2, 1))
            .is_err()
    );
    t.set_address("Windows", Ipv4Addr::new(192, 168, 1, 7))
        .unwrap();
    assert_eq!(
        *t.load("Windows").unwrap().endpoint().ip(),
        Ipv4Addr::new(192, 168, 1, 7)
    );
    t.set_address("Windows", Ipv4Addr::LOCALHOST).unwrap();
    let client = t.load("Windows").unwrap();
    assert!(!client.is_host());
    assert_eq!(client.edge(), Edge::Left);
    assert_eq!(client.speed(), 0.75);
    assert_eq!(host.endpoint(), client.endpoint());
    for _ in 0..2 {
        let (a, b) = tokio::try_join!(biased;Link::resume(&host),Link::resume(&client)).unwrap();
        assert!(
            a.remember(Edge::Right, 1., false, &s, "copy")
                .await
                .is_err()
        );
        let (ca, cb) =
            tokio::try_join!(a.confirm(host.edge(), true), b.confirm(client.edge(), true)).unwrap();
        tokio::try_join!(ca.probe(), cb.probe()).unwrap();
        tokio::join!(a.shutdown(), b.shutdown());
    }
    t.verify_current(&client).unwrap();
    t.forget("Windows").unwrap();
    assert!(t.verify_current(&client).is_err());
    assert!(t.names().unwrap().is_empty());
    assert!(t.load("Windows").is_err());
    assert!(s.load("工作站 書桌").is_ok());
}

#[tokio::test]
async fn same_address_different_pair_is_rejected_and_original_remains_valid() {
    let d = tempfile::tempdir().unwrap();
    let other = tempfile::tempdir().unwrap();
    save(d.path(), 0, true).await;
    let (s, t) = stores(d.path());
    let host = s.load("工作站 書桌").unwrap();
    save(other.path(), host.endpoint().port(), true).await;
    let stranger = stores(other.path()).1.load("Windows").unwrap();
    assert_eq!(host.endpoint(), stranger.endpoint());
    let (bad_server, bad_client) = timeout(Duration::from_secs(5), async {
        tokio::join!(biased;Link::resume(&host),Link::resume(&stranger))
    })
    .await
    .unwrap();
    assert!(bad_server.is_err());
    let err = bad_client.err().expect("unexpected client success");
    let detail = format!("{err:#}").to_lowercase();
    assert!(
        detail.contains("certificate") || detail.contains("unknownissuer"),
        "incorrect failure: {detail}"
    );
    let host = s.load("工作站 書桌").unwrap();
    let client = t.load("Windows").unwrap();
    let (a, b) = tokio::try_join!(biased;Link::resume(&host),Link::resume(&client)).unwrap();
    tokio::join!(a.shutdown(), b.shutdown());
}

#[tokio::test]
async fn no_fallback_to_unverified_new_pair() {
    let d = tempfile::tempdir().unwrap();
    save(d.path(), 0, true).await;
    let host = stores(d.path()).0.load("工作站 書桌").unwrap();
    let (a, b) = tokio::join!(biased; Link::resume(&host), Link::join(host.endpoint()));
    assert!(a.is_err() && b.is_err());
}
#[tokio::test]
async fn both_must_agree_on_saving_and_sharing() {
    let d = tempfile::tempdir().unwrap();
    let (s, t) = stores(d.path());
    let (a, b) = fresh(0).await;
    let (one, two) = tokio::join!(
        a.remember(Edge::Left, 1., false, &s, "a"),
        b.confirm(Edge::Right, false)
    );
    assert!(one.is_err() && two.is_err());
    assert!(s.names().unwrap().is_empty());
    let (a, b) = fresh(0).await;
    let (one, two) = tokio::join!(
        a.remember(Edge::Left, 1., false, &s, "a"),
        b.remember(Edge::Right, 1., true, &t, "b")
    );
    assert!(one.is_err() && two.is_err());
    assert!(s.names().unwrap().is_empty() && t.names().unwrap().is_empty());
}

#[test]
fn names_are_local_and_cannot_escape_directory() {
    let d = tempfile::tempdir().unwrap();
    let s = Store::at(d.path().join("unused"));
    for name in [
        "",
        "..",
        "a/b",
        "a\\b",
        "name\nnext",
        "..\\outside",
        "abc:bad",
        " leading",
        " .",
        "a\x1bb",
    ] {
        assert!(s.available(name).is_err());
        assert!(s.load(name).is_err());
    }
    assert!(s.available("書桌 1-a_B").is_ok());
    assert!(!d.path().join("unused").exists());
}
#[cfg(unix)]
#[tokio::test]
async fn private_permissions_and_tampered_files() {
    use std::{
        fs,
        os::unix::fs::{PermissionsExt, symlink},
    };
    let d = tempfile::tempdir().unwrap();
    save(d.path(), 0, true).await;
    let s = stores(d.path()).0;
    let path = d
        .path()
        .join("host")
        .join(env!("CARGO_PKG_NAME"))
        .join("profiles");
    let file = fs::read_dir(&path).unwrap().next().unwrap().unwrap().path();
    assert_eq!(path.metadata().unwrap().permissions().mode() & 0o777, 0o700);
    assert_eq!(file.metadata().unwrap().permissions().mode() & 0o777, 0o600);
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(s.load("工作站 書桌").is_err());
    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    fs::write(&file, b"invalid profile").unwrap();
    assert!(s.load("工作站 書桌").is_err());
    fs::rename(&file, path.join("backup")).unwrap();
    symlink(path.join("backup"), &file).unwrap();
    assert!(s.load("工作站 書桌").is_err());
}

fn cli(root: &Path, side: &str) -> Command {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_cross-device-mouse-and-keyboard"));
    cmd.env("XDG_CONFIG_HOME", root.join(side))
        .env("LOCALAPPDATA", root.join(side))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    cmd
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn separate_cli_processes_resume_from_disk_without_pair_code_or_stdin() {
    let d = tempfile::tempdir().unwrap();
    save(d.path(), 0, true).await;
    let list = cli(d.path(), "host").arg("profiles").output().unwrap();
    let summary = String::from_utf8(list.stdout).unwrap();
    assert!(
        summary.contains("工作站 書桌") && summary.contains("右側") && !summary.contains("key")
    );
    let mut host = cli(d.path(), "host")
        .args(["resume", "工作站 書桌", "--probe"])
        .spawn()
        .unwrap();
    let mut reader = BufReader::new(host.stdout.take().unwrap());
    let mut text = String::new();
    for _ in 0..2 {
        reader.read_line(&mut text).unwrap();
    }
    assert!(text.contains("等待已配對"));
    let client = cli(d.path(), "join")
        .args(["resume", "Windows", "--probe"])
        .output()
        .unwrap();
    let server = host.wait_with_output().unwrap();
    use std::io::Read;
    reader.read_to_string(&mut text).unwrap();
    assert!(
        client.status.success() && server.status.success(),
        "{} {}",
        String::from_utf8_lossy(&client.stderr),
        String::from_utf8_lossy(&server.stderr)
    );
    for msg in [text, String::from_utf8(client.stdout).unwrap()] {
        assert!(msg.contains("設定檔身分驗證成功") && msg.contains("測試通過"));
        assert!(!msg.contains("本次配對碼") && !msg.contains("輸入 yes"));
    }
}

#[tokio::test]
async fn client_can_choose_profile_before_server() {
    let d = tempfile::tempdir().unwrap();
    save(d.path(), 0, true).await;
    let (s, t) = stores(d.path());
    let host = s.load("工作站 書桌").unwrap();
    let join = t.load("Windows").unwrap();
    let (a, b) = timeout(Duration::from_secs(5), async {
        tokio::try_join!(Link::resume(&join), async {
            tokio::time::sleep(Duration::from_millis(150)).await;
            Link::resume(&host).await
        })
    })
    .await
    .unwrap()
    .unwrap();
    assert_eq!(a.code().unwrap(), b.code().unwrap());
    tokio::join!(a.shutdown(), b.shutdown());
}

use cross_device_mouse_and_keyboard::{
    recovery::Session,
    router::{Command as Cmd, Local},
};
use tokio::sync::mpsc;

#[tokio::test]
async fn trusted_session_recovers_after_hard_outage_and_obeys_manual_exit() {
    let dir = tempfile::tempdir().unwrap();
    save(dir.path(), 0, true).await;
    let (s, t) = stores(dir.path());
    let host = s.load("工作站 書桌").unwrap();
    let join = t.load("Windows").unwrap();
    let (a, b) = tokio::try_join!(biased;Link::resume(&host),Link::resume(&join)).unwrap();
    let (ca, cb) =
        tokio::try_join!(a.confirm(host.edge(), false), b.confirm(join.edge(), false)).unwrap();
    let (ea, ra) = mpsc::channel(24);
    let (eb, rb) = mpsc::channel(24);
    let (ta, mut da) = mpsc::channel(24);
    let (tb, mut db) = mpsc::channel(24);
    ea.send(Local::Ready(1920, 1080)).await.unwrap();
    eb.send(Local::Ready(2560, 1440)).await.unwrap();
    let wa = tokio::spawn(async move {
        let mut current = Some(a);
        let result = Session::new(1., ra, ta)
            .supervise(&mut current, ca, Some((&s, &host)))
            .await;
        if let Some(link) = current {
            link.shutdown().await;
        }
        result
    });
    let mut wb = Box::pin(async move {
        let mut current = Some(b);
        let result = Session::new(1., rb, tb)
            .supervise(&mut current, cb, Some((&t, &join)))
            .await;
        if let Some(link) = current {
            link.shutdown().await;
        }
        result
    });
    tokio::select! {
        r=&mut wb=>panic!("before session: {r:?}"),
        c=db.recv()=>assert_eq!(c,Some(Cmd::Arm)),
    }
    assert_eq!(da.recv().await, Some(Cmd::Arm));
    // B's process stops servicing application frames. A must close the
    // old QUIC connection, then allow a new mutually verified connection.
    tokio::time::sleep(Duration::from_millis(10750)).await;
    assert_eq!(da.try_recv().unwrap(), Cmd::Suspend);
    let wb = tokio::spawn(wb);
    timeout(Duration::from_secs(12), async {
        assert_eq!(db.recv().await, Some(Cmd::Suspend));
        assert_eq!(da.recv().await, Some(Cmd::Arm));
        assert_eq!(db.recv().await, Some(Cmd::Arm));
        eb.send(Local::Enter(0.7)).await.unwrap();
        assert!(matches!(
            da.recv().await,
            Some(Cmd::Place { first: true, .. })
        ));
        ea.send(Local::Quit).await.unwrap();
        wa.await.unwrap().unwrap();
        wb.await.unwrap().unwrap();
        assert_eq!(db.recv().await, Some(Cmd::Suspend));
        assert_eq!(db.recv().await, None);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn revocation_stops_a_pending_reconnect() {
    let dir = tempfile::tempdir().unwrap();
    save(dir.path(), 0, true).await;
    let (s, t) = stores(dir.path());
    let host = s.load("工作站 書桌").unwrap();
    let join = t.load("Windows").unwrap();
    let (a, b) = tokio::try_join!(biased;Link::resume(&host),Link::resume(&join)).unwrap();
    let (ca, cb) =
        tokio::try_join!(a.confirm(host.edge(), false), b.confirm(join.edge(), false)).unwrap();
    let (ea, ra) = mpsc::channel(24);
    let (eb, rb) = mpsc::channel(24);
    let (ta, mut da) = mpsc::channel(24);
    let (tb, mut db) = mpsc::channel(24);
    ea.send(Local::Ready(1920, 1080)).await.unwrap();
    eb.send(Local::Ready(2560, 1440)).await.unwrap();
    let mut current = Some(a);
    let mut session = Session::new(1., ra, ta);
    let mut job = Box::pin(session.supervise(&mut current, ca, Some((&s, &host))));
    let wb = tokio::spawn(cb.run(1., rb, tb));
    tokio::select! {
        _=&mut job=>panic!("stopped before test"),
        c=da.recv()=>assert_eq!(c,Some(Cmd::Arm))
    }
    assert_eq!(db.recv().await, Some(Cmd::Arm));
    b.request_retry();
    let check = async {
        assert_eq!(da.recv().await, Some(Cmd::Suspend));
        tokio::time::sleep(Duration::from_millis(1500)).await;
        s.forget("工作站 書桌").unwrap();
    };
    let ((), result) = timeout(Duration::from_secs(7), async {
        tokio::join!(check, &mut job)
    })
    .await
    .unwrap();
    assert!(result.is_err());
    assert!(da.try_recv().is_err());
    wb.abort();
}
