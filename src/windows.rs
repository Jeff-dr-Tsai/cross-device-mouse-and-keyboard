//! Hooks live only on the foreground sharing process's message-pump thread.
//! Install the keyboard hook only while forwarding to the confirmed peer.
use crate::{
    router::{Command, Edge, Held, Input, Local},
    scancodes,
};
use anyhow::{Context, Result, bail, ensure};
use std::{
    cell::RefCell,
    io,
    mem::size_of,
    ptr::{null, null_mut},
};
use tokio::sync::mpsc::{Receiver, Sender, error::TryRecvError};
use windows_sys::Win32::{
    Foundation::*,
    System::LibraryLoader::GetModuleHandleW,
    UI::{HiDpi::*, Input::KeyboardAndMouse::*, WindowsAndMessaging::*},
};

fn size() -> Result<(i32, i32)> {
    // SAFETY: process-local system metrics queries have no pointer arguments.
    unsafe {
        let _ = SetProcessDpiAwarenessContext(DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE_V2);
        ensure!(
            GetSystemMetrics(SM_CMONITORS) == 1,
            "目前版本需要 Windows 只啟用一台螢幕"
        );
        Ok((GetSystemMetrics(SM_CXSCREEN), GetSystemMetrics(SM_CYSCREEN)))
    }
}
pub async fn doctor() -> Result<()> {
    let (w, h) = size()?;
    println!("Windows desktop {w} × {h}");
    Ok(())
}
fn move_to(x: i32, y: i32) -> Result<()> {
    if unsafe { SetCursorPos(x, y) } == 0 {
        return Err(io::Error::last_os_error().into());
    }
    Ok(())
}
fn emit(event: INPUT) -> Result<()> {
    // SAFETY: one initialized INPUT of the size expected by user32.
    ensure!(
        unsafe { SendInput(1, &event, size_of::<INPUT>() as i32) } == 1,
        "Windows 拒絕模擬輸入，請檢查目標視窗權限"
    );
    Ok(())
}
fn mouse(flags: u32, data: i32) -> Result<()> {
    emit(INPUT {
        r#type: INPUT_MOUSE,
        Anonymous: INPUT_0 {
            mi: MOUSEINPUT {
                dwFlags: flags,
                mouseData: data as u32,
                ..Default::default()
            },
        },
    })
}
fn inject(input: Input) -> Result<()> {
    match input {
        Input::Key(k, down) => {
            let Some((scan, ext)) = scancodes::to_windows(k) else {
                return Ok(());
            };
            let mut flags = KEYEVENTF_SCANCODE;
            if ext {
                flags |= KEYEVENTF_EXTENDEDKEY;
            }
            if !down {
                flags |= KEYEVENTF_KEYUP;
            }
            emit(INPUT {
                r#type: INPUT_KEYBOARD,
                Anonymous: INPUT_0 {
                    ki: KEYBDINPUT {
                        wScan: scan,
                        dwFlags: flags,
                        ..Default::default()
                    },
                },
            })?;
        }
        Input::Button(b, down) => {
            let (press, release, data) = match b {
                272 => (MOUSEEVENTF_LEFTDOWN, MOUSEEVENTF_LEFTUP, 0),
                273 => (MOUSEEVENTF_RIGHTDOWN, MOUSEEVENTF_RIGHTUP, 0),
                274 => (MOUSEEVENTF_MIDDLEDOWN, MOUSEEVENTF_MIDDLEUP, 0),
                275 | 276 => (MOUSEEVENTF_XDOWN, MOUSEEVENTF_XUP, i32::from(b - 274)),
                _ => bail!("unknown mouse button"),
            };
            mouse(if down { press } else { release }, data)?;
        }
        Input::Wheel(x, y) => {
            if x != 0 {
                mouse(MOUSEEVENTF_HWHEEL, x)?;
            }
            if y != 0 {
                mouse(MOUSEEVENTF_WHEEL, -y)?;
            }
        }
        Input::Motion(..) => bail!("unexpected relative motion"),
    }
    Ok(())
}

struct Hook(HHOOK);
impl Hook {
    fn new(kind: i32, callback: HOOKPROC) -> Result<Self> {
        // SAFETY: the process module and static callback outlive this hook.
        let h = unsafe { SetWindowsHookExW(kind, callback, GetModuleHandleW(null()), 0) };
        if h.is_null() {
            return Err(io::Error::last_os_error().into());
        }
        Ok(Self(h))
    }
}
impl Drop for Hook {
    fn drop(&mut self) {
        unsafe {
            UnhookWindowsHookEx(self.0);
        }
    }
}

