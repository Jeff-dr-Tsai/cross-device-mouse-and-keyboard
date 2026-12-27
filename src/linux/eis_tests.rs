//! A small EIS compositor fixture. Only talks over a private Unix socketpair.
use super::*;
use reis::{
    PendingRequestResult, eis,
    handshake::EisHandshaker,
    request::{EisRequest as Req, EisRequestConverter},
};

struct Server {
    socket: eis::Context,
    parser: EisRequestConverter,
}
async fn raw(socket: &eis::Context) -> eis::Request {
    loop {
        if let Some(result) = socket.pending_request() {
            let PendingRequestResult::Request(r) = result else {
                panic!("malformed EI request")
            };
            return r;
        }
        if let Err(e) = socket.read() {
            assert_eq!(e.kind(), std::io::ErrorKind::WouldBlock);
        }
        tokio::task::yield_now().await;
    }
}
impl Server {
    async fn new(socket: UnixStream) -> Self {
        let socket = eis::Context::new(socket).unwrap();
        let mut handshake = EisHandshaker::new(&socket, 1);
        loop {
            if let Some(hello) = handshake.handle_request(raw(&socket).await).unwrap() {
                let parser = EisRequestConverter::new(&socket, hello, 1);
                let _seat = parser.handle().add_seat(
                    Some("test"),
                    Cap::Pointer | Cap::PointerAbsolute | Cap::Keyboard | Cap::Button | Cap::Scroll,
                );
                socket.flush().unwrap();
                return Self { socket, parser };
            }
        }
    }
    async fn next(&mut self) -> Req {
        loop {
            if let Some(req) = self.parser.next_request() {
                return req;
            }
            self.parser.handle_request(raw(&self.socket).await).unwrap();
        }
    }
    async fn device(&mut self) -> reis::request::Device {
        let Req::Bind(request) = self.next().await else {
            panic!("expected seat binding")
        };
        let device = request.seat.add_device(
            Some("fake"),
            eis::device::DeviceType::Virtual,
            request.capabilities,
            |dev| {
                if dev.has_capability(Cap::PointerAbsolute) {
                    dev.device().region(0, 0, 2560, 1440, 1.5);
                }
            },
        );
        device.resumed();
        self.socket.flush().unwrap();
        device
    }
}

async fn connect(mode: ContextType) -> (Server, Connection, reis::tokio::EiConvertEventStream) {
    let (a, b) = UnixStream::pair().unwrap();
    let client = ei::Context::new(a).unwrap();
    let (server, result) = tokio::join!(Server::new(b), client.handshake_tokio("test", mode));
    let (conn, mut stream) = result.unwrap();
    let Ev::SeatAdded(e) = stream.next().await.unwrap().unwrap() else {
        panic!("no seat")
    };
    bind(&conn, &e.seat, mode == ContextType::Sender).unwrap();
    (server, conn, stream)
}

