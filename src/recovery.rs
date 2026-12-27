//! Input is leased only while both peers confirm recent two-way traffic.
//! A suspend invalidates all earlier input in BOTH directions. Pulse and
//! input messages share one ordered stream, so an echoed epoch forms a fence.
use crate::{
    diagnostics::event,
    link::{self, Channel, Link},
    profile::{Profile, Store},
    router::{Action, Command, Edge, Local, Packet, Router},
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    collections::VecDeque,
    time::{Duration, SystemTime},
};
use tokio::{
    sync::mpsc,
    time::{Instant, interval, timeout},
};

const BEAT: Duration = Duration::from_millis(300);
const RELEASE: Duration = Duration::from_secs(2);
const LOST: Duration = Duration::from_secs(10);

#[derive(Debug)]
pub struct Lost;
impl std::fmt::Display for Lost {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "對端逾時，10 秒未確認雙向心跳")
    }
}
impl std::error::Error for Lost {}

#[derive(Debug)]
struct Health {
    paused: bool,
    local_up: bool,
    peer_up: bool,
    epoch: u64,
    remote_epoch: u64,
    last_seen: u64,
    next: u64,
    pending: VecDeque<(u64, Instant)>,
    confirmed: Instant,
    wall: SystemTime,
    stalled: bool,
}
impl Health {
    fn new(local_up: bool, peer_up: bool) -> Self {
        Self {
            paused: !local_up || !peer_up,
            local_up,
            peer_up,
            epoch: 0,
            remote_epoch: 0,
            last_seen: 0,
            next: 0,
            pending: VecDeque::new(),
            confirmed: Instant::now(),
            wall: SystemTime::now(),
            stalled: false,
        }
    }
    fn pulse(&mut self, now: Instant) -> Packet {
        self.next += 1;
        self.pending.push_back((self.next, now));
        if self.pending.len() > 64 {
            self.pending.pop_front();
        }
        Packet::Pulse {
            serial: self.next,
            echo: self.last_seen,
            epoch: self.epoch,
            seen: self.remote_epoch,
            available: self.local_up,
        }
    }
    fn freeze(&mut self) {
        self.paused = true;
        self.epoch += 1;
    }
    fn check(&mut self, now: Instant, wall: SystemTime) -> Result<()> {
        let gap = wall.duration_since(self.wall).unwrap_or_default();
        self.wall = wall;
        let age = now.duration_since(self.confirmed);
        if age >= LOST {
            return Err(Lost.into());
        }
        // CLOCK_MONOTONIC can exclude time spent asleep.
        if (age >= RELEASE || gap >= RELEASE) && !self.stalled {
            self.stalled = true;
            self.freeze();
            event(if gap >= RELEASE {
                "power.clock_gap"
            } else {
                "network.heartbeat_late"
            });
        }
        Ok(())
    }
    fn set_ready(&mut self, up: bool) {
        if up != self.local_up {
            self.local_up = up;
            self.freeze();
        }
    }
    fn observe(&mut self, msg: Packet, now: Instant) -> Result<()> {
        let Packet::Pulse {
            serial,
            echo,
            epoch,
            seen,
            available,
        } = msg
        else {
            bail!("expected pulse")
        };
        ensure!(
            serial > self.last_seen
                && echo <= self.next
                && seen <= self.epoch
                && epoch >= self.remote_epoch,
            "invalid heartbeat"
        );
        self.last_seen = serial;
        let changed = epoch != self.remote_epoch || self.peer_up != available;
        self.remote_epoch = epoch;
        self.peer_up = available;
        if changed && !self.paused {
            event(if available {
                "peer.reset"
            } else {
                "peer.desktop_paused"
            });
            self.freeze();
        }
        while let Some(&(id, sent)) = self.pending.front() {
            if id > echo {
                break;
            }
            self.pending.pop_front();
            if id == echo {
                // Count from when the pulse was sent, not when a buffered
                // reply finally reached us after a network outage.
                self.confirmed = sent;
                if now.duration_since(sent) < RELEASE {
                    self.stalled = false;
                    if self.paused && self.local_up && available && seen == self.epoch {
                        self.paused = false;
                    }
                }
            }
        }
        Ok(())
    }
}

