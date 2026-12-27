//! Real QUIC and fake desktops. No portal sessions, Windows hooks or LAN peer.
use cross_device_mouse_and_keyboard::{
    link::{Link, self_test},
    router::{Command, Edge, Input, Local},
};
use std::{
    net::{Ipv4Addr, SocketAddrV4},
    time::Duration,
};
use tokio::{net::TcpListener, sync::mpsc, time::timeout};

async fn pair() -> (Link, Link) {
    let l = TcpListener::bind((Ipv4Addr::LOCALHOST, 0)).await.unwrap();
    let addr = SocketAddrV4::new(Ipv4Addr::LOCALHOST, l.local_addr().unwrap().port());
    let (a, b) = tokio::try_join!(Link::host(l, false), Link::join(addr)).unwrap();
    assert_eq!(a.code().unwrap(), b.code().unwrap());
    (a, b)
}
#[tokio::test]
async fn diagnostic_round_trip() {
    self_test().await.unwrap();
}

#[tokio::test]
async fn reject_different_modes_before_arming() {
    let (a, b) = pair().await;
    let result = tokio::try_join!(a.confirm(Edge::Right, true), b.confirm(Edge::Left, false));
    assert!(result.is_err());
}
#[tokio::test]
async fn one_sided_consent_cannot_arm() {
    let (_a, b) = pair().await;
    assert!(
        timeout(Duration::from_millis(180), b.confirm(Edge::Right, false))
            .await
            .is_err()
    );
}
#[tokio::test]
async fn full_duplex_control_and_cleanup() {
    let (a, b) = pair().await;
    let (ca, cb) =
        tokio::try_join!(a.confirm(Edge::Right, false), b.confirm(Edge::Left, false)).unwrap();
    let (ea, ra) = mpsc::channel(20);
    let (eb, rb) = mpsc::channel(20);
    let (ta, mut da) = mpsc::channel(20);
    let (tb, mut db) = mpsc::channel(20);
    let task_a = tokio::spawn(ca.run(1., ra, ta));
    let task_b = tokio::spawn(cb.run(1., rb, tb));
    timeout(Duration::from_secs(4), async {
        ea.send(Local::Ready(1920, 1080)).await.unwrap();
        eb.send(Local::Ready(2560, 1440)).await.unwrap();
        assert_eq!(da.recv().await, Some(Command::Arm));
        assert_eq!(db.recv().await, Some(Command::Arm));
        ea.send(Local::Enter(0.5)).await.unwrap();
        assert_eq!(
            db.recv().await,
            Some(Command::Place {
                x: 4.,
                y: 719.5,
                first: true
            })
        );
        for i in [
            Input::Key(29, true),
            Input::Button(272, true),
            Input::Button(272, false),
            Input::Key(29, false),
            Input::Wheel(120, 0),
        ] {
            ea.send(Local::Input(i)).await.unwrap();
            assert_eq!(db.recv().await, Some(Command::Inject(i)));
        }
        ea.send(Local::Input(Input::Motion(-10., 0.)))
            .await
            .unwrap();
        assert_eq!(db.recv().await, Some(Command::Reset));
        assert_eq!(da.recv().await, Some(Command::Release(0.5)));
        eb.send(Local::Enter(1.)).await.unwrap();
        assert_eq!(
            da.recv().await,
            Some(Command::Place {
                x: 1915.,
                y: 1079.,
                first: true
            })
        );
        eb.send(Local::Input(Input::Button(273, true)))
            .await
            .unwrap();
        assert_eq!(
            da.recv().await,
            Some(Command::Inject(Input::Button(273, true)))
        );
        eb.send(Local::Cancel).await.unwrap();
        assert_eq!(da.recv().await, Some(Command::Reset));
        drop(b);
        assert!(task_a.await.unwrap().is_err());
        assert_eq!(da.recv().await, None);
        let _ = task_b.await;
    })
    .await
    .unwrap();
}
#[tokio::test]
async fn idle_peer_with_no_application_heartbeat_times_out() {
    let (a, b) = pair().await;
    let (ca, cb) =
        tokio::try_join!(a.confirm(Edge::Left, false), b.confirm(Edge::Right, false)).unwrap();
    let (ea, ra) = mpsc::channel(8);
    let (eb, rb) = mpsc::channel(8);
    let (ta, mut da) = mpsc::channel(8);
    let (tb, mut db) = mpsc::channel(8);
    ea.send(Local::Ready(1920, 1080)).await.unwrap();
    eb.send(Local::Ready(2560, 1440)).await.unwrap();
    let task_a = tokio::spawn(ca.run(1., ra, ta));
    let mut frozen = Box::pin(cb.run(1., rb, tb));
    tokio::select! {
        _=&mut frozen=>panic!("terminated during setup"),
        cmd=db.recv()=>assert_eq!(cmd,Some(Command::Arm)),
    }
    assert_eq!(da.recv().await, Some(Command::Arm));
    // Keep the QUIC connection open but stop polling the peer's application.
    assert_eq!(
        timeout(Duration::from_secs(4), da.recv()).await.unwrap(),
        Some(Command::Suspend)
    );
    let err = timeout(Duration::from_secs(10), task_a)
        .await
        .unwrap()
        .unwrap()
        .unwrap_err();
    assert!(err.to_string().contains("逾時"));
    assert_eq!(da.recv().await, None);
}

