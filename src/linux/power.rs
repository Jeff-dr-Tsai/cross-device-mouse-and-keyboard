//! Observe the current KDE session and logind without inhibiting idle or sleep.
use crate::diagnostics::event;
use anyhow::{Context, Result};
use ashpd::zbus::{Connection, Proxy, proxy::SignalStream};
use futures_util::StreamExt;
use tokio::time::{Duration, timeout};

pub struct Power {
    screen: Proxy<'static>,
    lock_events: SignalStream<'static>,
    sleep_events: Option<SignalStream<'static>>,
    locked: bool,
    sleeping: bool,
}
async fn sleep_signals() -> Result<SignalStream<'static>> {
    let p = Proxy::new_owned(
        Connection::system().await?,
        "org.freedesktop.login1",
        "/org/freedesktop/login1",
        "org.freedesktop.login1.Manager",
    )
    .await?;
    Ok(p.receive_signal("PrepareForSleep").await?)
}
impl Power {
    pub async fn new() -> Result<Self> {
        let screen = Proxy::new_owned(
            Connection::session().await?,
            "org.freedesktop.ScreenSaver",
            "/ScreenSaver",
            "org.freedesktop.ScreenSaver",
        )
        .await?;
        let lock_events = screen.receive_signal("ActiveChanged").await?;
        let locked = screen.call("GetActive", &()).await?;
        let sleep_events = timeout(Duration::from_secs(2), sleep_signals())
            .await
            .ok()
            .and_then(Result::ok);
        if sleep_events.is_none() {
            event("power.sleep_monitor_unavailable");
        }
        Ok(Self {
            screen,
            lock_events,
            sleep_events,
            locked,
            sleeping: false,
        })
    }
    pub fn ready(&self) -> bool {
        !self.locked && !self.sleeping
    }
    pub fn monitors_sleep(&self) -> bool {
        self.sleep_events.is_some()
    }
    pub async fn next(&mut self) -> Result<()> {
        tokio::select! {
            msg=self.lock_events.next()=>{
                self.locked=msg.context("KDE 鎖定狀態服務已中斷")?.body().deserialize::<bool>()?;
                event(if self.locked {"power.locked"}else{"power.unlocked"});
            }
            msg=async {match &mut self.sleep_events{
                Some(stream)=>stream.next().await,
                None=>std::future::pending().await,
            }}=>{
                self.sleeping=msg.context("睡眠狀態服務已中斷")?.body().deserialize::<bool>()?;
                event(if self.sleeping {"power.sleep"}else{"power.wake"});
                if !self.sleeping {
                    self.locked=timeout(Duration::from_secs(2),self.screen.call("GetActive",&())).await??;
                }
            }
        }
        Ok(())
    }
}