pub struct Session {
    gain: f32,
    events: mpsc::Receiver<Local>,
    commands: mpsc::Sender<Command>,
    size: Option<(u32, u32)>,
    available: bool,
    armed: bool,
}
impl Session {
    pub fn new(gain: f32, events: mpsc::Receiver<Local>, commands: mpsc::Sender<Command>) -> Self {
        Self {
            gain,
            events,
            commands,
            size: None,
            available: true,
            armed: false,
        }
    }
    fn command(&self, cmd: Command) -> Result<()> {
        self.commands
            .try_send(cmd)
            .map_err(|_| anyhow::anyhow!("輸入後端無回應"))
    }
    pub fn suspend(&mut self) -> Result<()> {
        if self.armed {
            self.command(Command::Suspend)?;
            self.armed = false;
            event("input.released");
            println!("共享暫停，已交還本機控制。");
        }
        Ok(())
    }
    fn arm(&mut self) -> Result<()> {
        if !self.armed {
            self.command(Command::Arm)?;
            self.armed = true;
            event("input.ready");
        }
        Ok(())
    }
    fn discard_stale(&mut self) -> Result<()> {
        // While offline only desktop readiness changes are relevant.
        while let Ok(v) = self.events.try_recv() {
            match v {
                Local::Available(up) => self.available = up,
                Local::Quit => bail!("本機已停止共享"),
                _ => {}
            }
        }
        Ok(())
    }
    pub async fn drive(&mut self, ch: &mut Channel) -> Result<()> {
        let (w, h) = match self.size {
            Some(size) => {
                self.discard_stale()?;
                size
            }
            None => {
                let Local::Ready(w, h) = self.events.recv().await.context("本機輸入介面未啟動")?
                else {
                    bail!("後端未就緒")
                };
                self.size = Some((w, h));
                (w, h)
            }
        };
        let mut router = Router::new(ch.edge, ch.host, self.gain, w, h)?;
        let initial = self.available;
        let peer = timeout(Duration::from_secs(120), async {
            link::write_frame(&mut ch.tx, Packet::DesktopReady(initial)).await?;
            let Packet::DesktopReady(up) = link::read(&mut ch.rx).await? else {
                bail!("對端未就緒")
            };
            Ok::<_, anyhow::Error>(up)
        })
        .await
        .context("等待對端桌面逾時")??;
        self.discard_stale()?;
        let mut health = Health::new(initial, peer);
        health.set_ready(self.available);
        if !health.paused {
            self.arm()?;
        }
        event("session.connected");
        println!(
            "連線已建立，對端位於{}。發送端按 F11 收回本機，F12 結束共享。本機終端 Ctrl+C 也可停止。",
            if ch.edge == Edge::Left {
                "左側"
            } else {
                "右側"
            }
        );
        let mut beat = interval(BEAT);
        beat.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Skip);
        // Never cancel a partial frame. A blocked writer must not block the
        // local release timer, the receiver, or the emergency shortcut.
        let (tx, mut outgoing) = mpsc::channel::<Packet>(4096);
        let writer = async {
            while let Some(p) = outgoing.recv().await {
                link::write_frame(&mut ch.tx, p).await?;
            }
            Ok::<(), anyhow::Error>(())
        };
        tokio::pin!(writer);
        let mut incoming = Box::pin(link::read(&mut ch.rx));
        enum Wake {
            Tick,
            Network(Packet),
            Desktop(Local),
        }
        loop {
            let wake = tokio::select! {
                result=&mut writer=>return result,
                _=beat.tick()=>Wake::Tick,
                packet=&mut incoming=>{
                    let msg=packet?;
                    drop(incoming);
                    incoming=Box::pin(link::read(&mut ch.rx));
                    Wake::Network(msg)
                }
                event=self.events.recv()=>Wake::Desktop(event.context("輸入介面已結束")?),
            };
            let now = Instant::now();
            let previous = (health.epoch, health.remote_epoch, health.paused);
            if let Err(e) = health.check(now, SystemTime::now()) {
                self.suspend()?;
                event("network.timeout_10s");
                return Err(e);
            }
            let actions = match wake {
                Wake::Tick => vec![],
                Wake::Network(p @ Packet::Pulse { .. }) => {
                    health.observe(p, now)?;
                    vec![]
                }
                Wake::Desktop(Local::Available(up)) => {
                    self.available = up;
                    health.set_ready(up);
                    vec![]
                }
                Wake::Desktop(Local::Quit) => return Ok(()),
                _ if health.paused || !self.armed => vec![],
                Wake::Desktop(v) => router.local(v)?,
                Wake::Network(p) => router.remote(p)?,
            };
            if health.paused && self.armed {
                self.suspend()?;
                router = Router::new(ch.edge, ch.host, self.gain, w, h)?;
            } else if !health.paused && !self.armed {
                self.discard_stale()?;
                health.set_ready(self.available);
                if !health.paused {
                    self.arm()?;
                    event("session.resumed");
                    println!("雙向心跳與桌面已恢復，從本機重新跨界即可。");
                }
            }
            if matches!(wake, Wake::Tick)
                || previous != (health.epoch, health.remote_epoch, health.paused)
            {
                tx.try_send(health.pulse(now))
                    .map_err(|_| anyhow::anyhow!("傳送佇列已滿"))?;
            }
            for action in actions {
                match action {
                    Action::Send(p) => {
                        if matches!(p, Packet::Enter(_)) {
                            println!("正在控制對端。按 F11 收回本機。");
                        }
                        tx.try_send(p)
                            .map_err(|_| anyhow::anyhow!("傳送佇列已滿"))?;
                    }
                    Action::Desktop(c) => {
                        match c {
                            Command::Recenter => println!("已切回本機，保留連線。"),
                            Command::Release(_) => println!("已返回本機。"),
                            Command::Reset => println!("已停止接收對端輸入。"),
                            Command::Place { first: true, .. } => println!("接收對端控制。"),
                            _ => {}
                        }
                        self.command(c)?;
                    }
                }
            }
        }
    }
}

