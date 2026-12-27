//! KDE Wayland backend. The portal owns permission and focus. reis implements
//! the libei wire protocol in Rust, without opening /dev/input or /dev/uinput.
#[path = "linux/power.rs"]
mod power;
use crate::diagnostics::event;
use crate::router::{Command, Edge, Held, Input, Local};
use anyhow::{Context, Result, bail, ensure};
use ashpd::desktop::{input_capture as ic, remote_desktop as rd};
use futures_util::StreamExt;
use reis::{
    ei,
    ei::handshake::ContextType,
    event::{Connection, Device, DeviceCapability as Cap, EiEvent as Ev},
};
use rustix::time::{ClockId, clock_gettime};
use std::{os::unix::net::UnixStream, time::Duration};
use tokio::{
    sync::mpsc::{Receiver, Sender},
    time::{Instant, interval, timeout},
};

const CAPTURE: ic::Capabilities = ic::Capabilities::KEYBOARD.union(ic::Capabilities::POINTER);
const EMULATE: rd::DeviceType = rd::DeviceType::KEYBOARD.union(rd::DeviceType::POINTER);

pub async fn doctor() -> Result<()> {
    let capture = ic::InputCapture::new().await?;
    let remote = rd::RemoteDesktop::new().await?;
    let a = capture.supported_capabilities().await?.contains(CAPTURE);
    let b = remote.available_device_types().await?.contains(EMULATE);
    println!(
        "InputCapture v{} 鍵盤與指標 {a}\nRemoteDesktop v{} 鍵盤與指標 {b}",
        capture.version(),
        remote.version()
    );
    ensure!(
        a && b && capture.version() >= 2 && remote.version() >= 2,
        "需要支援 v2 的桌面入口"
    );
    let power = power::Power::new().await?;
    println!("KDE 鎖定監測可用，睡眠監測 {}", power.monitors_sleep());
    Ok(())
}

fn bind(conn: &Connection, seat: &reis::event::Seat, remote: bool) -> Result<()> {
    let mut caps = Cap::Pointer | Cap::Button | Cap::Keyboard | Cap::Scroll;
    if remote {
        caps |= Cap::PointerAbsolute;
    }
    seat.bind_capabilities(caps);
    conn.flush()?;
    Ok(())
}

