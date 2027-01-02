//! NeoBar: the bar along the top of the Neo desktop on Linux.
//!
//! On the left, the overview of every window and the search, and the name
//! of the window in front; in the middle the clock, with a calendar under
//! it; on the right how windows are kept (floating, tiled or on a
//! scratchpad), the connection, the sound, the battery, and the way out.
//!
//!     cargo run
//!     cargo run -- --snapshot target/snapshots
//!
//! It is an ordinary window, which Neo's compositor knows by its app ID
//! and keeps at the top of the screen, [`BAR`] tall. To open a panel the
//! bar asks to be taller; the panel hangs from the bar in the room that
//! gives, and what is round it is see-through. See [`desk`] for what the
//! two say to each other.

// Release builds on Windows open no console window.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

mod desk;
mod system;

use std::cell::RefCell;
use std::path::PathBuf;
use std::rc::Rc;
use std::time::Duration;

use chrono::{Datelike, Local, NaiveDate, NaiveDateTime};
use neo::frp::{self, Behavior};
use neo::prelude::*;
use neo::{Inputs, Key, Outputs, Proxy, Reactive, Size};
use neo_desktop::control::{Commands, Effect, Reply};
use neo_desktop::reactive::Shared;
use neo_desktop::tiling::{Layout, Mode};
use neo_desktop::ui::sheet;
use neo_desktop::Desktop;
use serde_json::{Value, json};

use desk::{Desk, Heard, State};
use system::{Link, Reading, Volume};

/// How tall the bar is, which the compositor keeps clear of windows.
const BAR: u32 = 32;
/// How tall it asks to be while a panel is open: room for the tallest, and its shadow.
const OPEN: u32 = 460;
/// The longest title shown, in characters.
const TITLE: usize = 70;

/// What can hang from the bar.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Panel {
    Calendar,
    Network,
    Sound,
    Battery,
    Power,
    /// Neo Flow's runs going, each with Stop, and Stop all.
    Flows,
}

impl Panel {
    const ALL: [Panel; 6] = [Panel::Calendar, Panel::Network, Panel::Sound, Panel::Battery, Panel::Power, Panel::Flows];

    /// What it is called in commands and events.
    fn id(self) -> &'static str {
        match self {
            Panel::Calendar => "calendar",
            Panel::Network => "network",
            Panel::Sound => "sound",
            Panel::Battery => "battery",
            Panel::Power => "power",
            Panel::Flows => "flows",
        }
    }

    fn from_id(id: &str) -> Option<Panel> {
        Panel::ALL.into_iter().find(|p| p.id() == id)
    }
}

/// A run going in Neo Flow, as `flow.runs` says it.
#[derive(Clone, Debug, PartialEq)]
struct FlowRun {
    flow: String,
    title: String,
    run: i64,
    waiting: bool,
}

impl FlowRun {
    fn of(v: &Value) -> Option<Self> {
        Some(FlowRun { flow: v["flow"].as_str()?.to_owned(), title: v["title"].as_str().filter(|t| !t.is_empty()).or(v["flow"].as_str()).unwrap_or_default().to_owned(), run: v["run"].as_i64().unwrap_or(0), waiting: v["waiting_for_you"].as_bool().unwrap_or(false) })
    }
}

/// The ways out.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Leave {
    LogOut,
    Restart,
    ShutDown,
}

impl Leave {
    const ALL: [Leave; 3] = [Leave::LogOut, Leave::Restart, Leave::ShutDown];

    fn words(self) -> (&'static str, &'static str, neo::theme::Icon) {
        match self {
            Leave::LogOut => ("Log Out", "Log out? Apps that are open will close.", icons::LOG_OUT),
            Leave::Restart => ("Restart", "Restart the computer? Apps that are open will close.", icons::ROTATE_CW),
            Leave::ShutDown => ("Shut Down", "Shut the computer down? Apps that are open will close.", icons::POWER),
        }
    }
}

#[derive(Clone, Debug)]
enum Msg {
    /// Word from the compositor, which only Linux has.
    #[cfg_attr(not(unix), allow(dead_code))]
    Desk(Heard),
    Read(Reading),
    Clock(NaiveDateTime),
    Overview,
    Search,
    Mode(Mode),
    NextLayout,
    /// Open this panel, or put it away if it is open.
    Toggle(Panel),
    Close,
    Focus(bool),
    /// Show the month this many after the one showing.
    Month(i32),
    Level(f32),
    /// The slider was let go.
    LevelSet,
    Mute,
    Ask(Leave),
    Leave(Leave),
    /// Something asked for did not come about, and why.
    Failed(String),
    OpenSettings,
    /// Start again on the version installed, as NeoToolbox's Restart
    /// button asks.
    RestartForUpdate,
    /// `bar.status`, answered with what the bar shows.
    Status(Reply),
    /// The runs going in Neo Flow now.
    Flows(Vec<FlowRun>),
    /// Stop this flow's runs, or every run (none).
    StopFlows(Option<String>),
}

/// What the bar can be asked to do by name: from a key in its settings
/// file, a hook, or `neo run bar.…`. The ways out are not among them: the
/// power panel can be opened, and asks.
fn commands() -> Commands<Msg> {
    Commands::new("neo-bar", "bar")
        .add("overview", "Shows every window at once, or goes back.", || Msg::Overview)
        .effect(Effect::Change)
        .add("search", "Opens the search.", || Msg::Search)
        .effect(Effect::Change)
        .with("windows", "mode: floating|tiling|scratchpad", "Says how windows are kept.", |a| a.text(0).and_then(|id| Mode::from_id(&id).map(Msg::Mode).ok_or_else(|| format!("no such way to keep windows: {id}"))))
        .effect(Effect::Change)
        .add("next-layout", "Goes to the next way of tiling.", || Msg::NextLayout)
        .effect(Effect::Change)
        .with("panel", "panel: calendar|network|sound|battery|power|flows", "Opens a panel, or puts it away if it is open.", |a| a.text(0).and_then(|id| Panel::from_id(&id).map(Msg::Toggle).ok_or_else(|| format!("no such panel: {id}"))))
        .effect(Effect::Change)
        .add("close", "Puts away the panel that is open.", || Msg::Close)
        .effect(Effect::Change)
        .add("mute", "Turns the sound off, or on again.", || Msg::Mute)
        .effect(Effect::Change)
        .query("status", "", "{panel?: calendar|network|sound|battery|power|flows, flows?: integer, window?: {app: text, title: text}, mode?: floating|tiling|scratchpad, volume?: {level: number, muted: bool}, battery?: {percent: integer, charging: bool}, network?: text}", "What the bar shows now: the panel open, the window that has the keyboard, how windows are kept, the sound, the battery and the network's name, each left out where there is none.", |_, reply| Ok(Msg::Status(reply)))
        .effect(Effect::Read)
        .restart(|| Msg::RestartForUpdate)
        .event("opened", "panel: calendar|network|sound|battery|power|flows", "A panel was opened.")
        .event("closed", "panel: calendar|network|sound|battery|power|flows", "A panel was put away.")
}