fn interrupted(reason: &quinn::ConnectionError) -> bool {
    use quinn::ConnectionError::*;
    match reason {
        TimedOut | Reset => true,
        ApplicationClosed(c) => c.error_code == link::RETRY_CODE.into(),
        _ => false,
    }
}
fn transient(err: &anyhow::Error) -> bool {
    use std::io::ErrorKind::*;
    if let Some(reason) = err.downcast_ref::<quinn::ConnectionError>() {
        return interrupted(reason);
    }
    if let Some(e) = err.downcast_ref::<std::io::Error>() {
        return matches!(
            e.kind(),
            ConnectionRefused
                | ConnectionReset
                | ConnectionAborted
                | NetworkDown
                | NetworkUnreachable
                | HostUnreachable
                | NotConnected
                | AddrNotAvailable
                | AddrInUse
                | TimedOut
                | BrokenPipe
                | UnexpectedEof
        );
    }
    err.is::<tokio::time::error::Elapsed>() || err.is::<Lost>()
}

async fn reconnect(store: &Store, p: &Profile) -> Result<(Link, Channel)> {
    let mut delay = 1;
    loop {
        store.verify_current(p)?;
        event("reconnect.waiting");
        println!("等待已信任的設定檔恢復連線，按 Ctrl+C 停止。");
        tokio::time::sleep(Duration::from_secs(delay)).await;
        let attempt = async {
            let link = Link::resume(p).await?;
            store.verify_current(p)?;
            let channel = link.confirm(p.edge(), false).await?;
            store.verify_current(p)?;
            Ok::<_, anyhow::Error>((link, channel))
        };
        tokio::pin!(attempt);
        let mut validate = interval(Duration::from_secs(2));
        let result = loop {
            tokio::select! {
                result=&mut attempt=>break result,
                _=validate.tick()=>store.verify_current(p)?,
            }
        };
        match result {
            Ok(pair) => {
                event("reconnect.authenticated");
                return Ok(pair);
            }
            Err(e) if transient(&e) => {
                event("reconnect.transport_unavailable");
                delay = (delay * 2).min(15);
            }
            Err(e) => {
                event("reconnect.rejected");
                return Err(e).context("自動重連已停止，請檢查兩端版本與配對身分");
            }
        }
    }
}

