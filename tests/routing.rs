use cross_device_mouse_and_keyboard::router::{
    Action::{Desktop, Send},
    Command, Edge, Held, Input, Local, Packet, Router,
};

fn receiver() -> Router {
    Router::new(Edge::Left, false, 1., 2560, 1440).unwrap()
}
#[test]
fn before_entry_nothing_is_forwarded_or_injected() {
    let mut r = receiver();
    let k = Input::Key(30, true);
    assert!(r.local(Local::Input(k)).unwrap().is_empty());
    assert!(r.remote(Packet::Input(k)).unwrap().is_empty());
}
#[test]
fn both_directions_preserve_fraction_and_cross_only_on_the_shared_edge() {
    for edge in [Edge::Left, Edge::Right] {
        let mut a = Router::new(edge, true, 1., 1920, 1080).unwrap();
        let mut b = Router::new(edge.opposite(), false, 1., 2560, 1440).unwrap();
        assert_eq!(
            a.local(Local::Enter(0.5)).unwrap(),
            [Send(Packet::Enter(0.5))]
        );
        let action = b.remote(Packet::Enter(0.5)).unwrap();
        assert_eq!(
            action,
            [Desktop(Command::Place {
                x: edge.opposite().x(2560., 4.),
                y: 719.5,
                first: true
            })]
        );
        let sign = if edge == Edge::Left { -1. } else { 1. };
        let far = b
            .remote(Packet::Input(Input::Motion(sign * 3000., 3000.)))
            .unwrap();
        assert_eq!(
            far,
            [Desktop(Command::Place {
                x: edge.x(2560., 0.),
                y: 1439.,
                first: false
            })]
        );
        let leave = b
            .remote(Packet::Input(Input::Motion(-sign * 3000., 0.)))
            .unwrap();
        assert_eq!(leave, [Desktop(Command::Reset), Send(Packet::Return(1.))]);
        assert_eq!(
            a.remote(Packet::Return(1.)).unwrap(),
            [Desktop(Command::Release(1.))]
        );
        assert!(
            b.remote(Packet::Input(Input::Key(30, true)))
                .unwrap()
                .is_empty()
        );
        assert!(
            a.local(Local::Input(Input::Key(30, true)))
                .unwrap()
                .is_empty()
        );
    }
}
#[test]
fn drag_and_modifier_must_end_before_return() {
    let mut r = receiver();
    r.remote(Packet::Enter(0.)).unwrap();
    for msg in [
        Input::Button(272, true),
        Input::Key(29, true),
        Input::Wheel(-12, 75),
        Input::Button(272, false),
    ] {
        assert_eq!(
            r.remote(Packet::Input(msg)).unwrap(),
            [Desktop(Command::Inject(msg))]
        );
    }
    let cross = Packet::Input(Input::Motion(-42., 0.));
    assert_eq!(
        r.remote(cross).unwrap(),
        [Desktop(Command::Place {
            x: 2.,
            y: 0.,
            first: false
        })]
    );
    r.remote(Packet::Input(Input::Key(29, false))).unwrap();
    assert_eq!(
        r.remote(cross).unwrap(),
        [Desktop(Command::Reset), Send(Packet::Return(0.))]
    );
}
#[test]
fn collision_keeps_one_sender_and_never_echoes() {
    let mut a = Router::new(Edge::Right, true, 1., 1920, 1080).unwrap();
    let mut b = receiver();
    a.local(Local::Enter(0.)).unwrap();
    b.local(Local::Enter(0.5)).unwrap();
    assert!(a.remote(Packet::Enter(0.5)).unwrap().is_empty());
    let actions = b.remote(Packet::Enter(0.)).unwrap();
    assert_eq!(actions[0], Desktop(Command::Release(0.)));
    let key = Input::Key(29, true);
    assert!(b.local(Local::Input(key)).unwrap().is_empty());
    assert_eq!(
        a.local(Local::Input(key)).unwrap(),
        [Send(Packet::Input(key))]
    );
    assert_eq!(
        b.remote(Packet::Input(key)).unwrap(),
        [Desktop(Command::Inject(key))]
    );
    assert_eq!(a.local(Local::Cancel).unwrap(), [Send(Packet::Cancel)]);
    assert_eq!(b.remote(Packet::Cancel).unwrap(), [Desktop(Command::Reset)]);
    assert_eq!(
        b.local(Local::Enter(0.5)).unwrap(),
        [Send(Packet::Enter(0.5))]
    );
}
#[test]
fn invalid_frames_cannot_move_or_press() {
    let mut r = receiver();
    for y in [f32::NAN, -1., 1.1] {
        assert!(r.remote(Packet::Enter(y)).is_err());
    }
    r.remote(Packet::Enter(0.2)).unwrap();
    for input in [
        Input::Key(0, true),
        Input::Button(280, true),
        Input::Motion(f32::INFINITY, 0.),
        Input::Wheel(i32::MIN, 0),
    ] {
        assert!(r.remote(Packet::Input(input)).is_err());
    }
    assert!(r.remote(Packet::Ready).is_err());
    assert!(
        r.remote(Packet::Input(Input::Key(42, false)))
            .unwrap()
            .is_empty()
    );
}
#[test]
fn interrupted_session_releases_only_our_held_inputs() {
    let mut held = Held::default();
    for input in [
        Input::Key(29, true),
        Input::Key(29, true),
        Input::Button(272, true),
        Input::Key(30, true),
        Input::Key(30, false),
    ] {
        held.note(input);
    }
    let ups = held.releases();
    assert_eq!(ups, [Input::Button(272, false), Input::Key(29, false)]);
    for up in ups {
        held.note(up);
    }
    assert!(held.releases().is_empty());
}