struct Output {
    conn: Connection,
    devices: Vec<Device>,
    paused: Vec<Device>,
    held: Held,
    last: (f32, f32),
    anchor_x: f32,
    seq: u32,
}
impl Output {
    fn handle(&mut self, ev: Ev) -> Result<()> {
        match ev {
            Ev::SeatAdded(e) => bind(&self.conn, &e.seat, true)?,
            Ev::DeviceResumed(e) => {
                if self.paused.contains(&e.device) {
                    event("kde.device_resumed");
                }
                self.paused.retain(|d| *d != e.device);
                if !self.devices.contains(&e.device) {
                    self.seq = self.seq.wrapping_add(1);
                    e.device
                        .device()
                        .start_emulating(self.conn.serial(), self.seq);
                    self.conn.flush()?;
                    self.devices.push(e.device);
                }
            }
            Ev::DevicePaused(e) => {
                if self.devices.contains(&e.device) {
                    event("kde.device_paused");
                    self.devices.retain(|d| *d != e.device);
                    self.paused.push(e.device);
                }
            }
            Ev::DeviceRemoved(e) => {
                event("kde.device_removed");
                self.devices.retain(|d| *d != e.device);
                self.paused.retain(|d| *d != e.device);
            }
            Ev::Disconnected(_) | Ev::SeatRemoved(_) => bail!("KDE 已關閉遠端輸入"),
            _ => {}
        }
        Ok(())
    }
    fn ready(&self) -> bool {
        let has = |cap| self.devices.iter().any(|d| d.has_capability(cap));
        self.paused.is_empty()
            && has(Cap::Keyboard)
            && has(Cap::Button)
            && has(Cap::Scroll)
            && (has(Cap::PointerAbsolute) || has(Cap::Pointer))
    }
    fn send<T: ei::Interface>(&self, f: impl FnOnce(T)) -> Result<()> {
        let (dev, api) = self
            .devices
            .iter()
            .find_map(|d| d.interface::<T>().map(|i| (d, i)))
            .context("KDE 未提供需要的輸入介面")?;
        f(api);
        let now = clock_gettime(ClockId::Monotonic);
        dev.device().frame(
            self.conn.serial(),
            now.tv_sec as u64 * 1_000_000 + now.tv_nsec as u64 / 1000,
        );
        self.conn.flush()?;
        Ok(())
    }
    fn inject(&mut self, input: Input) -> Result<()> {
        match input {
            Input::Key(k, down) => {
                use ei::keyboard::KeyState::*;
                self.send(|api: ei::Keyboard| {
                    api.key(k.into(), if down { Press } else { Released })
                })?;
            }
            Input::Button(b, down) => {
                use ei::button::ButtonState::*;
                self.send(|api: ei::Button| {
                    api.button(b.into(), if down { Press } else { Released })
                })?;
            }
            Input::Wheel(x, y) => self.send(|api: ei::Scroll| api.scroll_discrete(x, y))?,
            Input::Motion(..) => bail!("unexpected raw motion"),
        }
        self.held.note(input);
        Ok(())
    }
    fn place(&mut self, x: f32, y: f32, first: bool) -> Result<()> {
        if let Some(d) = self
            .devices
            .iter()
            .find(|d| d.has_capability(Cap::PointerAbsolute))
        {
            let (ox, oy) = d
                .regions()
                .first()
                .map_or((0., 0.), |r| (r.x as f32, r.y as f32));
            self.send(|api: ei::PointerAbsolute| api.motion_absolute(x + ox, y + oy))?;
        } else {
            // A relative-only seat has no API to query the pointer position.
            // Anchor on the edge *opposite* the shared edge so that even
            // the large initial motion cannot trigger our own barrier.
            if first {
                let dx = if self.anchor_x == 0. { -32768. } else { 32768. };
                self.send(|api: ei::Pointer| api.motion_relative(dx, -32768.))?;
                self.last = (self.anchor_x, 0.);
            }
            self.send(|api: ei::Pointer| api.motion_relative(x - self.last.0, y - self.last.1))?;
        }
        self.last = (x, y);
        Ok(())
    }
    fn reset(&mut self) -> Result<()> {
        let mut result = Ok(());
        for input in self.held.releases() {
            // EI releases the paused device's keys and buttons itself. Do
            // not write to a paused device. Release other active devices.
            let cap = if matches!(input, Input::Key(..)) {
                Cap::Keyboard
            } else {
                Cap::Button
            };
            if !self.devices.iter().any(|d| d.has_capability(cap)) {
                self.held.note(input);
                continue;
            }
            if let Err(err) = self.inject(input) {
                result = Err(err);
            }
        }
        result
    }
}
impl Drop for Output {
    fn drop(&mut self) {
        let _ = self.reset();
        for d in &self.devices {
            d.device().stop_emulating(self.conn.serial());
        }
        let _ = self.conn.flush();
    }
}

fn translate(ev: Ev) -> Option<Local> {
    Some(Local::Input(match ev {
        Ev::PointerMotion(m) => Input::Motion(m.dx, m.dy),
        Ev::Button(b) if (272..=276).contains(&b.button) => {
            Input::Button(b.button as u16, b.state == ei::button::ButtonState::Press)
        }
        Ev::KeyboardKey(k) if k.key == 87 && k.state == ei::keyboard::KeyState::Press => {
            return Some(Local::Reclaim);
        }
        Ev::KeyboardKey(k) if k.key == 88 && k.state == ei::keyboard::KeyState::Press => {
            return Some(Local::Quit);
        }
        Ev::KeyboardKey(k) if u16::try_from(k.key).is_ok_and(crate::scancodes::supported) => {
            Input::Key(k.key as u16, k.state == ei::keyboard::KeyState::Press)
        }
        Ev::ScrollDiscrete(s) => Input::Wheel(s.discrete_dx, s.discrete_dy),
        Ev::ScrollDelta(s) => Input::Wheel((s.dx * 8.).round() as i32, (s.dy * 8.).round() as i32),
        _ => return None,
    }))
}

const PORTAL_LIMIT: Duration = Duration::from_millis(900);
const START_LIMIT: Duration = Duration::from_millis(1200);

/// The portal signal and the EI data arrive on different sockets. A portal
/// activation alone is not proof that input actually reaches us.
#[derive(Default)]
struct CaptureGate {
    active: Option<(Option<u32>, f32)>,
    pointer_seq: Option<u32>,
    first_motion: Option<Input>,
    deadline: Option<Instant>,
    forwarding: bool,
}