#[tokio::test]
async fn receiving_touchpad_reverses_direction_then_f11_restores_both_desktops() {
    let (windows, linux) = pair().await;
    let (cw, cl) = tokio::try_join!(
        windows.confirm(Edge::Right, false),
        linux.confirm(Edge::Left, false)
    )
    .unwrap();
    let (we, wr) = mpsc::channel(20);
    let (le, lr) = mpsc::channel(20);
    let (wt, mut wd) = mpsc::channel(20);
    let (lt, mut ld) = mpsc::channel(20);
    let w = tokio::spawn(cw.run(1., wr, wt));
    let l = tokio::spawn(cl.run(1., lr, lt));
    timeout(Duration::from_secs(4), async {
        we.send(Local::Ready(1920, 1080)).await.unwrap();
        le.send(Local::Ready(2560, 1440)).await.unwrap();
        assert_eq!(wd.recv().await, Some(Command::Arm));
        assert_eq!(ld.recv().await, Some(Command::Arm));
        for _ in 0..12 {
            we.send(Local::Enter(0.5)).await.unwrap();
            assert!(matches!(
                ld.recv().await,
                Some(Command::Place { first: true, .. })
            ));
            we.send(Local::Input(Input::Motion(200., 0.)))
                .await
                .unwrap();
            assert!(matches!(
                ld.recv().await,
                Some(Command::Place { first: false, .. })
            ));
            le.send(Local::Enter(0.3)).await.unwrap();
            assert_eq!(ld.recv().await, Some(Command::Reset));
            assert_eq!(wd.recv().await, Some(Command::Release(0.3)));
            assert!(matches!(
                wd.recv().await,
                Some(Command::Place { first: true, .. })
            ));
            le.send(Local::Input(Input::Wheel(0, 12))).await.unwrap();
            assert_eq!(wd.recv().await, Some(Command::Inject(Input::Wheel(0, 12))));
            le.send(Local::Reclaim).await.unwrap();
            assert_eq!(ld.recv().await, Some(Command::Recenter));
            assert_eq!(wd.recv().await, Some(Command::Reset));
        }
        we.send(Local::Quit).await.unwrap();
        w.await.unwrap().unwrap();
        l.abort();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn power_pause_drops_input_and_rearms_after_both_desktops_recover() {
    let (a, b) = pair().await;
    let (ca, cb) =
        tokio::try_join!(a.confirm(Edge::Right, false), b.confirm(Edge::Left, false)).unwrap();
    let (ea, ra) = mpsc::channel(32);
    let (eb, rb) = mpsc::channel(32);
    let (ta, mut da) = mpsc::channel(32);
    let (tb, mut db) = mpsc::channel(32);
    let wa = tokio::spawn(ca.run(1., ra, ta));
    let wb = tokio::spawn(cb.run(1., rb, tb));
    timeout(Duration::from_secs(6), async {
        ea.send(Local::Ready(1920, 1080)).await.unwrap();
        eb.send(Local::Ready(2560, 1440)).await.unwrap();
        assert_eq!(da.recv().await, Some(Command::Arm));
        assert_eq!(db.recv().await, Some(Command::Arm));
        ea.send(Local::Enter(0.5)).await.unwrap();
        ea.send(Local::Input(Input::Key(29, true))).await.unwrap();
        assert!(matches!(db.recv().await, Some(Command::Place { .. })));
        assert_eq!(db.recv().await, Some(Command::Inject(Input::Key(29, true))));
        eb.send(Local::Available(false)).await.unwrap();
        assert_eq!(db.recv().await, Some(Command::Suspend));
        assert_eq!(da.recv().await, Some(Command::Suspend));
        ea.send(Local::Enter(0.4)).await.unwrap();
        ea.send(Local::Input(Input::Key(30, true))).await.unwrap();
        tokio::time::sleep(Duration::from_millis(2200)).await;
        assert!(da.try_recv().is_err() && db.try_recv().is_err());
        eb.send(Local::Available(true)).await.unwrap();
        assert_eq!(db.recv().await, Some(Command::Arm));
        assert_eq!(da.recv().await, Some(Command::Arm));
        ea.send(Local::Input(Input::Key(29, false))).await.unwrap();
        ea.send(Local::Enter(0.8)).await.unwrap();
        assert!(matches!(
            db.recv().await,
            Some(Command::Place { first: true, .. })
        ));
        assert!(db.try_recv().is_err());
    })
    .await
    .unwrap();
    wa.abort();
    wb.abort();
}

#[tokio::test]
async fn three_second_stall_releases_before_timeout_and_suppresses_stale_frames() {
    let (a, b) = pair().await;
    let (ca, cb) =
        tokio::try_join!(a.confirm(Edge::Right, false), b.confirm(Edge::Left, false)).unwrap();
    let (ea, ra) = mpsc::channel(32);
    let (eb, rb) = mpsc::channel(32);
    let (ta, mut da) = mpsc::channel(32);
    let (tb, mut db) = mpsc::channel(32);
    ea.send(Local::Ready(1920, 1080)).await.unwrap();
    eb.send(Local::Ready(2560, 1440)).await.unwrap();
    let wa = tokio::spawn(ca.run(1., ra, ta));
    let mut peer = Box::pin(cb.run(1., rb, tb));
    tokio::select! {
        _=&mut peer=>panic!("peer ended early"),
        cmd=db.recv()=>assert_eq!(cmd,Some(Command::Arm))
    }
    assert_eq!(da.recv().await, Some(Command::Arm));
    // Stop polling B, so it has queued data but no application heartbeats.
    ea.send(Local::Enter(0.4)).await.unwrap();
    ea.send(Local::Input(Input::Key(30, true))).await.unwrap();
    tokio::time::sleep(Duration::from_secs(3)).await;
    assert_eq!(da.try_recv().unwrap(), Command::Suspend);
    let wb = tokio::spawn(peer);
    timeout(Duration::from_secs(5), async {
        assert_eq!(db.recv().await, Some(Command::Suspend));
        assert_eq!(da.recv().await, Some(Command::Arm));
        assert_eq!(db.recv().await, Some(Command::Arm));
        assert!(db.try_recv().is_err());
        eb.send(Local::Enter(0.5)).await.unwrap();
        assert!(matches!(
            da.recv().await,
            Some(Command::Place { first: true, .. })
        ));
    })
    .await
    .unwrap();
    wa.abort();
    wb.abort();
}