impl Session {
    /// The desktop actor stays alive for the duration of this explicitly
    /// started share. Only the QUIC session is replaced after a hard outage.
    pub async fn supervise(
        &mut self,
        current: &mut Option<Link>,
        mut channel: Channel,
        trusted: Option<(&Store, &Profile)>,
    ) -> Result<()> {
        loop {
            let active = current.as_ref().context("missing connection")?;
            let result = tokio::select! {
                result=self.drive(&mut channel)=>result,
                reason=active.closed()=>Err(reason.into()),
            };
            let Err(err) = result else { return Ok(()) };
            self.suspend()?;
            let reason = active.close_reason();
            if let Some(quinn::ConnectionError::ApplicationClosed(ref close)) = reason
                && close.error_code == 0u32.into()
            {
                event("session.peer_stopped");
                println!("對端已結束共享。");
                return Ok(());
            }
            let retry = reason
                .as_ref()
                .map(interrupted)
                .unwrap_or_else(|| transient(&err));
            if !retry {
                event("session.protocol_or_backend_error");
                return Err(err);
            }
            event(match reason {
                Some(quinn::ConnectionError::ApplicationClosed(_)) => "peer.requested_reconnect",
                Some(quinn::ConnectionError::TimedOut) => "network.quic_timeout",
                Some(quinn::ConnectionError::Reset) => "network.quic_reset",
                _ => "network.interrupted",
            });
            let Some((store, profile)) = trusted else {
                event("session.single_use_ended");
                return Err(err);
            };
            active.request_retry();
            active.shutdown().await;
            drop(channel);
            drop(current.take());
            let (new_link, new_channel) = reconnect(store, profile)
                .await
                .inspect_err(|_| event("reconnect.stopped"))?;
            *current = Some(new_link);
            channel = new_channel;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn wake_requires_fresh_round_trip_even_when_monotonic_clock_did_not_advance() {
        let mut a = Health::new(true, true);
        let mut b = Health::new(true, true);
        let start = Instant::now();
        b.observe(a.pulse(start), start).unwrap();
        let stale = b.pulse(start);
        a.check(start, a.wall + Duration::from_secs(60)).unwrap();
        assert!(a.paused);
        a.observe(stale, start).unwrap();
        assert!(a.paused);
        b.observe(a.pulse(start), start).unwrap();
        assert!(b.paused);
        a.observe(b.pulse(start), start).unwrap();
        b.observe(a.pulse(start), start).unwrap();
        assert!(!a.paused && !b.paused);
    }
    #[test]
    fn idle_desktops_are_healthy_with_two_way_pulses() {
        let mut a = Health::new(true, true);
        let mut b = Health::new(true, true);
        let start = Instant::now();
        let wall = SystemTime::now();
        for n in 0..3000 {
            let now = start + BEAT * n;
            a.check(now, wall + BEAT * n).unwrap();
            b.check(now, wall + BEAT * n).unwrap();
            a.observe(b.pulse(now), now).unwrap();
            b.observe(a.pulse(now), now).unwrap();
            assert!(!a.paused && !b.paused);
        }
    }
    #[test]
    fn one_way_traffic_does_not_keep_permission_to_forward() {
        let mut a = Health::new(true, true);
        let mut b = Health::new(true, true);
        let start = a.confirmed;
        let wall = a.wall;
        for n in 1..=33 {
            let now = start + BEAT * n;
            a.check(now, wall + BEAT * n).unwrap();
            a.observe(b.pulse(now), now).unwrap();
            assert_eq!(a.paused, n >= 7);
        }
        assert!(a.check(start + LOST, wall + LOST).unwrap_err().is::<Lost>());
    }
}