struct Desktop {
    edge: Edge,
    w: i32,
    h: i32,
    keyboard: Option<Hook>,
    armed: bool,
    quit: bool,
    held: Held,
    tx: Sender<Local>,
}
thread_local! {static STATE: RefCell<Option<Desktop>>=const {RefCell::new(None)};}
impl Desktop {
    fn send(&mut self, event: Local) {
        if self.tx.try_send(event).is_err() {
            self.quit = true;
        }
    }
    fn on_mouse(&mut self, msg: u32, m: &MSLLHOOKSTRUCT) -> bool {
        if !self.armed || self.quit || m.flags & LLMHF_INJECTED != 0 {
            return false;
        }
        let p = m.pt;
        if self.keyboard.is_none() {
            if msg != WM_MOUSEMOVE {
                return false;
            }
            let edge = match self.edge {
                Edge::Left => p.x <= 0,
                Edge::Right => p.x >= self.w - 1,
            };
            if !edge {
                return false;
            }
            // A pressed local modifier or drag must finish locally.
            if [
                VK_LBUTTON,
                VK_RBUTTON,
                VK_MBUTTON,
                VK_XBUTTON1,
                VK_XBUTTON2,
                VK_SHIFT,
                VK_MENU,
                VK_CONTROL,
                VK_LWIN,
                VK_RWIN,
            ]
            .iter()
            .any(|&v| unsafe { GetAsyncKeyState(v.into()) } < 0)
            {
                return false;
            }
            match Hook::new(WH_KEYBOARD_LL, Some(key_proc)) {
                Ok(h) => self.keyboard = Some(h),
                Err(_) => {
                    self.quit = true;
                    return false;
                }
            }
            if move_to(self.w / 2, self.h / 2).is_err() {
                self.quit = true;
                return false;
            }
            self.send(Local::Enter(
                (p.y as f32 / (self.h - 1) as f32).clamp(0., 1.),
            ));
            return true;
        }
        let data = (m.mouseData >> 16) as i16 as i32;
        let input = match msg {
            WM_MOUSEMOVE => {
                // Suppression leaves the OS pointer at the anchor. Read its
                // actual position in case another local app moved the pointer.
                let mut anchor = POINT::default();
                if unsafe { GetCursorPos(&mut anchor) } == 0 {
                    self.quit = true;
                    return false;
                }
                let (dx, dy) = (p.x - anchor.x, p.y - anchor.y);
                if dx == 0 && dy == 0 {
                    return true;
                }
                Input::Motion(dx as f32, dy as f32)
            }
            WM_LBUTTONDOWN | WM_LBUTTONUP => Input::Button(272, msg == WM_LBUTTONDOWN),
            WM_RBUTTONDOWN | WM_RBUTTONUP => Input::Button(273, msg == WM_RBUTTONDOWN),
            WM_MBUTTONDOWN | WM_MBUTTONUP => Input::Button(274, msg == WM_MBUTTONDOWN),
            WM_XBUTTONDOWN | WM_XBUTTONUP => {
                Input::Button(if data == 1 { 275 } else { 276 }, msg == WM_XBUTTONDOWN)
            }
            WM_MOUSEWHEEL => Input::Wheel(0, -data),
            WM_MOUSEHWHEEL => Input::Wheel(data, 0),
            _ => return false,
        };
        self.send(Local::Input(input));
        true
    }
    fn on_key(&mut self, k: &KBDLLHOOKSTRUCT) -> bool {
        if self.keyboard.is_none() || self.quit || k.flags & LLKHF_INJECTED != 0 {
            return false;
        }
        if k.vkCode == VK_F11 as u32 || k.scanCode == 87 {
            if k.flags & LLKHF_UP == 0 {
                self.send(Local::Reclaim);
            }
            return true;
        }
        if k.vkCode == VK_F12 as u32 || k.scanCode == 88 {
            self.quit = true;
            return true;
        }
        if let Some(code) = scancodes::to_linux(k.scanCode as u16, k.flags & LLKHF_EXTENDED != 0)
            && scancodes::supported(code)
        {
            self.send(Local::Input(Input::Key(code, k.flags & LLKHF_UP == 0)));
        }
        true
    }
    fn release_all(&mut self) -> Result<()> {
        let mut result = Ok(());
        for up in self.held.releases() {
            match inject(up) {
                Ok(()) => self.held.note(up),
                Err(e) => result = Err(e),
            }
        }
        result
    }
    fn command(&mut self, cmd: Command) -> Result<()> {
        match cmd {
            Command::Arm => self.armed = true,
            Command::Suspend => {
                self.armed = false;
                self.keyboard = None;
                self.release_all()?;
            }
            Command::Stop => self.quit = true,
            _ if !self.armed => {}
            Command::Release(y) => {
                self.keyboard = None;
                move_to(
                    self.edge.x(self.w as f32, 8.) as i32,
                    (y * (self.h - 1) as f32).round() as i32,
                )?;
            }
            Command::Place { x, y, .. } => {
                // These coordinates have a guard band at the shared edge.
                // Non-injected touchpad motion remains eligible for takeover.
                move_to(x.round() as i32, y.round() as i32)?;
            }
            Command::Inject(i) => {
                inject(i)?;
                self.held.note(i);
            }
            Command::Reset => self.release_all()?,
            Command::Recenter => {
                self.keyboard = None;
                self.release_all()?;
                move_to(self.w / 2, self.h / 2)?;
            }
        }
        Ok(())
    }
}
impl Drop for Desktop {
    fn drop(&mut self) {
        self.keyboard = None;
        let _ = self.release_all();
    }
}