#[tokio::test]
async fn simulated_kde_receives_press_and_cleanup_on_drop() {
    timeout(Duration::from_secs(3), async {
        let (mut server, conn, mut stream) = connect(ContextType::Sender).await;
        let _device = server.device().await;
        let mut out = Output {
            conn,
            devices: vec![],
            paused: vec![],
            held: Held::default(),
            last: (0., 0.),
            anchor_x: 0.,
            seq: 0,
        };
        while !out.ready() {
            out.handle(stream.next().await.unwrap().unwrap()).unwrap();
        }
        out.place(4., 700., true).unwrap();
        out.inject(Input::Key(29, true)).unwrap();
        out.inject(Input::Button(272, true)).unwrap();
        out.inject(Input::Wheel(0, -120)).unwrap();
        drop(out);
        let mut log = vec![];
        loop {
            match server.next().await {
                Req::PointerMotionAbsolute(m) => {
                    assert_eq!((m.dx_absolute, m.dy_absolute), (4., 700.));
                    log.push("move");
                }
                Req::KeyboardKey(k) => {
                    assert_eq!(k.key, 29);
                    log.push(if k.state == eis::keyboard::KeyState::Press {
                        "down"
                    } else {
                        "up"
                    });
                }
                Req::Button(b) => {
                    assert_eq!(b.button, 272);
                    log.push(if b.state == eis::button::ButtonState::Press {
                        "press"
                    } else {
                        "release"
                    });
                }
                Req::ScrollDiscrete(s) => {
                    assert_eq!(s.discrete_dy, -120);
                    log.push("scroll");
                }
                Req::DeviceStopEmulating(_) => break,
                _ => {}
            }
        }
        assert_eq!(log, ["move", "down", "press", "scroll", "release", "up"]);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn simulated_touchpad_keyboard_and_emergency_exit() {
    timeout(Duration::from_secs(3), async {
        let (mut server, _conn, mut stream) = connect(ContextType::Receiver).await;
        let dev = server.device().await;
        dev.start_emulating(1);
        dev.interface::<eis::Pointer>()
            .unwrap()
            .motion_relative(2.5, -1.);
        dev.interface::<eis::Scroll>().unwrap().scroll(0., -1.5);
        dev.interface::<eis::Button>()
            .unwrap()
            .button(273, eis::button::ButtonState::Press);
        let keyboard = dev.interface::<eis::Keyboard>().unwrap();
        keyboard.key(30, eis::keyboard::KeyState::Press);
        keyboard.key(30, eis::keyboard::KeyState::Released);
        keyboard.key(88, eis::keyboard::KeyState::Press);
        dev.frame(100);
        server.socket.flush().unwrap();
        let mut events = Vec::new();
        while events.last() != Some(&Local::Quit) {
            if let Some(ev) = translate(stream.next().await.unwrap().unwrap()) {
                events.push(ev);
            }
        }
        assert_eq!(
            events,
            [
                Local::Input(Input::Motion(2.5, -1.)),
                Local::Input(Input::Wheel(0, -12)),
                Local::Input(Input::Button(273, true)),
                Local::Input(Input::Key(30, true)),
                Local::Input(Input::Key(30, false)),
                Local::Quit
            ]
        );
    })
    .await
    .unwrap();
}

#[test]
fn missed_portal_or_missing_first_input_cannot_hold_capture_indefinitely() {
    let now = Instant::now();
    let mut gate = CaptureGate::default();
    // EIS starts but the portal notification never arrives.
    gate.started(now);
    assert!(!gate.expired(now + Duration::from_millis(500)));
    assert!(gate.expired(now + START_LIMIT));
    assert!(
        gate.input(Local::Input(Input::Motion(-5., 0.)))
            .next()
            .is_none()
    );
    gate.clear();
    // Portal announces activation but the EIS stream never delivers input.
    gate.activate(Some(3), 0.4, now);
    gate.started(now + Duration::from_millis(800));
    assert!(gate.expired(now + START_LIMIT));
    assert_eq!(gate.clear(), Some(Some(3)));
    assert!(!gate.expired(now + START_LIMIT));
}
#[test]
fn capture_waits_for_input_and_ignores_stale_deactivation() {
    let now = Instant::now();
    let mut gate = CaptureGate::default();
    gate.activate(Some(5), 0.3, now);
    let motion = Local::Input(Input::Motion(-3., 2.));
    assert_eq!(
        gate.input(motion).collect::<Vec<_>>(),
        [Local::Enter(0.3), motion]
    );
    assert!(!gate.expired(now + START_LIMIT));
    assert!(!gate.deactivate(Some(4)));
    assert_eq!(gate.input(motion).collect::<Vec<_>>(), [motion]);
    assert!(gate.deactivate(Some(5)));
    assert!(gate.input(motion).next().is_none());
}

#[tokio::test]
async fn f11_is_local_even_if_activation_notification_is_missing() {
    timeout(Duration::from_secs(3), async {
        let (mut server, _conn, mut stream) = connect(ContextType::Receiver).await;
        let dev = server.device().await;
        dev.start_emulating(3);
        let keyboard = dev.interface::<eis::Keyboard>().unwrap();
        keyboard.key(87, eis::keyboard::KeyState::Press);
        keyboard.key(87, eis::keyboard::KeyState::Released);
        dev.frame(100);
        server.socket.flush().unwrap();
        let mut gate = CaptureGate::default();
        let mut seen = vec![];
        loop {
            let ev = stream.next().await.unwrap().unwrap();
            if matches!(ev, Ev::Frame(_)) {
                break;
            }
            if let Some(local) = translate(ev) {
                seen.extend(gate.input(local));
            }
        }
        assert_eq!(seen, [Local::Reclaim]);
    })
    .await
    .unwrap();
}

#[test]
fn quick_swipe_before_dbus_notification_stays_with_its_activation() {
    let mut gate = CaptureGate::default();
    let now = Instant::now();
    gate.pointer_started(14, now);
    let delta = Local::Input(Input::Motion(-8., 3.));
    assert!(
        gate.input(Local::Input(Input::Key(30, true)))
            .next()
            .is_none()
    );
    assert!(gate.input(delta).next().is_none());
    gate.activate(Some(14), 0.7, now);
    let queued = gate.take_motion().unwrap();
    assert_eq!(
        gate.input(queued).collect::<Vec<_>>(),
        [Local::Enter(0.7), delta]
    );
    assert!(gate.take_motion().is_none());
    assert!(gate.pointer_stopped());
    gate.pointer_started(15, now);
    assert!(gate.input(delta).next().is_none());
    gate.activate(Some(16), 0.4, now);
    assert!(gate.take_motion().is_none());
    assert!(!gate.pointer_stopped());
    assert_eq!(
        gate.input(delta).collect::<Vec<_>>(),
        [Local::Enter(0.4), delta]
    );
}

#[tokio::test]
async fn temporary_ei_device_pause_can_resume_on_the_same_connection() {
    timeout(Duration::from_secs(3), async {
        let (mut server, conn, mut stream) = connect(ContextType::Sender).await;
        let dev = server.device().await;
        let mut out = Output {
            conn,
            devices: vec![],
            paused: vec![],
            held: Held::default(),
            last: (0., 0.),
            anchor_x: 0.,
            seq: 0,
        };
        while !out.ready() {
            out.handle(stream.next().await.unwrap().unwrap()).unwrap();
        }
        out.inject(Input::Key(29, true)).unwrap();
        dev.paused();
        server.socket.flush().unwrap();
        while out.ready() {
            out.handle(stream.next().await.unwrap().unwrap()).unwrap();
        }
        out.reset().unwrap();
        assert!(out.held.releases().is_empty());
        dev.resumed();
        server.socket.flush().unwrap();
        while !out.ready() {
            out.handle(stream.next().await.unwrap().unwrap()).unwrap();
        }
        assert_eq!(out.seq, 2);
        out.place(15., 17., true).unwrap();
        out.inject(Input::Button(272, true)).unwrap();
        out.reset().unwrap();
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn removed_virtual_device_is_replaced_without_reopening_the_session() {
    timeout(Duration::from_secs(3), async {
        let (mut server, conn, mut stream) = connect(ContextType::Sender).await;
        let original = server.device().await;
        let seat = original.seat().clone();
        let mut out = Output {
            conn,
            devices: vec![],
            paused: vec![],
            held: Held::default(),
            last: (0., 0.),
            anchor_x: 0.,
            seq: 0,
        };
        while !out.ready() {
            out.handle(stream.next().await.unwrap().unwrap()).unwrap();
        }
        // Unlike a pause, a removal invalidates the device object itself.
        // Interrupt a drag, then have the same seat advertise a replacement.
        out.inject(Input::Button(272, true)).unwrap();
        while !matches!(server.next().await, Req::Button(_)) {}
        original.remove();
        server.socket.flush().unwrap();
        loop {
            let ev = stream.next().await.unwrap().unwrap();
            let removed = matches!(ev, Ev::DeviceRemoved(_));
            out.handle(ev).unwrap();
            if removed {
                break;
            }
        }
        assert!(!out.ready());
        assert!(out.devices.is_empty() && out.paused.is_empty());
        out.reset().unwrap();
        assert!(out.held.releases().is_empty());

        let replacement = seat.add_device(
            Some("replacement"),
            eis::device::DeviceType::Virtual,
            Cap::PointerAbsolute | Cap::Keyboard | Cap::Button | Cap::Scroll,
            |d| d.device().region(0, 0, 2560, 1440, 1.5),
        );
        replacement.resumed();
        server.socket.flush().unwrap();
        while !out.ready() {
            out.handle(stream.next().await.unwrap().unwrap()).unwrap();
        }
        out.place(70., 100., true).unwrap();
        loop {
            match server.next().await {
                Req::PointerMotionAbsolute(m) => {
                    assert_eq!(m.device.name(), Some("replacement"));
                    assert_eq!((m.dx_absolute, m.dy_absolute), (70., 100.));
                    break;
                }
                Req::Button(_) => panic!("stale button reached replacement device"),
                _ => {}
            }
        }
    })
    .await
    .unwrap();
}
