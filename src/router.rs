//! The same state machine runs on both machines. Only locally captured physical
//! input may go on the wire. Received events terminate in the injection path.
use anyhow::{Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq, Eq, clap::ValueEnum)]
#[serde(rename_all = "lowercase")]
pub enum Edge {
    Left,
    Right,
}

impl Edge {
    pub fn opposite(self) -> Self {
        if self == Self::Left {
            Self::Right
        } else {
            Self::Left
        }
    }
    /// Leave a small gap at the shared edge. A simulated placement must
    /// never trigger a new local crossing on either desktop.
    pub fn injected_x(self, width: f32, x: f32) -> f32 {
        match self {
            Self::Left => x.max(2.),
            Self::Right => x.min(width - 3.),
        }
    }
    pub fn x(self, width: f32, inset: f32) -> f32 {
        if self == Self::Left {
            inset
        } else {
            width - 1.0 - inset
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Input {
    Motion(f32, f32),
    // evdev codes, shared by both backends
    Key(u16, bool),
    Button(u16, bool),
    // units of 1/120 wheel detent, positive right/down
    Wheel(i32, i32),
}
impl Input {
    fn validate(self) -> Result<()> {
        let valid = match self {
            Self::Motion(x, y) => x.abs() <= 32768.0 && y.abs() <= 32768.0,
            Self::Key(k, _) => crate::scancodes::supported(k),
            Self::Button(b, _) => (272..=276).contains(&b),
            Self::Wheel(x, y) => x.unsigned_abs() <= 12000 && y.unsigned_abs() <= 12000,
        };
        ensure!(valid, "invalid input event");
        Ok(())
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub enum Packet {
    Confirm(Edge, bool), // peer location and diagnostic-only mode
    Enroll(Edge, bool),  // true: pair only, false: save and share
    Prepared,
    Stored,
    Ready,
    DesktopReady(bool),
    Pulse {
        serial: u64,
        echo: u64,
        epoch: u64,
        seen: u64,
        available: bool,
    },
    Enter(f32),
    Input(Input),
    Return(f32),
    Cancel,
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Local {
    Available(bool),
    Ready(u32, u32),
    Enter(f32),
    Input(Input),
    Cancel,
    Reclaim,
    Quit,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Command {
    Suspend,
    Arm,
    Release(f32),
    // Coordinates are local logical pixels. First move starts a new visit.
    Place { x: f32, y: f32, first: bool },
    Inject(Input),
    Reset,
    Recenter,
    Stop,
}
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum Action {
    Send(Packet),
    Desktop(Command),
}
use Action::{Desktop, Send};

#[derive(Debug, PartialEq, Eq)]
enum Mode {
    Local,
    Sending,
    Receiving,
}

pub struct Router {
    edge: Edge,
    // Only breaks ties when both machines cross at the same time.
    host: bool,
    gain: f32,
    width: f32,
    height: f32,
    x: f32,
    y: f32,
    mode: Mode,
    held: BTreeSet<u16>,
}
fn fraction(y: f32) -> Result<f32> {
    ensure!((0.0..=1.0).contains(&y), "invalid screen fraction");
    Ok(y)
}
impl Router {
    pub fn new(edge: Edge, host: bool, gain: f32, width: u32, height: u32) -> Result<Self> {
        ensure!(
            (64..=65536).contains(&width) && (64..=65536).contains(&height),
            "invalid screen size"
        );
        ensure!((0.1..=5.).contains(&gain), "speed must be 0.1 to 5");
        Ok(Self {
            edge,
            host,
            gain,
            width: width as f32,
            height: height as f32,
            x: 0.,
            y: 0.,
            mode: Mode::Local,
            held: BTreeSet::new(),
        })
    }
    pub fn local(&mut self, event: Local) -> Result<Vec<Action>> {
        Ok(match event {
            Local::Enter(y) if self.mode != Mode::Sending => {
                let y = fraction(y)?;
                let mut actions = Vec::new();
                if self.mode == Mode::Receiving {
                    // A physical touchpad crossed while this desktop was being
                    // controlled. Finish the old visit before reversing roles.
                    // Return and Enter share a single ordered QUIC stream.
                    self.held.clear();
                    actions.push(Desktop(Command::Reset));
                    actions.push(Send(Packet::Return(y)));
                }
                self.mode = Mode::Sending;
                actions.push(Send(Packet::Enter(y)));
                actions
            }
            Local::Enter(_) => vec![], // duplicate activation of the same seat
            Local::Reclaim => {
                let mut actions = vec![Desktop(Command::Recenter)];
                match self.mode {
                    Mode::Sending => actions.push(Send(Packet::Cancel)),
                    Mode::Receiving => actions.push(Send(Packet::Return(0.5))),
                    Mode::Local => {}
                }
                self.held.clear();
                self.mode = Mode::Local;
                actions
            }
            Local::Input(input) if self.mode == Mode::Sending => {
                input.validate()?;
                vec![Send(Packet::Input(input))]
            }
            Local::Cancel if self.mode == Mode::Sending => {
                self.mode = Mode::Local;
                vec![Send(Packet::Cancel)]
            }
            Local::Available(_) | Local::Ready(..) | Local::Quit => {
                bail!("unexpected lifecycle event")
            }
            _ => vec![],
        })
    }
    pub fn remote(&mut self, msg: Packet) -> Result<Vec<Action>> {
        let mut out = Vec::new();
        match msg {
            Packet::Enter(y) => {
                let y = fraction(y)?;
                if self.mode == Mode::Sending {
                    if self.host {
                        return Ok(out);
                    }
                    out.push(Desktop(Command::Release(y)));
                }
                ensure!(self.mode != Mode::Receiving, "duplicate entry");
                self.mode = Mode::Receiving;
                self.x = self.edge.x(self.width, 4.);
                self.y = y * (self.height - 1.);
                out.push(Desktop(Command::Place {
                    x: self.x,
                    y: self.y,
                    first: true,
                }));
            }
            Packet::Return(y) if self.mode == Mode::Sending => {
                self.mode = Mode::Local;
                out.push(Desktop(Command::Release(fraction(y)?)));
            }
            Packet::Input(input) if self.mode == Mode::Receiving => {
                input.validate()?;
                match input {
                    Input::Motion(dx, dy) => {
                        self.y = (self.y + dy * self.gain).clamp(0., self.height - 1.);
                        let x = self.x + dx * self.gain;
                        let leave = match self.edge {
                            Edge::Left => x < 0.,
                            Edge::Right => x > self.width - 1.,
                        };
                        self.x = x.clamp(0., self.width - 1.);
                        // Never split a drag or a modifier chord across machines.
                        if leave && self.held.is_empty() {
                            self.mode = Mode::Local;
                            out.push(Desktop(Command::Reset));
                            out.push(Send(Packet::Return(self.y / (self.height - 1.))));
                        } else {
                            out.push(Desktop(Command::Place {
                                x: self.edge.injected_x(self.width, self.x),
                                y: self.y,
                                first: false,
                            }));
                        }
                    }
                    Input::Key(k, down) | Input::Button(k, down) => {
                        if down {
                            // The receiving desktop owns typematic repeat. Do not
                            // send a second physical down to an EI keyboard.
                            if !self.held.insert(k) {
                                return Ok(out);
                            }
                        } else if !self.held.remove(&k) {
                            return Ok(out);
                        }
                        out.push(Desktop(Command::Inject(input)));
                    }
                    Input::Wheel(..) => out.push(Desktop(Command::Inject(input))),
                }
            }
            Packet::Cancel if self.mode == Mode::Receiving => {
                self.held.clear();
                self.mode = Mode::Local;
                out.push(Desktop(Command::Reset));
            }
            Packet::Pulse { .. }
            | Packet::DesktopReady(_)
            | Packet::Ready
            | Packet::Confirm(..)
            | Packet::Enroll(..)
            | Packet::Prepared
            | Packet::Stored => bail!("unexpected control packet"),
            // Inputs already in flight when a return crossed the wire are stale.
            _ => {}
        }
        Ok(out)
    }
}

/// Tracks only events injected by us. Cleanup must never release unrelated keys.
#[derive(Default)]
pub struct Held(BTreeSet<u16>);
impl Held {
    pub fn note(&mut self, input: Input) {
        if let Input::Key(k, d) | Input::Button(k, d) = input {
            if d {
                self.0.insert(k);
            } else {
                self.0.remove(&k);
            }
        }
    }
    pub fn releases(&self) -> Vec<Input> {
        self.0
            .iter()
            .rev()
            .map(|&k| {
                if k >= 272 {
                    Input::Button(k, false)
                } else {
                    Input::Key(k, false)
                }
            })
            .collect()
    }
}