// SAFETY: Win32 guarantees callbacks on the installing thread. The pointer is
// valid for the callback when code is HC_ACTION. Reentrant events pass through.
unsafe extern "system" fn mouse_proc(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == 0
        && STATE.with(|s| {
            s.try_borrow_mut().is_ok_and(|mut s| {
                s.as_mut().is_some_and(|d| {
                    d.on_mouse(w as u32, unsafe { &*(l as *const MSLLHOOKSTRUCT) })
                })
            })
        })
    {
        return 1;
    }
    unsafe { CallNextHookEx(null_mut(), code, w, l) }
}
unsafe extern "system" fn key_proc(code: i32, w: WPARAM, l: LPARAM) -> LRESULT {
    if code == 0
        && STATE.with(|s| {
            s.try_borrow_mut().is_ok_and(|mut s| {
                s.as_mut()
                    .is_some_and(|d| d.on_key(unsafe { &*(l as *const KBDLLHOOKSTRUCT) }))
            })
        })
    {
        return 1;
    }
    unsafe { CallNextHookEx(null_mut(), code, w, l) }
}
fn pump(mut commands: Receiver<Command>) -> Result<()> {
    let _mouse = Hook::new(WH_MOUSE_LL, Some(mouse_proc))?;
    let mut msg = MSG::default();
    loop {
        // SAFETY: the message storage is live and no wait handles are passed.
        unsafe {
            MsgWaitForMultipleObjectsEx(0, null(), 2, QS_ALLINPUT, MWMO_INPUTAVAILABLE);
            while PeekMessageW(&mut msg, null_mut(), 0, 0, PM_REMOVE) != 0 {
                if msg.message == WM_QUIT {
                    return Ok(());
                }
                TranslateMessage(&msg);
                DispatchMessageW(&msg);
            }
        }
        let quit = STATE.with(|s| -> Result<bool> {
            let mut state = s.borrow_mut();
            let d = state.as_mut().context("missing shared desktop")?;
            for _ in 0..64 {
                if d.quit {
                    break;
                }
                match commands.try_recv() {
                    Ok(cmd) => d.command(cmd)?,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return Ok(true),
                }
            }
            Ok(d.quit)
        })?;
        if quit {
            return Ok(());
        }
    }
}
pub async fn run(edge: Edge, tx: Sender<Local>, mut commands: Receiver<Command>) -> Result<()> {
    let (w, h) = size()?;
    tx.try_send(Local::Ready(w as u32, h as u32))?;
    ensure!(commands.recv().await == Some(Command::Arm), "沒有啟用連線");
    tokio::task::spawn_blocking(move || {
        STATE.with(|s| {
            s.replace(Some(Desktop {
                edge,
                w,
                h,
                keyboard: None,
                armed: true,
                quit: false,
                held: Held::default(),
                tx,
            }))
        });
        let result = pump(commands);
        STATE.with(|s| s.take());
        result
    })
    .await?
}