#[test]
fn reserved_and_duplicate_events_do_not_reach_desktop() {
    let mut r = receiver();
    r.remote(Packet::Enter(0.5)).unwrap();
    for k in [87, 88, 116, 142, 143, 255] {
        assert!(r.remote(Packet::Input(Input::Key(k, true))).is_err());
    }
    let down = Packet::Input(Input::Key(42, true));
    assert_eq!(r.remote(down).unwrap().len(), 1);
    assert!(r.remote(down).unwrap().is_empty());
    assert_eq!(
        r.remote(Packet::Input(Input::Key(42, false)))
            .unwrap()
            .len(),
        1
    );
}

#[test]
fn either_receiving_touchpad_can_reverse_an_active_visit() {
    for edge in [Edge::Left, Edge::Right] {
        let mut a = Router::new(edge, true, 1., 1600, 900).unwrap();
        let mut b = Router::new(edge.opposite(), false, 1., 2560, 1440).unwrap();
        a.local(Local::Enter(0.5)).unwrap();
        b.remote(Packet::Enter(0.5)).unwrap();
        for reverse in [false, true] {
            let (sender, receiver) = if reverse {
                (&mut b, &mut a)
            } else {
                (&mut a, &mut b)
            };
            receiver
                .remote(Packet::Input(Input::Button(272, true)))
                .unwrap();
            // The receiving machine's own touchpad reaches the shared edge.
            let actions = receiver.local(Local::Enter(0.75)).unwrap();
            assert_eq!(
                actions,
                [
                    Desktop(Command::Reset),
                    Send(Packet::Return(0.75)),
                    Send(Packet::Enter(0.75))
                ]
            );
            assert_eq!(
                sender.remote(Packet::Return(0.75)).unwrap(),
                [Desktop(Command::Release(0.75))]
            );
            assert!(matches!(
                sender.remote(Packet::Enter(0.75)).unwrap()[..],
                [Desktop(Command::Place { first: true, .. })]
            ));
            let motion = Input::Motion(1., 3.);
            assert_eq!(
                receiver.local(Local::Input(motion)).unwrap(),
                [Send(Packet::Input(motion))]
            );
            assert!(
                receiver
                    .remote(Packet::Input(Input::Key(30, true)))
                    .unwrap()
                    .is_empty()
            );
            assert!(sender.local(Local::Input(motion)).unwrap().is_empty());
        }
    }
}

#[test]
fn any_side_can_return_without_ending_the_connection() {
    let mut a = Router::new(Edge::Right, true, 1., 1920, 1080).unwrap();
    let mut b = receiver();
    for reclaim_sender in [true, false, true] {
        assert_eq!(
            a.local(Local::Enter(0.4)).unwrap(),
            [Send(Packet::Enter(0.4))]
        );
        b.remote(Packet::Enter(0.4)).unwrap();
        b.remote(Packet::Input(Input::Key(29, true))).unwrap();
        if reclaim_sender {
            assert_eq!(
                a.local(Local::Reclaim).unwrap(),
                [Desktop(Command::Recenter), Send(Packet::Cancel)]
            );
            assert_eq!(b.remote(Packet::Cancel).unwrap(), [Desktop(Command::Reset)]);
        } else {
            assert_eq!(
                b.local(Local::Reclaim).unwrap(),
                [Desktop(Command::Recenter), Send(Packet::Return(0.5))]
            );
            assert_eq!(
                a.remote(Packet::Return(0.5)).unwrap(),
                [Desktop(Command::Release(0.5))]
            );
        }
        let late = Input::Key(29, false);
        assert!(a.local(Local::Input(late)).unwrap().is_empty());
        assert!(b.remote(Packet::Input(late)).unwrap().is_empty());
    }
}

#[test]
fn injected_motion_cannot_hit_the_local_capture_barrier() {
    for edge in [Edge::Left, Edge::Right] {
        let mut r = Router::new(edge, false, 1., 2560, 1440).unwrap();
        r.remote(Packet::Enter(0.5)).unwrap();
        let dx = if edge == Edge::Left { -1. } else { 1. };
        for _ in 0..4 {
            let actions = r.remote(Packet::Input(Input::Motion(dx, 0.))).unwrap();
            let [Desktop(Command::Place { x, .. })] = actions[..] else {
                panic!("unexpected return")
            };
            assert!((2.0..=2557.).contains(&x));
        }
        assert_eq!(
            r.remote(Packet::Input(Input::Motion(dx, 0.))).unwrap(),
            [Desktop(Command::Reset), Send(Packet::Return(0.5))]
        );
    }
}