impl CaptureGate {
    fn started(&mut self, now: Instant) {
        if !self.forwarding {
            self.deadline.get_or_insert(now + START_LIMIT);
        }
    }
    fn pointer_started(&mut self, seq: u32, now: Instant) {
        self.started(now);
        self.pointer_seq = Some(seq);
        self.first_motion = None;
    }
    fn pointer_stopped(&mut self) -> bool {
        self.first_motion = None;
        let Some(seq) = self.pointer_seq.take() else {
            return false;
        };
        self.deactivate(Some(seq))
    }
    fn activate(&mut self, id: Option<u32>, y: f32, now: Instant) {
        self.started(now);
        self.active = Some((id, y));
    }
    // A short swipe can finish before the D-Bus signal arrives. Keep only
    // one motion (never a key), and only replay it for the same activation.
    fn take_motion(&mut self) -> Option<Local> {
        let motion = self.first_motion.take()?;
        let (Some(id), _) = self.active? else {
            return None;
        };
        (Some(id) == self.pointer_seq).then_some(Local::Input(motion))
    }
    fn expired(&self, now: Instant) -> bool {
        self.deadline.is_some_and(|at| now >= at)
    }
    fn input(&mut self, event: Local) -> impl Iterator<Item = Local> {
        let mut first = None;
        let mut next = None;
        if event == Local::Reclaim {
            self.clear();
            next = Some(event);
        } else if let Some((_, y)) = self.active {
            if !self.forwarding {
                self.deadline = None;
                self.forwarding = true;
                first = Some(Local::Enter(y));
            }
            next = Some(event);
        } else if self.pointer_seq.is_some()
            && let Local::Input(motion @ Input::Motion(..)) = event
        {
            self.first_motion.get_or_insert(motion);
        }
        first.into_iter().chain(next)
    }
    fn deactivate(&mut self, id: Option<u32>) -> bool {
        if let Some((Some(current), _)) = self.active
            && id.is_some_and(|i| i != current)
        {
            return false;
        }
        if self.active.is_none()
            && let (Some(seq), Some(id)) = (self.pointer_seq, id)
            && seq != id
        {
            return false;
        }
        let was_sending = self.forwarding;
        self.clear();
        was_sending
    }
    fn clear(&mut self) -> Option<Option<u32>> {
        self.deadline = None;
        self.first_motion = None;
        self.pointer_seq = None;
        self.forwarding = false;
        self.active.take().map(|(id, _)| id)
    }
}