/// What is to be done, of what the bar is asked: by the compositor, the
/// system or another app.
#[derive(Clone, Debug, PartialEq)]
enum Act {
    /// Asked of the compositor.
    Desk(&'static str, Vec<Value>),
    Sound(Volume),
    /// `reboot` or `poweroff`, asked of the system.
    Leave(&'static str),
    Settings,
    /// The bar started again on the version installed.
    RestartForUpdate,
    /// Neo Flow's runs stopped: one flow's, or all.
    StopFlows(Option<String>),
}

/// The bar as it stands: a fold over what it hears and what is pressed.
#[derive(Clone, Debug)]
struct Bar {
    /// How the desktop stands, while there is a compositor to say.
    state: Option<State>,
    reading: Reading,
    now: NaiveDateTime,
    open: Option<Panel>,
    /// The bar has had the keyboard since the panel was opened. Losing it
    /// means the user went elsewhere only after that.
    focused: bool,
    /// The first day of the month the calendar shows.
    month: NaiveDate,
    /// The way out being asked about.
    asking: Option<Leave>,
    /// The slider is held: what the system says of the sound waits.
    holding: bool,
    /// What went wrong last, shown until something else is done.
    error: Option<String>,
    /// Neo Flow's runs going.
    flows: Vec<FlowRun>,
}

fn first_of_month(d: NaiveDate) -> NaiveDate {
    d.with_day(1).expect("every month has a first day")
}

/// Cut to fit, with a sign that it was.
fn shortened(s: &str, most: usize) -> String {
    if s.chars().count() <= most { s.to_owned() } else { s.chars().take(most - 1).chain(['…']).collect() }
}

impl Bar {
    fn new() -> Self {
        let now = Local::now().naive_local();
        Self { state: None, reading: Reading::default(), now, open: None, focused: false, month: first_of_month(now.date()), asking: None, holding: false, error: None, flows: vec![] }
    }

    /// The bar after `m`, and what is to be done about it.
    fn step(&self, m: &Msg) -> (Bar, Vec<Act>) {
        let (mut bar, mut acts) = (self.clone(), vec![]);
        bar.take(m, &mut acts);
        (bar, acts)
    }

    fn show(&mut self, panel: Panel, acts: &mut Vec<Act>) {
        if self.open.is_none() {
            self.focused = false;
            acts.push(Act::Desk("bar.height", vec![json!(OPEN)]));
        }
        self.open = Some(panel);
        self.asking = None;
        self.error = None;
        self.month = first_of_month(self.now.date());
    }

    fn close(&mut self, acts: &mut Vec<Act>) {
        if self.open.take().is_some() {
            acts.push(Act::Desk("bar.height", vec![json!(BAR)]));
        }
        (self.asking, self.focused, self.holding) = (None, false, false);
    }

    fn sound(&mut self, v: Volume, acts: &mut Vec<Act>) {
        self.reading.volume = Some(v);
        acts.push(Act::Sound(v));
    }

    fn take(&mut self, m: &Msg, acts: &mut Vec<Act>) {
        match m {
            Msg::Desk(Heard::State(s)) => {
                // What went wrong has been seen by the time the user is elsewhere.
                if self.state.as_ref().is_some_and(|was| was.focused != s.focused) {
                    self.error = None;
                }
                self.state = Some(s.clone());
            }
            Msg::Desk(Heard::Refused(e)) => self.error = Some(e.clone()),
            Msg::Desk(Heard::Gone) => {
                self.state = None;
                // Whoever comes back keeps the bar at its own height.
                (self.open, self.asking, self.focused, self.holding) = (None, None, false, false);
            }
            Msg::Read(r) => {
                let mut r = r.clone();
                if self.holding {
                    r.volume = self.reading.volume;
                }
                self.reading = r;
            }
            Msg::Clock(now) => self.now = *now,
            Msg::Overview => {
                self.error = None;
                self.close(acts);
                acts.push(Act::Desk("desktop.overview", vec![json!("toggle")]));
            }
            Msg::Search => {
                self.error = None;
                self.close(acts);
                acts.push(Act::Desk("desktop.launcher", vec![]));
            }
            Msg::Mode(mode) => {
                self.error = None;
                acts.push(Act::Desk("desktop.mode", vec![json!(mode.id())]));
            }
            Msg::NextLayout => acts.push(Act::Desk("desktop.layout", vec![json!("next")])),
            Msg::Toggle(panel) if self.open == Some(*panel) && self.asking.is_none() => self.close(acts),
            // Asked for by name, where there is no button for it.
            Msg::Toggle(Panel::Sound) if self.reading.volume.is_none() => {}
            Msg::Toggle(Panel::Battery) if self.reading.battery.is_none() => {}
            Msg::Toggle(Panel::Flows) if self.flows.is_empty() => {}
            Msg::Toggle(panel) => self.show(*panel, acts),
            Msg::Close => self.close(acts),
            Msg::Focus(true) => self.focused = true,
            Msg::Focus(false) => {
                if std::mem::take(&mut self.focused) {
                    self.close(acts);
                }
            }
            Msg::Month(by) => {
                let months = chrono::Months::new(by.unsigned_abs());
                self.month = if *by < 0 { self.month.checked_sub_months(months) } else { self.month.checked_add_months(months) }.unwrap_or(self.month);
            }
            Msg::Level(level) => {
                // Moved off nothing, it is meant to be heard.
                self.holding = true;
                self.reading.volume = Some(Volume { level: *level, muted: false });
            }
            Msg::LevelSet => {
                self.holding = false;
                if let Some(v) = self.reading.volume {
                    self.sound(v, acts);
                }
            }
            Msg::Mute => {
                if let Some(v) = self.reading.volume {
                    self.sound(Volume { muted: !v.muted, ..v }, acts);
                }
            }
            Msg::Ask(way) => (self.asking, self.error) = (Some(*way), None),
            Msg::Leave(Leave::LogOut) => acts.push(Act::Desk("desktop.logout", vec![])),
            Msg::Leave(way) => acts.push(Act::Leave(if *way == Leave::Restart { "reboot" } else { "poweroff" })),
            Msg::Failed(why) => {
                self.asking = None;
                self.error = Some(why.clone());
            }
            Msg::OpenSettings => {
                self.close(acts);
                acts.push(Act::Settings);
            }
            Msg::RestartForUpdate => acts.push(Act::RestartForUpdate),
            Msg::Status(_) => {}
            Msg::Flows(runs) => {
                self.flows = runs.clone();
                // Nothing left to stop: the panel goes.
                if runs.is_empty() && self.open == Some(Panel::Flows) {
                    self.close(acts);
                }
            }
            Msg::StopFlows(which) => acts.push(Act::StopFlows(which.clone())),
        }
    }

    /// What the bar shows, as `bar.status` answers.
    fn status(&self) -> Value {
        let mut out = serde_json::Map::new();
        if let Some(p) = self.open {
            out.insert("panel".into(), json!(p.id()));
        }
        if !self.flows.is_empty() {
            out.insert("flows".into(), json!(self.flows.len()));
        }
        if let Some(w) = self.state.as_ref().and_then(State::front) {
            out.insert("window".into(), json!({ "app": w.app, "title": w.title }));
        }
        if let Some(mode) = self.state.as_ref().and_then(|s| s.mode) {
            out.insert("mode".into(), json!(mode.id()));
        }
        if let Some(v) = self.reading.volume {
            out.insert("volume".into(), json!({ "level": v.level, "muted": v.muted }));
        }
        if let Some(b) = self.reading.battery {
            out.insert("battery".into(), json!({ "percent": b.percent, "charging": b.charging }));
        }
        if let Some(name) = self.reading.net.as_ref().and_then(|n| n.name.clone()) {
            out.insert("network".into(), json!(name));
        }
        Value::Object(out)
    }

    fn view(&self) -> Element<Msg> {
        let clock = self.item(text(self.now.format("%a %-d %b   %H:%M").to_string()).role(TextRole::Caption).weight(Weight::SEMIBOLD), self.open == Some(Panel::Calendar), Msg::Toggle(Panel::Calendar));
        // The two sides share what the clock leaves equally, so it stays in the middle.
        let bar = row()
            .align(Align::Center)
            .width(Length::Fill)
            .height(Length::Fill)
            .padding([6.0, 0.0])
            .push(container(self.left()).width(Length::Fill).align_x(Align::Start))
            .push(clock)
            .push(container(self.right()).width(Length::Fill).align_x(Align::End));
        let bar = container(bar).width(Length::Fill).height(BAR as f32).surface(Surface::Window).radius(0.0);
        let Some(open) = self.open else { return column().width(Length::Fill).height(Length::Fill).push(bar).into() };
        let side = if open == Panel::Calendar { Align::Center } else { Align::End };
        // A press on the see-through part is a press on what is behind: the panel goes.
        let under = mouse_area(container(self.panel(open)).width(Length::Fill).height(Length::Fill).padding([8.0, 6.0]).align_x(side).align_y(Align::Start)).on_press(|| Msg::Close);
        column().width(Length::Fill).height(Length::Fill).push(bar).push(under).into()
    }

    /// A button on the bar.
    fn item(&self, content: impl Into<Element<Msg>>, on: bool, m: Msg) -> Element<Msg> {
        Button::new(content).kind(ButtonKind::Ghost).selected(on).padding([8.0, 4.0]).radius(6.0).on_press(m).into()
    }

    fn left(&self) -> Element<Msg> {
        let mut r = row().spacing(2.0).align(Align::Center);
        if let Some(s) = &self.state {
            r = r.push(self.item(icon(icons::LAYOUT_DASHBOARD).size(16.0), s.overview, Msg::Overview)).push(self.item(icon(icons::SEARCH).size(16.0), false, Msg::Search));
            // What went wrong takes the title's place, when no panel is open to say it in.
            if let (Some(e), None) = (&self.error, self.open) {
                r = r.push(Space::new(8.0, 0.0)).push(text(shortened(e, TITLE)).role(TextRole::Caption).tone(Tone::Bad).no_wrap());
            } else if let Some(w) = s.front() {
                r = r.push(Space::new(8.0, 0.0)).push(text(shortened(if w.title.is_empty() { &w.app } else { &w.title }, TITLE)).role(TextRole::Caption).no_wrap());
            }
        }
        r.into()
    }

    fn right(&self) -> Element<Msg> {
        let mut r = row().spacing(2.0).align(Align::Center);
        if let Some(s) = &self.state {
            for (mode, glyph) in [(Mode::Floating, icons::APP_WINDOW), (Mode::Tiling, icons::LAYOUT_PANEL_LEFT), (Mode::Scratchpad, icons::LAYERS)] {
                r = r.push(self.item(icon(glyph).size(16.0), s.mode == Some(mode), Msg::Mode(mode)));
            }
            if let (Some(Mode::Tiling), Some(layout)) = (s.mode, s.layout) {
                // Named, since one tiled layout's picture is much like another's.
                let name = if layout == Layout::MasterStack { "Main + stack" } else { layout.name() };
                r = r.push(self.item(text(name).role(TextRole::Caption), false, Msg::NextLayout));
            }
            r = r.push(Space::new(10.0, 0.0));
        }
        let glyph = match &self.reading.net {
            None => icons::WIFI_OFF,
            Some(n) if n.link == Link::Wired => icons::ETHERNET_PORT,
            Some(n) => match n.signal {
                Some(s) if s < 0.34 => icons::WIFI_LOW,
                Some(s) if s < 0.67 => icons::WIFI_HIGH,
                _ => icons::WIFI,
            },
        };
        r = r.push(self.item(icon(glyph).size(16.0).tone(if self.reading.net.is_some() { Tone::Inherit } else { Tone::Muted }), self.open == Some(Panel::Network), Msg::Toggle(Panel::Network)));
        if let Some(v) = self.reading.volume {
            r = r.push(self.item(icon(Self::speaker(v)).size(16.0), self.open == Some(Panel::Sound), Msg::Toggle(Panel::Sound)));
        }
        if let Some(b) = self.reading.battery {
            let low = b.percent <= 15 && !b.charging;
            let glyph = match b.percent {
                _ if b.charging => icons::BATTERY_CHARGING,
                0..=15 => icons::BATTERY_WARNING,
                16..=40 => icons::BATTERY_LOW,
                41..=80 => icons::BATTERY_MEDIUM,
                _ => icons::BATTERY_FULL,
            };
            let tone = if low { Tone::Bad } else { Tone::Inherit };
            let shown = row().spacing(5.0).align(Align::Center).push(icon(glyph).size(16.0).tone(tone)).push(text(format!("{}%", b.percent)).role(TextRole::Caption).tone(tone));
            r = r.push(self.item(shown, self.open == Some(Panel::Battery), Msg::Toggle(Panel::Battery)));
        }
        // While any flow runs: how many, and the way to stop them.
        if !self.flows.is_empty() {
            let waiting = self.flows.iter().any(|f| f.waiting);
            let shown = row().spacing(5.0).align(Align::Center).push(icon(icons::WORKFLOW).size(16.0).tone(if waiting { Tone::Warn } else { Tone::Accent })).push(text(self.flows.len().to_string()).role(TextRole::Caption));
            r = r.push(self.item(shown, self.open == Some(Panel::Flows), Msg::Toggle(Panel::Flows)));
        }
        r.push(self.item(icon(icons::POWER).size(16.0), self.open == Some(Panel::Power), Msg::Toggle(Panel::Power))).into()
    }

    fn speaker(v: Volume) -> neo::theme::Icon {
        match v.level {
            _ if v.muted => icons::VOLUME_X,
            l if l <= 0.0 => icons::VOLUME,
            l if l < 0.5 => icons::VOLUME_1,
            _ => icons::VOLUME_2,
        }
    }

    fn panel(&self, panel: Panel) -> Element<Msg> {
        let heading = |s: &str| text(s).role(TextRole::Strong);
        let quiet = |s: String| text(s).role(TextRole::Caption).tone(Tone::Muted);
        let settings = || button("Open Settings").on_press(Msg::OpenSettings);
        let mut col = column().spacing(12.0).width(Length::Fill);
        let width = match panel {
            Panel::Calendar => {
                col = col.push(self.calendar());
                300.0
            }
            Panel::Network => {
                let (name, about) = match &self.reading.net {
                    None => ("Not connected".to_owned(), "There is no wired or Wi-Fi connection.".to_owned()),
                    Some(n) => {
                        let kind = if n.link == Link::Wired { "Wired" } else { "Wi-Fi" };
                        (n.name.clone().unwrap_or_else(|| kind.into()), n.signal.map_or_else(|| format!("{kind}, connected"), |s| format!("{kind}, connected, signal {:.0}%", s * 100.0)))
                    }
                };
                col = col.push(heading(&shortened(&name, 40))).push(quiet(about)).push(settings());
                280.0
            }
            Panel::Sound => {
                let v = self.reading.volume.unwrap_or(Volume { level: 0.0, muted: false });
                let said = if v.muted { "Muted".to_owned() } else { format!("{:.0}%", v.level * 100.0) };
                col = col
                    .push(row().align(Align::Center).width(Length::Fill).push(heading("Sound")).push(Space::fill_x()).push(quiet(said)))
                    .push(row().spacing(10.0).align(Align::Center).width(Length::Fill).push(icon_button(Self::speaker(v), 30.0).kind(ButtonKind::Ghost).selected(v.muted).on_press(Msg::Mute)).push(slider(0.0..=1.0, v.level, Msg::Level).step(0.01).on_release(Msg::LevelSet).width(Length::Fill)))
                    .push(settings());
                300.0
            }
            Panel::Battery => {
                let (percent, charging) = self.reading.battery.map_or((0, false), |b| (b.percent, b.charging));
                col = col.push(heading("Battery")).push(quiet(format!("{percent}%, {}", if charging { "charging" } else { "not charging" })));
                220.0
            }
            Panel::Flows => {
                col = col.spacing(6.0).push(heading("Flows running"));
                for f in &self.flows {
                    let about = if f.waiting { format!("run {} · waiting for you", f.run) } else { format!("run {}", f.run) };
                    let line = row()
                        .spacing(8.0)
                        .align(Align::Center)
                        .width(Length::Fill)
                        .push(column().width(Length::Fill).push(text(shortened(&f.title, 32))).push(text(about).role(TextRole::Caption).tone(if f.waiting { Tone::Warn } else { Tone::Muted })))
                        .push(button("Stop").on_press(Msg::StopFlows(Some(f.flow.clone()))));
                    col = col.push(line);
                }
                col = col.push(row().width(Length::Fill).push(Space::fill_x()).push(button("Stop all").kind(ButtonKind::Accent).on_press(Msg::StopFlows(None))));
                300.0
            }
            Panel::Power => {
                col = col.spacing(4.0);
                match self.asking {
                    None => {
                        for way in Leave::ALL {
                            let (name, _, glyph) = way.words();
                            // Only the compositor can end its own session.
                            if way == Leave::LogOut && self.state.is_none() {
                                continue;
                            }
                            col = col.push(Button::new(row().spacing(12.0).align(Align::Center).width(Length::Fill).push(icon(glyph).size(16.0).tone(Tone::Muted)).push(text(name))).kind(ButtonKind::Ghost).width(Length::Fill).align_x(Align::Start).on_press(Msg::Ask(way)));
                        }
                    }
                    Some(way) => {
                        let (name, question, _) = way.words();
                        col = col.spacing(14.0).push(text(question).width(Length::Fill)).push(row().spacing(8.0).width(Length::Fill).push(Space::fill_x()).push(button("Cancel").on_press(Msg::Toggle(Panel::Power))).push(button(name).kind(ButtonKind::Accent).on_press(Msg::Leave(way))));
                    }
                }
                if self.asking.is_some() { 300.0 } else { 220.0 }
            }
        };
        if let Some(e) = &self.error {
            col = col.push(text(e.clone()).role(TextRole::Caption).tone(Tone::Bad).width(Length::Fill));
        }
        sheet(col, width)
    }

    /// A month, its weeks beginning on Monday.
    fn calendar(&self) -> Element<Msg> {
        const CELL: f32 = 260.0 / 7.0;
        let today = self.now.date();
        let turn = |glyph, by| icon_button(glyph, 28.0).kind(ButtonKind::Ghost).on_press(Msg::Month(by));
        let head = row().align(Align::Center).width(Length::Fill).push(text(self.month.format("%B %Y").to_string()).role(TextRole::Strong)).push(Space::fill_x()).push(turn(icons::CHEVRON_LEFT, -1)).push(turn(icons::CHEVRON_RIGHT, 1));
        let cell = |inside: Text| container(inside).width(CELL).height(28.0).center();
        let mut col = column().spacing(2.0).push(head).push(Space::new(0.0, 6.0));
        col = col.push(["Mo", "Tu", "We", "Th", "Fr", "Sa", "Su"].into_iter().fold(row(), |r, d| r.push(cell(text(d).role(TextRole::Caption).tone(Tone::Faint)))));
        let before = i64::from(self.month.weekday().num_days_from_monday());
        for week in 0..6 {
            let days: Vec<NaiveDate> = (0..7).map(|d| self.month + chrono::Duration::days(week * 7 + d - before)).collect();
            // The last rows may be all of the next month.
            if days[0] > self.month && days[0].month() != self.month.month() {
                break;
            }
            col = col.push(days.into_iter().fold(row(), |r, d| {
                let day = text(d.day().to_string()).role(if d == today { TextRole::Strong } else { TextRole::Caption }).tone(if d.month() != self.month.month() { Tone::Faint } else { Tone::Inherit });
                r.push(if d == today { cell(day).surface(Surface::Pressed).radius(8.0) } else { cell(day) })
            }));
        }
        col.into()
    }
}

/// NeoBar, as it starts.
struct NeoBar {
    desktop: Desktop,
    bar: Bar,
    /// Where the compositor is listening. `None` outside Neo's session.
    socket: Option<PathBuf>,
}

impl NeoBar {
    fn new(socket: Option<PathBuf>) -> Self {
        Self { desktop: Desktop::load(), bar: Bar::new(), socket }
    }
}

/// What a running NeoBar holds, for tests to look at.
#[cfg_attr(not(test), allow(dead_code))]
struct Running {
    bar: Behavior<Bar>,
    desk: Desk,
    shared: Shared<Msg>,
}

impl Reactive for NeoBar {
    type Message = Msg;
    type Handle = Running;

    fn build(self, io: Inputs<Msg>) -> (Outputs<Msg>, Running) {
        let shared = Shared::with(&io, self.desktop, commands(), frp::Event::never());
        let desk = Desk::default();
        let proxy = Rc::new(RefCell::new(None::<Proxy<Msg>>));
        {
            let (desk, proxy, socket) = (desk.clone(), proxy.clone(), self.socket);
            io.started
                .listen(move |p| {
                    *proxy.borrow_mut() = Some(p.clone());
                    listen(&desk, socket.clone(), p);
                })
                .forever();
        }

        // What went wrong with a hook or a key from the settings file.
        let control = shared.control.clone();
        let failures = shared.poll.delay().filter_map(move |()| control.with(|c| c.take_failure()));
        // All the bar hears, and what each word of it makes of the bar and asks to be done.
        let heard = io.ui.merge(&io.focus_changed.map(Msg::Focus)).merge(&failures.map(Msg::Failed));
        let bar = heard.fold(self.bar, |b, m| b.step(&m).0);
        let steps = heard.snapshot(&bar, |m, before| {
            let (after, acts) = before.step(&m);
            (before.open, after.open, acts)
        });
        {
            let desk = desk.clone();
            steps.listen(move |(_, _, acts)| acts.into_iter().for_each(|act| perform(act, &desk, proxy.borrow().as_ref()))).forever();
        }

        // What happened, for `neo watch` and hooks.
        let turned = steps.filter(|(before, after, _)| before != after);
        shared.emit(&turned.filter_map(|(before, _, _)| before), "closed", |p| json!({ "panel": p.id() }));
        shared.emit(&turned.filter_map(|(_, after, _)| after), "opened", |p| json!({ "panel": p.id() }));

        // Asked by name: what the bar shows.
        let asked = io.ui.filter_map(|m| if let Msg::Status(r) = m { Some(r) } else { None });
        shared.answer(&asked, &bar, |b| b.status());

        let mut out = Outputs::new(bar.map(|b| b.view()));
        out.title = Behavior::constant("NeoBar".into());
        // The compositor says how wide it is; this is only until it has.
        out.window = WindowSettings { size: Size::new(1280.0, BAR as f32), min_size: None, app_id: Some("org.neo.Bar".into()), skip_taskbar: true, ..Default::default() };
        out.window_state = Behavior::constant(WindowState { visible: true, always_on_top: true, bare: true, size: None, position: None, hidden_from_capture: false, passive: true });
        let open = bar.map(|b| b.open.is_some());
        out.on_key = shared.on_key(move |k| (k.key == Key::Escape && open.sample()).then_some(Msg::Close));
        // Nothing blurs what is behind the bar, so it is solid and can be read.
        let theme = shared.theme(&io).map(|mut theme| {
            theme.glass.enabled = false;
            theme
        });
        neo::themed(&mut out, &theme);
        (out, Running { bar, desk, shared })
    }
}

/// Follows the compositor, the clock and the computer, each on a thread of
/// its own. Tests hear of none but the compositor they give.
fn listen(desk: &Desk, socket: Option<PathBuf>, proxy: Proxy<Msg>) {
    #[cfg(unix)]
    if let Some(path) = socket {
        let (desk, proxy) = (desk.clone(), proxy.clone());
        std::thread::spawn(move || desk.follow(&path, |h| proxy.send(Msg::Desk(h))));
    }
    #[cfg(not(unix))]
    let _ = (desk, socket);
    if cfg!(test) {
        return;
    }
    let flows = proxy.clone();
    std::thread::spawn(move || follow_flows(&flows));
    let clock = proxy.clone();
    std::thread::spawn(move || {
        let mut shown = String::new();
        loop {
            let now = Local::now().naive_local();
            let minute = now.format("%F %H:%M").to_string();
            if minute != shown && !clock.send(Msg::Clock(now)) {
                return;
            }
            shown = minute;
            // To the turn of the minute, but never long: the clock may
            // be set, or the computer have slept.
            let left = 60 - u64::from(chrono::Timelike::second(&now)).min(59);
            std::thread::sleep(Duration::from_secs(left.min(10)));
        }
    });
    std::thread::spawn(move || {
        let (mut named, mut last) = (None, None);
        loop {
            let reading = system::read(&mut named);
            // Only what is new is worth drawing the bar again for.
            if last.as_ref() != Some(&reading) {
                if !proxy.send(Msg::Read(reading.clone())) {
                    return;
                }
                last = Some(reading);
            }
            std::thread::sleep(Duration::from_secs(2));
        }
    });
}

/// Follows Neo Flow's runtime: the runs going, asked again whenever one
/// starts or ends, and none while the runtime is not there.
fn follow_flows(proxy: &Proxy<Msg>) {
    use neo_desktop::control::ipc;
    let runs = |p: &Proxy<Msg>| {
        if let Ok(Value::Array(rs)) = ipc::ask("flow", &json!({ "run": "flow.runs", "args": [] })) {
            p.send(Msg::Flows(rs.iter().filter_map(FlowRun::of).collect()));
        }
    };
    loop {
        if ipc::ask("flow", &json!({ "hello": true })).is_ok() {
            runs(proxy);
            let _ = ipc::watch("flow", &[], |e| {
                if matches!(e["event"].as_str(), Some("flow.run-started" | "flow.run-ended" | "flow.run-resumed" | "flow.approval-asked" | "flow.approval-ended")) {
                    runs(proxy);
                }
                true
            });
            proxy.send(Msg::Flows(vec![]));
        }
        std::thread::sleep(Duration::from_secs(2));
    }
}

/// Does what is to be done. What takes a while is done off the window's
/// thread, and what goes wrong is heard of as [`Msg::Failed`]. Tests ask
/// only the compositor.
fn perform(act: Act, desk: &Desk, proxy: Option<&Proxy<Msg>>) {
    if let Act::Desk(command, args) = &act {
        desk.run(command, args);
        return;
    }
    if cfg!(test) {
        return;
    }
    // Nothing holds it: the bar has no work under way to lose.
    if act == Act::RestartForUpdate {
        neo_desktop::update::restart_when_free();
        return;
    }
    let proxy = proxy.cloned();
    std::thread::spawn(move || {
        let went = match act {
            Act::Desk(..) => Ok(()),
            // If it would not, the next reading puts the slider back.
            Act::Sound(v) => {
                system::set_volume(v);
                Ok(())
            }
            Act::Leave(verb) => system::leave(verb),
            Act::Settings => neo_desktop::fs::open_with("neo-settings", "Settings", &[]).then_some(()).ok_or_else(|| "Settings is not installed.".to_owned()),
            Act::RestartForUpdate => Ok(()),
            Act::StopFlows(which) => {
                let asked = match &which {
                    Some(f) => json!({ "run": "flow.stop", "args": [f] }),
                    None => json!({ "run": "flow.stop-all", "args": [] }),
                };
                neo_desktop::control::ipc::ask("flow", &asked).map(drop).map_err(|e| format!("Neo Flow's runs could not be stopped: {e}"))
            }
        };
        if let (Err(why), Some(proxy)) = (went, proxy) {
            proxy.send(Msg::Failed(why));
        }
    });
}

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if let Some(i) = args.iter().position(|a| a == "--snapshot") {
        snapshots(PathBuf::from(args.get(i + 1).cloned().unwrap_or_else(|| "target/snapshots".into())));
        return;
    }
    let socket = std::env::var_os("NEO_SOCKET").filter(|p| !p.is_empty()).map(PathBuf::from);
    if socket.is_none() {
        eprintln!("neo-bar: NEO_SOCKET is not set, so there is no Neo desktop to work; showing the clock and the computer alone");
    }
    if let Err(e) = neo::run_reactive(NeoBar::new(socket)) {
        eprintln!("neo-bar: {e}");
        std::process::exit(1);
    }
}

/// A bar with something in all of it, for pictures and tests.
fn sample() -> Bar {
    let mut bar = Bar::new();
    bar.now = NaiveDate::from_ymd_opt(2026, 12, 13).and_then(|d| d.and_hms_opt(9, 41, 0)).expect("a real time");
    bar.month = first_of_month(bar.now.date());
    let win = |id, app: &str, title: &str| desk::Win { id, app: app.into(), title: title.into() };
    bar.state = Some(State { mode: Some(Mode::Tiling), layout: Some(Layout::MasterStack), overview: false, focused: Some(2), windows: vec![win(1, "org.neo.Files", "Downloads — Files"), win(2, "org.neo.Code", "main.rs — NeoCode")] });
    bar.reading = Reading {
        net: Some(system::Net { link: Link::Wireless, name: Some("Home".into()), signal: Some(0.8) }),
        battery: Some(system::Battery { percent: 72, charging: false }),
        volume: Some(Volume { level: 0.4, muted: false }),
    };
    bar.flows = vec![FlowRun { flow: "read-a-page".into(), title: "Read a page and do what it says".into(), run: 3, waiting: true }];
    bar
}

fn snapshots(dir: PathBuf) {
    use neo_desktop::SchemePref::{Dark, Light};
    std::fs::create_dir_all(&dir).expect("create snapshot dir");
    for (name, open, scheme) in [("bar", None, Light), ("bar-dark", None, Dark), ("bar-calendar", Some(Panel::Calendar), Light), ("bar-network", Some(Panel::Network), Light), ("bar-sound", Some(Panel::Sound), Dark), ("bar-power", Some(Panel::Power), Dark), ("bar-flows", Some(Panel::Flows), Dark)] {
        let mut desktop = Desktop::load();
        desktop.appearance.scheme = scheme;
        let bar = Bar { open, ..sample() };
        let mut h = neo::testing::reactive(NeoBar { desktop, bar, socket: None }, Size::new(1280.0, (if open.is_some() { OPEN } else { BAR }) as f32)).expect("GPU");
        let path = dir.join(format!("{name}.png"));
        h.save_png(&path, 1.0).expect("write png");
        println!("wrote {}", path.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use neo::testing::ReactiveHarness;
    use neo::{Modifiers, Point};

    fn asked(h: &ReactiveHarness<NeoBar>) -> Vec<(String, Vec<Value>)> {
        std::mem::take(&mut h.app().handle().desk.sent.lock().unwrap())
    }

    fn bar(h: &ReactiveHarness<NeoBar>) -> Bar {
        h.app().handle().bar.sample()
    }

    fn harness(size: u32) -> ReactiveHarness<NeoBar> {
        let mut desktop = Desktop::load();
        desktop.appearance.scheme = neo_desktop::SchemePref::Light;
        neo::testing::reactive(NeoBar { desktop, bar: sample(), socket: None }, Size::new(1280.0, size as f32)).expect("a GPU adapter is required for these tests")
    }

    /// NeoToolbox's Restart button runs this: the bar starts again on the
    /// version installed. Nothing holds it: there is no work under way to lose.
    #[test]
    fn can_be_restarted_from_neo_toolbox() {
        let run = neo_desktop::control::Invocation::new("bar.updates.restart");
        assert!(matches!(commands().resolve(&run), Ok(Msg::RestartForUpdate)));
        let (after, acts) = sample().step(&Msg::RestartForUpdate);
        assert_eq!(acts, [Act::RestartForUpdate]);
        assert_eq!(after.open, sample().open, "the bar is left as it was until it starts again");
    }

    #[test]
    fn a_typed_command_refuses_a_bad_argument_and_says_why() {
        let run = |name: &str, args: Vec<Value>| commands().resolve(&neo_desktop::control::Invocation { name: name.into(), args }).err();
        assert_eq!(run("bar.panel", vec![json!("clock")]).as_deref(), Some("bar.panel's argument 1 (panel) should be one of calendar, network, sound, battery, power or flows, not “clock” (bar.panel calendar|network|sound|battery|power|flows)"));
        assert!(run("bar.windows", vec![]).unwrap().contains("(mode)"), "it needs to know which");
        assert!(run("bar.mute", vec![json!(true)]).unwrap().contains("takes no arguments"));
        for info in commands().commands() {
            assert!(info.effect.is_some() && info.params.is_some(), "{} is typed and says its effect", info.name);
        }
    }

    #[test]
    fn what_the_bar_shows_is_answered() {
        let mut h = harness(BAR);
        h.app_mut().send(Msg::Toggle(Panel::Sound));
        let (m, answer) = h.app().handle().shared.control.with(|c| c.commands().resolve_asking(&neo_desktop::control::Invocation::new("bar.status"))).unwrap();
        h.app_mut().send(m);
        let got = answer.unwrap().wait().unwrap();
        assert_eq!((got["panel"].clone(), got["window"].clone(), got["mode"].clone()), (json!("sound"), json!({ "app": "org.neo.Code", "title": "main.rs — NeoCode" }), json!("tiling")), "{got}");
        assert_eq!((got["battery"].clone(), got["network"].clone(), got["volume"]["muted"].clone()), (json!({ "percent": 72, "charging": false }), json!("Home"), json!(false)), "{got}");
        assert!((got["volume"]["level"].as_f64().unwrap() - 0.4).abs() < 1e-6, "{got}");
    }

    #[test]
    fn the_buttons_ask_the_compositor() {
        let mut h = harness(BAR);
        // The first two from the left, where they are drawn.
        h.click(Point::new(20.0, 16.0));
        h.click(Point::new(54.0, 16.0));
        assert_eq!(asked(&h), [("desktop.overview".to_owned(), vec![json!("toggle")]), ("desktop.launcher".to_owned(), vec![])]);
        h.app_mut().send(Msg::Mode(Mode::Scratchpad));
        h.app_mut().send(Msg::NextLayout);
        assert_eq!(asked(&h), [("desktop.mode".to_owned(), vec![json!("scratchpad")]), ("desktop.layout".to_owned(), vec![json!("next")])]);
        assert_eq!(bar(&h).state.unwrap().mode, Some(Mode::Tiling), "it is as the compositor says, not as was asked");
    }

    #[test]
    fn a_panel_makes_the_bar_taller_and_goes_when_the_user_does() {
        let (tall, short) = (("bar.height".to_owned(), vec![json!(OPEN)]), ("bar.height".to_owned(), vec![json!(BAR)]));
        let mut h = harness(BAR);
        // The clock is in the middle.
        h.click(Point::new(640.0, 16.0));
        assert_eq!((bar(&h).open, asked(&h)), (Some(Panel::Calendar), vec![tall.clone()]));
        h.resize(Size::new(1280.0, OPEN as f32));
        // From one panel to another it stays as tall as it is.
        h.app_mut().send(Msg::Toggle(Panel::Sound));
        assert_eq!((bar(&h).open, asked(&h)), (Some(Panel::Sound), vec![]));
        // A press inside stays there; one beside it puts it away.
        h.click(Point::new(1250.0, 60.0));
        assert_eq!(bar(&h).open, Some(Panel::Sound));
        h.click(Point::new(300.0, 300.0));
        assert_eq!((bar(&h).open, asked(&h)), (None, vec![short.clone()]));
        // Losing the keyboard puts it away, but not before it has come.
        h.app_mut().send(Msg::Toggle(Panel::Power));
        h.set_window_focused(false);
        assert_eq!(bar(&h).open, Some(Panel::Power));
        h.set_window_focused(true);
        h.set_window_focused(false);
        assert_eq!((bar(&h).open, asked(&h)), (None, vec![tall.clone(), short.clone()]));
        // So does Escape.
        h.app_mut().send(Msg::Toggle(Panel::Power));
        h.key(Key::Escape, Modifiers::default());
        assert_eq!((bar(&h).open, asked(&h)), (None, vec![tall, short]));
    }

    #[test]
    fn a_panel_opened_and_put_away_is_said_to_have_happened() {
        let mut h = harness(OPEN);
        let (tx, rx) = std::sync::mpsc::channel();
        h.app().handle().shared.control.with(|c| c.watch(tx));
        for m in [Msg::Toggle(Panel::Calendar), Msg::Month(1), Msg::Toggle(Panel::Sound), Msg::Close] {
            h.app_mut().send(m);
        }
        let said: Vec<String> = rx.try_iter().map(|e| e.to_string()).collect();
        let told: Vec<bool> = [("opened", "calendar"), ("closed", "calendar"), ("opened", "sound"), ("closed", "sound")].iter().map(|(what, panel)| said.iter().any(|s| s.contains(&format!("bar.{what}")) && s.contains(panel))).collect();
        assert_eq!((said.len(), told), (4, vec![true; 4]), "{said:?}");
    }

    #[test]
    fn leaving_is_asked_about_first() {
        let mut h = harness(OPEN);
        h.app_mut().send(Msg::Toggle(Panel::Power));
        h.app_mut().send(Msg::Ask(Leave::LogOut));
        assert!(!asked(&h).iter().any(|(c, _)| c == "desktop.logout"));
        h.render(1.0);
        // Cancel goes back to the list, which is still open.
        h.app_mut().send(Msg::Toggle(Panel::Power));
        assert_eq!((bar(&h).open, bar(&h).asking), (Some(Panel::Power), None));
        h.app_mut().send(Msg::Ask(Leave::LogOut));
        h.app_mut().send(Msg::Leave(Leave::LogOut));
        assert_eq!(asked(&h), [("desktop.logout".to_owned(), vec![])]);
        // The other two are the system's to do, and it may refuse.
        for (way, verb) in [(Leave::Restart, "reboot"), (Leave::ShutDown, "poweroff")] {
            let (after, acts) = sample().step(&Msg::Ask(way));
            assert_eq!((after.asking, acts), (Some(way), vec![]));
            assert_eq!(after.step(&Msg::Leave(way)).1, [Act::Leave(verb)]);
            let refused = after.step(&Msg::Failed("Access denied".into())).0;
            assert_eq!((refused.asking, refused.error.as_deref()), (None, Some("Access denied")));
        }
    }

    #[test]
    fn the_sound_held_by_the_user_is_not_pulled_away() {
        let bar = sample().step(&Msg::Level(0.9)).0;
        let read = Reading { volume: Some(Volume { level: 0.4, muted: true }), ..Reading::default() };
        let bar = bar.step(&Msg::Read(read.clone())).0;
        assert_eq!(bar.reading.volume, Some(Volume { level: 0.9, muted: false }));
        let (bar, acts) = bar.step(&Msg::LevelSet);
        assert_eq!(acts, [Act::Sound(Volume { level: 0.9, muted: false })]);
        let (bar, acts) = bar.step(&Msg::Mute);
        assert_eq!((bar.reading.volume, acts), (Some(Volume { level: 0.9, muted: true }), vec![Act::Sound(Volume { level: 0.9, muted: true })]));
        // Let go, it is the system's word again.
        assert_eq!(bar.step(&Msg::Read(read.clone())).0.reading.volume, read.volume);
    }

    #[test]
    fn what_is_not_there_has_no_panel() {
        let mut bar = sample();
        bar.reading = Reading::default();
        bar.flows = vec![];
        for panel in Panel::ALL {
            let there = !matches!(panel, Panel::Sound | Panel::Battery | Panel::Flows);
            assert_eq!(bar.step(&Msg::Toggle(panel)).0.open, there.then_some(panel));
            assert_eq!(Panel::from_id(panel.id()), Some(panel));
        }
    }

    #[test]
    fn with_no_compositor_there_is_still_a_clock() {
        let mut h = harness(OPEN);
        h.app_mut().send(Msg::Toggle(Panel::Calendar));
        h.app_mut().send(Msg::Desk(Heard::Gone));
        assert_eq!((bar(&h).open, bar(&h).state.is_none()), (None, true));
        h.render(1.0);
        // Every month can be turned to, there and back.
        for by in [1; 14].into_iter().chain([-1; 14]) {
            h.app_mut().send(Msg::Toggle(Panel::Calendar));
            h.app_mut().send(Msg::Month(by));
            h.render(1.0);
            h.app_mut().send(Msg::Close);
        }
        assert_eq!(shortened("ab", 2), "ab");
        assert_eq!(shortened("abc", 2), "a…");
    }

    #[test]
    fn while_a_flow_runs_the_bar_shows_it_and_stops_one_or_all() {
        let bar = Bar::new();
        assert_eq!(bar.step(&Msg::Toggle(Panel::Flows)).0.open, None, "nothing running: no panel");
        let runs = vec![FlowRun { flow: "page".into(), title: "Read a page".into(), run: 3, waiting: true }, FlowRun { flow: "laps".into(), title: "Note my laps".into(), run: 1, waiting: false }];
        let (bar, _) = bar.step(&Msg::Flows(runs));
        assert_eq!(bar.status()["flows"], 2);
        let (bar, acts) = bar.step(&Msg::Toggle(Panel::Flows));
        assert_eq!(bar.open, Some(Panel::Flows));
        assert_eq!(acts, [Act::Desk("bar.height", vec![json!(OPEN)])]);
        assert_eq!(bar.step(&Msg::StopFlows(Some("page".into()))).1, [Act::StopFlows(Some("page".into()))]);
        assert_eq!(bar.step(&Msg::StopFlows(None)).1, [Act::StopFlows(None)]);
        // The runs gone: the panel goes with them.
        let (bar, acts) = bar.step(&Msg::Flows(vec![]));
        assert_eq!((bar.open, acts), (None, vec![Act::Desk("bar.height", vec![json!(BAR)])]));
        assert!(Panel::from_id("flows").is_some());
    }

}