pub async fn run(edge: Edge, events: Sender<Local>, mut commands: Receiver<Command>) -> Result<()> {
    let mut power = power::Power::new().await?;
    ensure!(power.ready(), "請先解鎖 KDE 桌面");
    println!("請在 KDE 對話框允許鍵鼠擷取及遠端輸入。程式不要求螢幕影像。");
    let capture = ic::InputCapture::new().await?;
    let session = capture.create_session2(Default::default()).await?;
    let granted = capture
        .start(
            &session,
            None,
            ic::StartOptions::default().set_capabilities(CAPTURE),
        )
        .await?
        .response()?;
    ensure!(granted.capabilities().contains(CAPTURE), "尚未允許擷取鍵鼠");
    let mut zones_changed = capture.receive_zones_changed().await?;
    let mut activated = capture.receive_activated().await?;
    let mut deactivated = capture.receive_deactivated().await?;
    let mut disabled = capture.receive_disabled().await?;
    let mut cap_closed = session.receive_closed().await?;
    let zones = capture
        .zones(&session, Default::default())
        .await?
        .response()?;
    ensure!(
        zones.regions().len() == 1,
        "目前版本需要 Linux 端只啟用一台螢幕"
    );
    let zone = zones.regions()[0];
    let (w, h) = (zone.width(), zone.height());
    let (ox, oy) = (zone.x_offset(), zone.y_offset());
    // XDG defines the right barrier at x + width, with inclusive endpoints on Y.
    let bx = if edge == Edge::Left {
        ox
    } else {
        ox + w as i32
    };
    let barrier = ic::Barrier::new(ic::BarrierID::MIN, (bx, oy, bx, oy + h as i32 - 1));
    let result = capture
        .set_pointer_barriers(&session, &[barrier], zones.zone_set(), Default::default())
        .await?
        .response()?;
    ensure!(result.failed_barriers().is_empty(), "KWin 無法建立游標邊界");
    let fd = capture.connect_to_eis(&session, Default::default()).await?;
    let (cin, mut input) = ei::Context::new(UnixStream::from(fd))?
        .handshake_tokio(
            "Cross-Device Mouse and Keyboard capture",
            ContextType::Receiver,
        )
        .await?;

    let remote = rd::RemoteDesktop::new().await?;
    let sess = remote.create_session(Default::default()).await?;
    remote
        .select_devices(
            &sess,
            rd::SelectDevicesOptions::default().set_devices(EMULATE),
        )
        .await?
        .response()?;
    let selected = remote
        .start(&sess, None, Default::default())
        .await?
        .response()?;
    ensure!(selected.devices().contains(EMULATE), "尚未允許遠端鍵鼠");
    let mut out_closed = sess.receive_closed().await?;
    let fd = remote.connect_to_eis(&sess, Default::default()).await?;
    let (conn, mut output) = ei::Context::new(UnixStream::from(fd))?
        .handshake_tokio(
            "Cross-Device Mouse and Keyboard remote",
            ContextType::Sender,
        )
        .await?;
    let mut out = Output {
        conn,
        devices: Vec::new(),
        paused: Vec::new(),
        held: Held::default(),
        last: (0., 0.),
        anchor_x: edge.opposite().x(w as f32, 0.),
        seq: 0,
    };
    timeout(Duration::from_secs(8), async {
        let mut bound = false;
        while !bound || !out.ready() {
            tokio::select! {
                e=output.next()=>out.handle(e.context("EIS output closed")??)?,
                e=input.next()=>match e.context("EIS input closed")?? {
                    Ev::SeatAdded(e)=>{bind(&cin,&e.seat,false)?;bound=true;}
                    Ev::Disconnected(_)=>bail!("EIS input disconnected"),
                    _=>{}
                },
            }
        }
        Ok::<(), anyhow::Error>(())
    })
    .await
    .context("KWin 未在時限內提供所需的 EIS 裝置")??;

    events.try_send(Local::Ready(w, h))?;
    let mut gate = CaptureGate::default();
    let mut clock = interval(Duration::from_millis(80));
    clock.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
    let mut rearm = None;
    let mut armed = false;
    let mut available = true;
    let mut refresh_zones = false;
    let mut retry_zones = Instant::now();
    loop {
        tokio::select! {
            power_event=power.next()=>power_event?,
            zone_event=zones_changed.next()=>{
                zone_event.context("顯示器狀態服務已中斷")?;
                event("kde.zones_changed");
                refresh_zones=true;
                retry_zones=Instant::now()+Duration::from_millis(350);
            }
            _=disabled.next()=>{event("kde.capture_disabled");bail!("KDE 已停用鍵鼠擷取");}
            _=cap_closed.next()=>{event("kde.capture_revoked");bail!("KDE 已撤銷擷取授權");}
            _=out_closed.next()=>{event("kde.remote_revoked");bail!("KDE 已撤銷遠端控制授權");}
            _=clock.tick()=>{
                let now=Instant::now();
                if refresh_zones && power.ready() && now>=retry_zones {
                    let current=timeout(Duration::from_secs(2),capture.zones(&session,Default::default())).await??.response()?;
                    if current.regions().is_empty(){
                        retry_zones=Instant::now()+Duration::from_secs(1);
                    }else{
                        ensure!(matches!(current.regions(),[r] if (r.width(),r.height(),r.x_offset(),r.y_offset())==(w,h,ox,oy)),
                            "螢幕配置已變更，請用設定檔重新連線");
                        let b=ic::Barrier::new(ic::BarrierID::MIN,(bx,oy,bx,oy+h as i32-1));
                        let barriers=[b];
                        let applied=timeout(Duration::from_secs(2),capture.set_pointer_barriers(&session,&barriers,current.zone_set(),Default::default())).await??.response()?;
                        ensure!(applied.failed_barriers().is_empty(),"KWin 無法重新建立游標邊界");
                        refresh_zones=false;
                        event("kde.zones_restored");
                    }
                }
                if gate.expired(now) {
                    event("kde.capture_start_timeout");
                    eprintln!("未收到完整的 KDE 擷取事件，收回本機控制。");
                    gate.clear();
                    events.try_send(Local::Reclaim)?;
                }
                if available && rearm.is_some_and(|at|now>=at) {
                    timeout(PORTAL_LIMIT,capture.enable(&session,Default::default())).await??;
                    rearm=None;
                    armed=true;
                }
            }
            a=activated.next()=>{
                let a=a.context("activation stream closed")?;
                if armed {
                    let y=a.cursor_position().map_or(0.5,|(_,y)|((y-oy as f32)/(h-1) as f32).clamp(0.,1.));
                    gate.activate(a.activation_id(),y,Instant::now());
                    if let Some(motion)=gate.take_motion() {
                        for msg in gate.input(motion) {events.try_send(msg)?;}
                    }
                }
            }
            d=deactivated.next()=>{
                let d=d.context("deactivation stream closed")?;
                if gate.deactivate(d.activation_id()) {
                    events.try_send(Local::Cancel)?;
                }
            }
            e=input.next()=>match e.context("EIS input closed")?? {
                Ev::SeatAdded(e)=>bind(&cin,&e.seat,false)?,
                Ev::Disconnected(_)|Ev::SeatRemoved(_)=>{event("kde.capture_disconnected");bail!("鍵鼠擷取已中斷");},
                Ev::DeviceStartEmulating(s) if armed && s.device.has_capability(Cap::Pointer)=>{
                    gate.pointer_started(s.sequence,Instant::now());
                }
                Ev::DeviceStopEmulating(s) if s.device.has_capability(Cap::Pointer)=>{
                    if gate.pointer_stopped() {events.try_send(Local::Cancel)?;}
                }
                ev if armed=>if let Some(v)=translate(ev) {
                    if v==Local::Quit {break;}
                    for msg in gate.input(v) {
                        events.try_send(msg).map_err(|_|anyhow::anyhow!("傳送佇列已滿或關閉"))?;
                    }
                },
                _=>{}
            },
            e=output.next()=>out.handle(e.context("EIS output closed")??)?,
            c=commands.recv()=>match c {
                None|Some(Command::Stop)=>break,
                Some(Command::Suspend)=>{
                    gate.clear();
                    rearm=None;
                    if armed {
                        timeout(PORTAL_LIMIT,capture.disable(&session,Default::default())).await??;
                        armed=false;
                    }
                    out.reset()?;
                }
                Some(Command::Arm)=>{
                    if available && !armed {
                        rearm=None;
                        timeout(PORTAL_LIMIT,capture.enable(&session,Default::default())).await??;
                        armed=true;
                    }
                }
                Some(_) if !available=>{},
                Some(Command::Release(y))=>{
                    if let Some(id)=gate.clear() {
                        let x=ox as f64 + edge.x(w as f32, 12.) as f64;
                        let y=oy as f64+y as f64*(h-1) as f64;
                        let options=ic::ReleaseOptions::default().set_activation_id(id).set_cursor_position((x,y));
                        timeout(PORTAL_LIMIT,capture.release(&session,options)).await??;
                    }
                }
                Some(Command::Recenter)=>{
                    // Disable is unconditional, even if the compositor never
                    // delivered an activation ID. Re-arm away from the edge.
                    if armed {
                        timeout(PORTAL_LIMIT,capture.disable(&session,Default::default())).await??;
                        armed=false;
                    }
                    gate.clear();
                    out.reset()?;
                    out.place(w as f32/2.,h as f32/2.,true)?;
                    rearm=Some(Instant::now()+Duration::from_millis(500));
                }
                // Keep the local input barrier armed while receiving. Only
                // the user's physical touchpad should be able to cross it.
                Some(Command::Place{x,y,first})=>out.place(x,y,first)?,
                Some(Command::Inject(input))=>out.inject(input)?,
                Some(Command::Reset)=>out.reset()?,
            }
        }
        let usable = power.ready() && out.ready() && !refresh_zones;
        if usable != available {
            available = usable;
            event(if usable {
                "desktop.available"
            } else {
                "desktop.paused"
            });
            if !available {
                gate.clear();
                rearm = None;
                if armed {
                    timeout(PORTAL_LIMIT, capture.disable(&session, Default::default())).await??;
                    armed = false;
                }
                out.reset()?;
            }
            events.try_send(Local::Available(available))?;
        }
    }
    drop(out);
    let _ = session.close().await;
    let _ = sess.close().await;
    Ok(())
}

#[cfg(test)]
#[path = "linux/eis_tests.rs"]
mod eis_tests;
