//! The window.

use std::collections::VecDeque;
use std::sync::atomic::Ordering::Relaxed;
use std::sync::mpsc::{Receiver, RecvTimeoutError};
use std::sync::Arc;
use std::time::{Duration, Instant};

use anyhow::anyhow;
use eframe::egui::{self, Align2, Color32, FontId, Pos2, Rect, RichText, Sense, Stroke, StrokeKind, Vec2};
use sounds_good_dsp::{Meters, Preset};

use crate::backend::{self, DeviceInfo, DeviceList};
use crate::background::{self, Claim, Command, Remote};
use crate::config::{Route, Settings, Surround};
use crate::diagnostics;
use crate::engine::Engine;
use crate::login;
use crate::profiles::{Automatic, Rule, Situation, TimeOfDay};
use crate::shared::{Shared, Status};
use crate::tray::{self, Tray, TrayState};

/// How much loudness history the graph shows.
const HISTORY: Duration = Duration::from_secs(30);
/// How often the meters are sampled for the graph and the window repainted.
const SAMPLE_INTERVAL: Duration = Duration::from_millis(50);
/// Settings are written this long after the last change.
const SAVE_DELAY: Duration = Duration::from_secs(1);
/// How long "Copied" stays up after copying the diagnostics.
const COPIED_NOTICE: Duration = Duration::from_secs(8);
/// How often a hidden window checks for things to do.
const HIDDEN_INTERVAL: Duration = Duration::from_millis(250);
/// Without a window (Linux), how often to save and update the tray icon.
const WINDOWLESS_INTERVAL: Duration = Duration::from_secs(1);
/// Closing the window hides it on Windows and macOS: the tray icon needs the
/// window's event loop to keep running. On Linux the window really closes,
/// and opens again when asked (Wayland has no hidden windows).
const HIDES_WINDOW: bool = cfg!(not(target_os = "linux"));
/// No audio blocks for this long means nothing is playing.
const IDLE_AFTER: Duration = Duration::from_millis(400);
/// How often the rules for automatic presets are checked.
const FOLLOW_INTERVAL: Duration = Duration::from_millis(500);
/// An app counts as playing for this long after it was last seen playing,
/// so that a pause between two songs does not switch the preset.
const APP_LINGER: Duration = Duration::from_secs(5);
/// Loudness range of the graph, LUFS.
const GRAPH_MIN: f32 = -60.0;
const GRAPH_MAX: f32 = 0.0;

const INPUT_COLOR: Color32 = Color32::from_rgb(140, 140, 150);
const OUTPUT_COLOR: Color32 = Color32::from_rgb(32, 160, 140);
const BOOST_COLOR: Color32 = Color32::from_rgb(32, 160, 140);
const CUT_COLOR: Color32 = Color32::from_rgb(214, 140, 40);
const OK_COLOR: Color32 = Color32::from_rgb(46, 160, 90);
const WARN_COLOR: Color32 = Color32::from_rgb(214, 160, 40);
const ERROR_COLOR: Color32 = Color32::from_rgb(210, 70, 60);

/// Runs the app until it is quit. With `background`, it starts processing
/// without showing the window (the login item does that).
pub fn run(settings: Settings, background: bool) -> anyhow::Result<()> {
    let (remote, commands) = Remote::new();
    let _instance = match background::claim(&remote) {
        Claim::AlreadyRunning => {
            log::info!("Sounds Good is already running; brought its window up");
            return Ok(());
        }
        Claim::First(listening) => listening,
    };
    // After an update unpacked into another folder, the login item would
    // still start the old copy.
    match login::follow_this_program() {
        Ok(true) => log::info!("the login item now starts this copy of Sounds Good"),
        Ok(false) => {}
        Err(e) => log::warn!("could not point the login item at this copy: {e:#}"),
    }

    let start = background || settings.autostart;
    let mut core = Core::new(settings, start);
    if !HIDES_WINDOW {
        core.start_tray(&remote);
    }

    let mut show = !background;
    let mut shown_before = false;
    loop {
        if show || HIDES_WINDOW {
            match window(&mut core, &remote, &commands, show) {
                Ok(Outcome::Background) if !HIDES_WINDOW => {
                    log::info!("window closed; still processing");
                }
                Ok(_) => break,
                // Opening it again failed: better keep processing than quit.
                // (Windows and macOS need the window for the icon, though.)
                Err(e) if !HIDES_WINDOW && (shown_before || background) => log::error!("{e:#}"),
                Err(e) => return Err(e),
            }
            show = false;
            shown_before = true;
        }
        // Linux, between windows.
        match commands.recv_timeout(WINDOWLESS_INTERVAL) {
            Ok(Command::Show) => show = true,
            Ok(Command::Quit) | Err(RecvTimeoutError::Disconnected) => break,
            Ok(command) => core.apply(command),
            Err(RecvTimeoutError::Timeout) => {}
        }
        core.tick();
    }
    core.shut_down();
    Ok(())
}

/// How a window ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Outcome {
    Quit,
    /// Closed, to keep processing without it.
    Background,
}

/// Opens the window and runs it until it closes. `visible` false starts it
/// hidden (Windows, macOS).
fn window(core: &mut Core, remote: &Remote, commands: &Receiver<Command>, visible: bool) -> anyhow::Result<Outcome> {
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default()
            .with_title("Sounds Good")
            .with_app_id("sounds-good")
            .with_icon(Arc::new(tray::window_icon()))
            .with_inner_size([440.0, 690.0])
            .with_min_inner_size([360.0, 420.0]),
        ..Default::default()
    };
    let mut outcome = Outcome::Quit;
    let result = eframe::run_native(
        "Sounds Good",
        options,
        Box::new(|cc| {
            remote.attach(Some(cc.egui_ctx.clone()));
            Ok(Box::new(App::new(core, remote, commands, &mut outcome, visible)))
        }),
    );
    remote.attach(None);
    result.map_err(|e| anyhow!("could not open the window: {e}"))?;
    Ok(outcome)
}

/// What lives as long as the program, with or without a window.
struct Core {
    settings: Settings,
    shared: Arc<Shared>,
    engine: Engine,
    unsaved_since: Option<Instant>,
    save_error: Option<String>,
    tray: Option<Tray>,
    /// What the tray icon shows now.
    tray_shows: Option<TrayState>,

    /// Automatic presets: the rule in force and the settings it gave.
    auto: Automatic,
    /// The situation the rules were last checked against.
    situation: Situation,
    followed_at: Option<Instant>,
    /// Apps seen playing lately, and when they were last seen.
    recent_apps: Vec<(String, Instant)>,
    /// The rules are on screen: show which apps are playing.
    rules_shown: bool,
}

impl Core {
    fn new(settings: Settings, start: bool) -> Self {
        let shared = Arc::new(Shared::new(&settings.params, settings.volume_db));
        let engine = Engine::new(shared.clone());
        let mut core = Self {
            settings,
            shared,
            engine,
            unsaved_since: None,
            save_error: None,
            tray: None,
            tray_shows: None,
            auto: Automatic::default(),
            situation: Situation::default(),
            followed_at: None,
            recent_apps: Vec::new(),
            rules_shown: false,
        };
        // Rules by time of day can apply from the start.
        core.follow();
        if start {
            core.engine.start(core.settings.clone());
        }
        core
    }

    /// The sound settings in force: an automatic preset's, or the user's.
    fn params(&self) -> &sounds_good_dsp::Params {
        self.auto.in_force(&self.settings.params)
    }

    fn params_mut(&mut self) -> &mut sounds_good_dsp::Params {
        self.auto.in_force_mut(&mut self.settings.params)
    }

    /// What is going on, as far as the rules ask.
    fn look_around(&mut self) -> Situation {
        let now = Instant::now();
        let whereabouts = self.shared.whereabouts();
        for app in whereabouts.apps.iter().flatten() {
            match self.recent_apps.iter_mut().find(|(name, _)| name == app) {
                Some(entry) => entry.1 = now,
                None => self.recent_apps.push((app.clone(), now)),
            }
        }
        self.recent_apps
            .retain(|(_, seen)| now.duration_since(*seen) < APP_LINGER);
        let apps = (whereabouts.apps.is_some() || !self.recent_apps.is_empty())
            .then(|| self.recent_apps.iter().map(|(name, _)| name.clone()).collect());
        Situation {
            output: whereabouts.output,
            apps,
            time: TimeOfDay::now(),
        }
    }

    /// Applies the rule that fits what is going on, if that changed.
    fn follow(&mut self) {
        if self.followed_at.is_some_and(|t| t.elapsed() < FOLLOW_INTERVAL) {
            return;
        }
        self.followed_at = Some(Instant::now());
        let wanted = self.settings.profiles.need_apps() || self.rules_shown;
        self.shared.apps_wanted.store(wanted, Relaxed);
        self.situation = self.look_around();
        if self
            .auto
            .follow(&self.settings.profiles, &self.situation, &self.settings.params)
        {
            self.shared.set_params(self.params());
        }
    }

    /// After the rules were changed: check them again now.
    fn rules_changed(&mut self) {
        self.mark_unsaved();
        self.followed_at = None;
        self.follow();
    }

    fn start_tray(&mut self, remote: &Remote) {
        if self.tray.is_none() {
            let state = self.tray_state();
            self.tray = Tray::start(remote.clone(), &state);
            self.tray_shows = Some(state);
        }
    }

    fn mark_unsaved(&mut self) {
        self.unsaved_since = Some(Instant::now());
    }

    fn params_changed(&mut self) {
        let sanitized = self.params().sanitized();
        *self.params_mut() = sanitized;
        self.auto.keep_shared_settings(&mut self.settings.params);
        self.shared.set_params(self.params());
        self.mark_unsaved();
    }

    fn save_now(&mut self) {
        self.unsaved_since = None;
        self.save_error = self.settings.save().err().map(|e| format!("{e:#}"));
    }

    /// Processing the sound, as opposed to switched off or stopped.
    fn is_processing(&self) -> bool {
        self.params().enabled && self.engine.is_running()
    }

    fn apply(&mut self, command: Command) {
        match command {
            Command::Toggle if self.is_processing() => {
                self.params_mut().enabled = false;
                self.params_changed();
            }
            Command::Toggle => {
                self.params_mut().enabled = true;
                self.params_changed();
                if !self.engine.is_running() {
                    self.engine.start(self.settings.clone());
                }
            }
            Command::Preset(preset) => {
                self.params_mut().apply_preset(preset);
                self.params_changed();
            }
            Command::Show | Command::Quit => {}
        }
        self.sync_tray();
    }

    fn tray_state(&self) -> TrayState {
        let preset = self.params().matching_preset();
        let automatic = if self.auto.rule().is_some() { " (automatic)" } else { "" };
        let status = match self.shared.status() {
            Status::Stopped => "Stopped".to_string(),
            Status::Starting => "Starting…".to_string(),
            Status::Error(message) => format!("{message}. Trying again…"),
            Status::NeedsUser(message) => needs_user_text(message),
            Status::Running(_) if !self.params().enabled => "Off".to_string(),
            Status::Running(_) => format!("On: {}{automatic}", preset.map_or("custom settings", |p| p.name())),
        };
        TrayState {
            on: self.is_processing(),
            preset,
            status,
        }
    }

    fn sync_tray(&mut self) {
        if self.tray.is_none() {
            return;
        }
        let state = self.tray_state();
        if self.tray_shows.as_ref() != Some(&state) {
            if let Some(tray) = self.tray.as_mut() {
                tray.update(&state);
            }
            self.tray_shows = Some(state);
        }
    }

    /// Housekeeping, with or without a window.
    fn tick(&mut self) {
        self.follow();
        if self.unsaved_since.is_some_and(|t| t.elapsed() >= SAVE_DELAY) {
            self.save_now();
        }
        self.sync_tray();
    }

    fn shut_down(&mut self) {
        self.save_now();
        self.engine.stop();
    }
}

/// One point of the loudness graph. `None` while nothing was playing.
type Sample = Option<(f32, f32)>;

/// Ring of the most recent loudness readings.
struct History {
    samples: VecDeque<Sample>,
    capacity: usize,
}

impl History {
    fn new() -> Self {
        let capacity = (HISTORY.as_millis() / SAMPLE_INTERVAL.as_millis()) as usize;
        Self {
            samples: VecDeque::with_capacity(capacity),
            capacity,
        }
    }

    fn push(&mut self, sample: Sample) {
        if self.samples.len() == self.capacity {
            self.samples.pop_front();
        }
        self.samples.push_back(sample);
    }

    /// Unbroken runs of readings as `(age in samples, value)` lists, for the
    /// input or the output trace. The newest reading has age 0.
    fn runs(&self, output: bool) -> Vec<Vec<(usize, f32)>> {
        let mut runs = Vec::new();
        let mut current = Vec::new();
        let len = self.samples.len();
        for (i, s) in self.samples.iter().enumerate() {
            match s {
                Some((input, out)) => current.push((len - 1 - i, if output { *out } else { *input })),
                None => {
                    if current.len() > 1 {
                        runs.push(std::mem::take(&mut current));
                    } else {
                        current.clear();
                    }
                }
            }
        }
        if current.len() > 1 {
            runs.push(current);
        }
        runs
    }
}

struct App<'a> {
    core: &'a mut Core,
    commands: &'a Receiver<Command>,
    outcome: &'a mut Outcome,

    history: History,
    last_sample: Instant,
    last_blocks: u64,
    last_block_change: Option<Instant>,

    devices: Option<Result<DeviceList, String>>,
    /// When the diagnostics were last copied, to say so for a while.
    copied_at: Option<Instant>,
    /// Whether the system starts the app at login, as last read.
    at_login: bool,
    login_error: Option<String>,

    /// The window is hidden (Windows, macOS): nothing to draw.
    hidden: bool,
    /// Hide the window in the first frame (eframe shows it after that frame).
    hide_at_start: bool,
    /// Quit was asked for: let the window close.
    quitting: bool,
    /// The window closes but the program goes on (Linux).
    closing_to_background: bool,
    /// macOS: whether the app was in front at the last look.
    #[cfg(target_os = "macos")]
    was_active: bool,
    /// Windows: setting up the route inside the audio engine.
    #[cfg(windows)]
    setup: crate::apo::setup::Setup,
    /// Windows: setting it up when the window opens.
    #[cfg(windows)]
    auto_setup: crate::apo::state::AutoSetup,
    /// Windows: whether the window was on screen at the last frame.
    #[cfg(windows)]
    on_screen: bool,
    /// Windows: the window's handle (`HWND`), for Windows' administrator
    /// prompt to come up in front of.
    #[cfg(windows)]
    window_handle: Option<isize>,
}

impl<'a> App<'a> {
    fn new(
        core: &'a mut Core,
        remote: &Remote,
        commands: &'a Receiver<Command>,
        outcome: &'a mut Outcome,
        visible: bool,
    ) -> Self {
        if HIDES_WINDOW {
            // Here the event loop runs, which the icon needs.
            core.start_tray(remote);
        }
        Self {
            core,
            commands,
            outcome,
            history: History::new(),
            last_sample: Instant::now(),
            last_blocks: 0,
            last_block_change: None,
            devices: None,
            copied_at: None,
            at_login: login::is_enabled(),
            login_error: None,
            hidden: false,
            hide_at_start: !visible,
            quitting: false,
            closing_to_background: false,
            #[cfg(target_os = "macos")]
            was_active: true,
            #[cfg(windows)]
            setup: Default::default(),
            #[cfg(windows)]
            auto_setup: Default::default(),
            #[cfg(windows)]
            on_screen: false,
            #[cfg(windows)]
            window_handle: None,
        }
    }

    fn route_changed(&mut self) {
        self.core.mark_unsaved();
        if self.core.engine.is_running() {
            self.core.engine.start(self.core.settings.clone());
        }
    }

    fn audio_is_flowing(&self) -> bool {
        self.last_block_change.is_some_and(|t| t.elapsed() < IDLE_AFTER)
    }

    /// Housekeeping done once per frame.
    fn tick(&mut self) {
        #[cfg(windows)]
        self.setup_tick();
        let blocks = self.core.shared.blocks.load(Relaxed);
        if blocks != self.last_blocks {
            self.last_blocks = blocks;
            self.last_block_change = Some(Instant::now());
        }
        if self.last_sample.elapsed() >= SAMPLE_INTERVAL {
            self.last_sample = Instant::now();
            let m = self.core.shared.meters();
            let sample =
                (self.audio_is_flowing() && m.input_lufs > GRAPH_MIN - 20.0).then_some((m.input_lufs, m.output_lufs));
            self.history.push(sample);
        }
    }

    fn devices(&mut self) -> &Result<DeviceList, String> {
        let route = self.core.settings.route;
        self.devices
            .get_or_insert_with(|| backend::list_devices(route).map_err(|e| format!("{e:#}")))
    }

    fn header(&mut self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.label(RichText::new("Sounds Good").size(24.0).strong());
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let mut on = self.core.params().enabled;
                if toggle(ui, &mut on)
                    .on_hover_text("Switch the processing on or off")
                    .changed()
                {
                    self.core.params_mut().enabled = on;
                    self.core.params_changed();
                }
                ui.label(if on { "On" } else { "Off" });
            });
        });

        let status = self.core.shared.status();
        let (color, text) = match &status {
            Status::Running(route) if self.audio_is_flowing() => (OK_COLOR, route.clone()),
            Status::Running(route) => (INPUT_COLOR, format!("{route} · nothing playing")),
            Status::Starting => (WARN_COLOR, "Starting…".to_string()),
            Status::Stopped => (INPUT_COLOR, "Stopped".to_string()),
            Status::Error(message) => (ERROR_COLOR, format!("{message}. Trying again…")),
            Status::NeedsUser(message) => (WARN_COLOR, message.clone()),
        };
        ui.horizontal_wrapped(|ui| {
            let (rect, _) = ui.allocate_exact_size(Vec2::splat(10.0), Sense::hover());
            ui.painter().circle_filled(rect.center(), 4.5, color);
            ui.label(text);
        });
        if matches!(status, Status::Running(_)) {
            let rate = self.core.shared.sample_rate.load(Relaxed);
            let dropouts = self.core.shared.dropouts.load(Relaxed);
            let mut facts = Vec::new();
            if rate > 0 {
                facts.push(format!("{:.1} kHz", rate as f32 / 1000.0));
            }
            if self.audio_is_flowing() {
                facts.push(format!("adds {} delay", self.core.shared.delay_text()));
            }
            if dropouts > 0 {
                facts.push(format!("{dropouts} dropouts"));
            }
            if !facts.is_empty() {
                ui.weak(facts.join(" · "));
            }
        }
    }

    fn presets(&mut self, ui: &mut egui::Ui) {
        let current = self.core.params().matching_preset();
        ui.columns(Preset::ALL.len(), |columns| {
            for (column, preset) in columns.iter_mut().zip(Preset::ALL) {
                let selected = current == Some(preset);
                let text = RichText::new(preset.name()).size(15.0);
                let button = egui::Button::new(text)
                    .selected(selected)
                    .min_size(Vec2::new(0.0, 34.0));
                let response = column
                    .vertical_centered_justified(|ui| ui.add(button))
                    .inner
                    .on_hover_text(preset.description());
                if response.clicked() {
                    self.core.params_mut().apply_preset(preset);
                    self.core.params_changed();
                }
            }
        });
        ui.weak(match current {
            Some(preset) => preset.description().to_string(),
            None => "Custom settings".to_string(),
        });
        if let Some((index, rule)) = self.core.auto.rule() {
            ui.horizontal_wrapped(|ui| {
                ui.spacing_mut().item_spacing.x = 0.0;
                ui.colored_label(OK_COLOR, "Automatic: ");
                ui.weak(format!(
                    "rule {} applies ({}). A preset picked now lasts until it stops applying.",
                    index + 1,
                    rule.conditions()
                ));
            });
        }
    }

    fn graph(&self, ui: &mut egui::Ui) {
        ui.horizontal(|ui| {
            ui.strong("Loudness");
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                legend(ui, OUTPUT_COLOR, "after");
                legend(ui, INPUT_COLOR, "before");
            });
        });
        let (response, painter) = ui.allocate_painter(Vec2::new(ui.available_width(), 130.0), Sense::hover());
        let rect = response.rect;
        let visuals = ui.visuals();
        painter.rect_filled(rect, 4.0, visuals.extreme_bg_color);

        let y_of = |lufs: f32| {
            let t = (lufs.clamp(GRAPH_MIN, GRAPH_MAX) - GRAPH_MIN) / (GRAPH_MAX - GRAPH_MIN);
            rect.bottom() - t * rect.height()
        };
        let grid = Stroke::new(1.0, visuals.weak_text_color().gamma_multiply(0.25));
        for level in [-50.0f32, -40.0, -30.0, -20.0, -10.0] {
            painter.hline(rect.x_range(), y_of(level), grid);
            painter.text(
                Pos2::new(rect.left() + 4.0, y_of(level) - 1.0),
                Align2::LEFT_BOTTOM,
                format!("{level:.0}"),
                FontId::proportional(10.0),
                visuals.weak_text_color(),
            );
        }
        // The level the leveler steers towards.
        let target = self.core.params().target_lufs;
        painter.hline(
            rect.x_range(),
            y_of(target),
            Stroke::new(1.0, OUTPUT_COLOR.gamma_multiply(0.5)),
        );

        let step = rect.width() / (self.history.capacity - 1) as f32;
        let clip = painter.with_clip_rect(rect);
        for (output, color, width) in [(false, INPUT_COLOR, 1.5), (true, OUTPUT_COLOR, 2.0)] {
            for run in self.history.runs(output) {
                let points: Vec<Pos2> = run
                    .iter()
                    .map(|&(age, lufs)| Pos2::new(rect.right() - age as f32 * step, y_of(lufs)))
                    .collect();
                clip.line(points, Stroke::new(width, color));
            }
        }
        painter.text(
            Pos2::new(rect.right() - 4.0, rect.top() + 3.0),
            Align2::RIGHT_TOP,
            "LUFS · last 30 s",
            FontId::proportional(10.0),
            visuals.weak_text_color(),
        );
    }

    fn gain_meters(&self, ui: &mut egui::Ui) {
        let m = if self.audio_is_flowing() {
            self.core.shared.meters()
        } else {
            Meters::default()
        };
        let width = (ui.available_width() - 190.0).max(80.0);
        egui::Grid::new("gain-meters")
            .num_columns(3)
            .spacing([10.0, 6.0])
            .show(ui, |ui| {
                let dialogue = if m.speech {
                    RichText::new("Dialogue").color(OK_COLOR)
                } else {
                    RichText::new("Dialogue")
                };
                ui.label(dialogue)
                    .on_hover_text("Lights up while someone speaks. The bar shows how much the speech range is raised");
                boost_bar(ui, width, m.dialogue_boost_db, 12.0);
                ui.monospace(format!("{:+5.1} dB", m.dialogue_boost_db));
                ui.end_row();

                ui.label("Leveler")
                    .on_hover_text("Slow volume riding: lifts quiet scenes, lowers loud ones");
                centered_bar(ui, width, m.leveler_gain_db, 24.0);
                ui.monospace(format!("{:+5.1} dB", m.leveler_gain_db));
                ui.end_row();

                ui.label("Compressor").on_hover_text("Catches sudden loud moments");
                reduction_bar(ui, width, m.compressor_gain_db, 18.0);
                ui.monospace(format!("{:5.1} dB", m.compressor_gain_db));
                ui.end_row();

                ui.label("Limiter").on_hover_text("Stops peaks at the ceiling");
                reduction_bar(ui, width, m.limiter_gain_db, 18.0);
                ui.monospace(format!("{:5.1} dB", m.limiter_gain_db));
                ui.end_row();
            });
    }

    fn main_controls(&mut self, ui: &mut egui::Ui) {
        ui.spacing_mut().slider_width = (ui.available_width() - 190.0).max(120.0);
        egui::Grid::new("main-controls")
            .num_columns(2)
            .spacing([10.0, 8.0])
            .show(ui, |ui| {
                ui.label("Volume");
                let mut volume = self.core.settings.volume_db;
                if ui
                    .add(
                        egui::Slider::new(&mut volume, -40.0..=0.0)
                            .suffix(" dB")
                            .fixed_decimals(0),
                    )
                    .changed()
                {
                    self.core.settings.volume_db = volume;
                    self.core.shared.set_volume_db(volume);
                    self.core.mark_unsaved();
                }
                ui.end_row();

                ui.label("Loudness")
                    .on_hover_text("The level everything is brought towards. Raise it if things are too quiet overall");
                let mut target = self.core.params().target_lufs;
                if ui
                    .add(
                        egui::Slider::new(&mut target, -32.0..=-10.0)
                            .suffix(" LUFS")
                            .fixed_decimals(0),
                    )
                    .changed()
                {
                    self.core.params_mut().target_lufs = target;
                    self.core.params_changed();
                }
                ui.end_row();
            });
    }

    fn advanced(&mut self, ui: &mut egui::Ui) {
        struct Row<'a> {
            label: &'a str,
            hint: &'a str,
            range: std::ops::RangeInclusive<f32>,
            suffix: &'a str,
            decimals: usize,
            log: bool,
        }
        fn row(ui: &mut egui::Ui, value: &mut f32, r: Row<'_>) -> bool {
            ui.label(r.label).on_hover_text(r.hint);
            let changed = ui
                .add(
                    egui::Slider::new(value, r.range)
                        .suffix(r.suffix)
                        .fixed_decimals(r.decimals)
                        .logarithmic(r.log),
                )
                .changed();
            ui.end_row();
            changed
        }

        let mut p = *self.core.params();
        let mut changed = false;
        ui.spacing_mut().slider_width = (ui.available_width() - 250.0).max(100.0);
        egui::Grid::new("advanced")
            .num_columns(2)
            .spacing([10.0, 6.0])
            .show(ui, |ui| {
                changed |= row(
                    ui,
                    &mut p.dialogue_boost_db,
                    Row {
                        label: "Dialogue boost",
                        hint: "While someone speaks, raises the speech range in the centre of the sound \
                               (or the centre channel) and lowers the rest a little. 0 switches it off",
                        range: 0.0..=12.0,
                        suffix: " dB",
                        decimals: 1,
                        log: false,
                    },
                );
                ui.label("Follow the dialogue").on_hover_text(
                    "Keeps dialogue at the loudness setting and does not turn up the quiet music, \
                     ambience and room tone between lines",
                );
                changed |= ui.checkbox(&mut p.speech_leveling, "").changed();
                ui.end_row();
                ui.add_enabled_ui(p.speech_leveling, |ui| {
                    ui.label("Effects above dialogue").on_hover_text(
                        "How far above the loudness setting loud music and effects between lines are \
                         brought to. 0 brings them to the level of the dialogue",
                    );
                });
                changed |= ui
                    .add_enabled(
                        p.speech_leveling,
                        egui::Slider::new(&mut p.effects_headroom_db, 0.0..=12.0)
                            .suffix(" dB")
                            .fixed_decimals(0),
                    )
                    .changed();
                ui.end_row();

                let mut amount = p.leveler_amount * 100.0;
                changed |= row(
                    ui,
                    &mut amount,
                    Row {
                        label: "Leveling",
                        hint: "How much of the difference between quiet and loud is removed",
                        range: 0.0..=100.0,
                        suffix: " %",
                        decimals: 0,
                        log: false,
                    },
                );
                p.leveler_amount = amount / 100.0;
                changed |= row(
                    ui,
                    &mut p.max_boost_db,
                    Row {
                        label: "Most boost",
                        hint: "Limit on how far quiet scenes are turned up",
                        range: 0.0..=36.0,
                        suffix: " dB",
                        decimals: 0,
                        log: false,
                    },
                );
                changed |= row(
                    ui,
                    &mut p.max_cut_db,
                    Row {
                        label: "Most cut",
                        hint: "Limit on how far loud scenes are turned down",
                        range: 0.0..=36.0,
                        suffix: " dB",
                        decimals: 0,
                        log: false,
                    },
                );
                changed |= row(
                    ui,
                    &mut p.leveler_attack_s,
                    Row {
                        label: "Turn down in",
                        hint: "How quickly a loud scene is turned down",
                        range: 0.05..=5.0,
                        suffix: " s",
                        decimals: 2,
                        log: true,
                    },
                );
                changed |= row(
                    ui,
                    &mut p.leveler_release_s,
                    Row {
                        label: "Turn up in",
                        hint: "How quickly a quiet scene is turned up",
                        range: 0.2..=20.0,
                        suffix: " s",
                        decimals: 1,
                        log: true,
                    },
                );
                changed |= row(
                    ui,
                    &mut p.leveler_hold_s,
                    Row {
                        label: "Wait before turning up",
                        hint: "Bridges the gaps between words",
                        range: 0.0..=5.0,
                        suffix: " s",
                        decimals: 2,
                        log: false,
                    },
                );
                changed |= row(
                    ui,
                    &mut p.gate_lufs,
                    Row {
                        label: "Ignore below",
                        hint: "Quieter than this counts as silence and is not turned up",
                        range: -80.0..=-35.0,
                        suffix: " LUFS",
                        decimals: 0,
                        log: false,
                    },
                );
                changed |= row(
                    ui,
                    &mut p.comp_threshold_db,
                    Row {
                        label: "Compressor starts",
                        hint: "How far above the loudness setting the compressor starts working",
                        range: 0.0..=18.0,
                        suffix: " dB",
                        decimals: 0,
                        log: false,
                    },
                );
                changed |= row(
                    ui,
                    &mut p.comp_ratio,
                    Row {
                        label: "Compressor ratio",
                        hint: "1 switches the compressor off",
                        range: 1.0..=10.0,
                        suffix: " : 1",
                        decimals: 1,
                        log: false,
                    },
                );
                changed |= row(
                    ui,
                    &mut p.ceiling_db,
                    Row {
                        label: "Peak ceiling",
                        hint: "Peaks never go above this",
                        range: -12.0..=0.0,
                        suffix: " dBFS",
                        decimals: 1,
                        log: false,
                    },
                );
                changed |= row(
                    ui,
                    &mut p.lookahead_ms,
                    Row {
                        label: "Look-ahead",
                        hint: "Lets the limiter act smoothly. This is the delay the processing adds",
                        range: 0.0..=sounds_good_dsp::MAX_LOOKAHEAD_MS,
                        suffix: " ms",
                        decimals: 1,
                        log: false,
                    },
                );
            });
        if changed {
            *self.core.params_mut() = p;
            self.core.params_changed();
        }
    }

    fn routing(&mut self, ui: &mut egui::Ui) {
        let mut start = false;
        let before = self.core.settings.clone();

        egui::Grid::new("routing")
            .num_columns(2)
            .spacing([10.0, 8.0])
            .show(ui, |ui| {
                ui.label("Method");
                let mut routes = vec![Route::Auto];
                routes.extend(backend::available_routes());
                let label = |route: Route| match route {
                    Route::Auto => format!("Automatic ({})", backend::resolve(Route::Auto).label()),
                    other => other.label().to_string(),
                };
                egui::ComboBox::from_id_salt("route")
                    .selected_text(label(self.core.settings.route))
                    .width(230.0)
                    .show_ui(ui, |ui| {
                        for route in routes {
                            ui.selectable_value(&mut self.core.settings.route, route, label(route));
                        }
                    });
                ui.end_row();

                let concrete = backend::resolve(self.core.settings.route);
                let (outputs, captures, error) = match self.devices() {
                    Ok(list) => (list.outputs.clone(), list.captures.clone(), None),
                    Err(e) => (Vec::new(), Vec::new(), Some(e.clone())),
                };

                if concrete == Route::Devices {
                    ui.label("Capture from");
                    device_picker(ui, "capture", &mut self.core.settings.capture_device, &captures);
                    ui.end_row();
                }
                if concrete == Route::Apo {
                    #[cfg(windows)]
                    self.setup_devices(ui);
                } else {
                    ui.label("Play on");
                    device_picker(ui, "output", &mut self.core.settings.output_device, &outputs);
                    ui.end_row();
                }

                if let Some(error) = error {
                    ui.label("");
                    ui.colored_label(ERROR_COLOR, error);
                    ui.end_row();
                }

                if concrete == Route::PipeWire {
                    ui.label("");
                    ui.checkbox(
                        &mut self.core.settings.make_default,
                        "Make it the default output while running",
                    );
                    ui.end_row();
                    ui.label("Surround sound").on_hover_text(
                        "With surround, the device takes 5.1 and 7.1 from players, so the dialogue \
                         arrives on its own centre channel instead of already mixed into the sides. \
                         Stereo passes through unchanged.",
                    );
                    egui::ComboBox::from_id_salt("surround")
                        .selected_text(self.core.settings.surround.label())
                        .width(230.0)
                        .show_ui(ui, |ui| {
                            for mode in Surround::ALL {
                                ui.selectable_value(&mut self.core.settings.surround, mode, mode.label());
                            }
                        });
                    ui.end_row();
                }
                if concrete == Route::Devices {
                    ui.label("Safety buffer").on_hover_text(
                        "Extra buffering between the two devices. Raise it if you hear dropouts, \
                         lower it for less delay",
                    );
                    ui.add(
                        egui::Slider::new(&mut self.core.settings.safety_ms, 0.0..=40.0)
                            .suffix(" ms")
                            .fixed_decimals(0),
                    );
                    ui.end_row();
                }

                ui.label("");
                ui.horizontal(|ui| {
                    if ui.button("Refresh devices").clicked() {
                        self.devices = None;
                        #[cfg(windows)]
                        self.setup.refresh();
                    }
                    if self.core.engine.is_running() {
                        if ui.button("Stop").clicked() {
                            self.core.engine.stop();
                        }
                    } else if ui.button("Start").clicked() {
                        start = true;
                    }
                });
                ui.end_row();
            });

        match backend::resolve(self.core.settings.route) {
            Route::Devices => {
                ui.add_space(4.0);
                ui.weak(
                    "Send your system's sound to a virtual or unused output device, pick that under \
                     \"Capture from\", and pick your speakers or headphones under \"Play on\".",
                );
                if backend::available_routes().contains(&Route::Apo) {
                    ui.weak(
                        "Or choose \"Inside Windows' audio engine\" above: no virtual device, and about \
                         1.5 ms of delay instead of more than 100.",
                    );
                }
            }
            #[cfg(windows)]
            Route::Apo => self.setup_notes(ui),
            _ => {}
        }

        if self.core.settings.route != before.route {
            // Device ids belong to a route.
            self.devices = None;
            self.core.settings.capture_device = None;
            self.core.settings.output_device = None;
        }
        let routing_changed = self.core.settings.route != before.route
            || self.core.settings.capture_device != before.capture_device
            || self.core.settings.output_device != before.output_device
            || self.core.settings.make_default != before.make_default
            || self.core.settings.surround != before.surround
            || self.core.settings.safety_ms != before.safety_ms;
        if routing_changed {
            self.route_changed();
        }
        if start {
            self.core.engine.start(self.core.settings.clone());
        }
    }
}

impl App<'_> {
    fn automatic(&mut self, ui: &mut egui::Ui) {
        self.core.rules_shown = true;
        let mut outputs: Vec<String> = match self.devices() {
            Ok(list) => list.outputs.iter().map(|d| d.name.clone()).collect(),
            Err(_) => Vec::new(),
        };
        let situation = self.core.situation.clone();
        if let Some(output) = &situation.output {
            if !outputs.contains(output) {
                outputs.insert(0, output.clone());
            }
        }
        let active = self.core.auto.rule().map(|(i, _)| i);
        let mut profiles = self.core.settings.profiles.clone();

        ui.checkbox(&mut profiles.enabled, "Pick presets automatically");
        ui.weak(
            "By the device the sound plays on, the app playing and the time of day. The first rule whose \
             conditions all hold picks the preset; when none does, your own choice applies.",
        );
        ui.add_space(4.0);
        let mut remove = None;
        let mut swap = None;
        let count = profiles.rules.len();
        ui.add_enabled_ui(profiles.enabled, |ui| {
            for (i, rule) in profiles.rules.iter_mut().enumerate() {
                ui.push_id(i, |ui| {
                    egui::Frame::group(ui.style()).show(ui, |ui| {
                        ui.horizontal(|ui| {
                            ui.label(format!("{}.", i + 1));
                            egui::ComboBox::from_id_salt("preset")
                                .selected_text(rule.preset.name())
                                .show_ui(ui, |ui| {
                                    for preset in Preset::ALL {
                                        ui.selectable_value(&mut rule.preset, preset, preset.name());
                                    }
                                });
                            if active == Some(i) {
                                ui.colored_label(OK_COLOR, "applies now");
                            }
                            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                                if ui.small_button("×").on_hover_text("Remove this rule").clicked() {
                                    remove = Some(i);
                                }
                                if ui
                                    .add_enabled(i + 1 < count, egui::Button::new("Later").small())
                                    .on_hover_text("Try this rule after the next one")
                                    .clicked()
                                {
                                    swap = Some(i);
                                }
                                if ui
                                    .add_enabled(i > 0, egui::Button::new("Earlier").small())
                                    .on_hover_text("Try this rule before the one above")
                                    .clicked()
                                {
                                    swap = Some(i - 1);
                                }
                            });
                        });
                        rule_conditions(ui, rule, &outputs, &situation);
                    });
                });
            }
            if ui
                .button("Add a rule")
                .on_hover_text("Starts as \"this preset on this device\"; change it from there")
                .clicked()
            {
                let preset = self.core.params().matching_preset().unwrap_or(Preset::Gentle);
                profiles.rules.push(Rule {
                    output: situation.output.clone(),
                    ..Rule::new(preset)
                });
            }
        });
        if let Some(i) = remove {
            profiles.rules.remove(i);
        }
        if let Some(i) = swap {
            profiles.rules.swap(i, i + 1);
        }

        ui.add_space(4.0);
        let mut now = Vec::new();
        if let Some(time) = situation.time {
            now.push(time.to_string());
        }
        if let Some(output) = &situation.output {
            now.push(format!("playing on {output}"));
        }
        match &situation.apps {
            Some(apps) if apps.is_empty() => now.push("no app playing".to_string()),
            Some(apps) => now.push(format!("playing: {}", apps.join(", "))),
            None if self.core.engine.is_running() => {
                now.push("this way of routing cannot tell which apps are playing".to_string());
            }
            None => {}
        }
        if !now.is_empty() {
            ui.weak(format!("Now: {}", now.join(" · ")));
        }

        if profiles != self.core.settings.profiles {
            self.core.settings.profiles = profiles;
            self.core.rules_changed();
        }
    }

    fn help(&mut self, ui: &mut egui::Ui) {
        let repository = env!("CARGO_PKG_REPOSITORY");
        ui.horizontal_wrapped(|ui| {
            if ui
                .button("Copy diagnostics")
                .on_hover_text("Puts a report of the system, the route, the devices, the settings and the recent log on the clipboard")
                .clicked()
            {
                let report = diagnostics::report(&self.core.settings, Some(&self.core.shared));
                ui.ctx().copy_text(report);
                self.copied_at = Some(Instant::now());
            }
            if self.copied_at.is_some_and(|t| t.elapsed() < COPIED_NOTICE) {
                ui.colored_label(OK_COLOR, "Copied");
            }
        });
        ui.weak(
            "Paste it into your report. Look it over first: the names of your devices are in it, \
             and those can contain your name.",
        );
        ui.add_space(4.0);
        ui.hyperlink_to(
            "Report a problem",
            format!("{repository}/issues/new?template=bug_report.yml"),
        );
        ui.hyperlink_to(
            "Tell us how it works on your computer",
            format!("{repository}/issues/new?template=hardware_report.yml"),
        )
        .on_hover_text("It has not been tried on many real computers yet; every report helps");
        ui.add_space(4.0);
        ui.weak(format!("Sounds Good {}", env!("CARGO_PKG_VERSION")));
        ui.weak("Speech detection: Silero VAD, © Silero Team, MIT licence");
    }
}

impl App<'_> {
    fn startup(&mut self, ui: &mut egui::Ui) {
        let settings = &mut self.core.settings;
        let mut changed = ui
            .checkbox(&mut settings.autostart, "Start processing when the app opens")
            .changed();
        changed |= ui
            .checkbox(&mut settings.keep_running, "Keep processing when the window is closed")
            .on_hover_text(self.core.reopen_hint())
            .changed();
        if changed {
            self.core.mark_unsaved();
        }
        if login::SUPPORTED {
            let mut at_login = self.at_login;
            if ui
                .checkbox(&mut at_login, "Start at login, in the background")
                .on_hover_text("Processing starts when you log in; the window stays closed until you open it")
                .changed()
            {
                self.login_error = login::set(at_login).err().map(|e| format!("{e:#}"));
                self.at_login = login::is_enabled();
            }
            if let Some(error) = &self.login_error {
                ui.colored_label(ERROR_COLOR, error);
            }
        }
        if self.core.settings.keep_running {
            ui.weak(self.core.reopen_hint());
        }
        ui.add_space(4.0);
        if ui.button("Quit Sounds Good").clicked() {
            self.quit(ui.ctx());
        }
    }

    fn show(&mut self, ctx: &egui::Context) {
        #[cfg(target_os = "macos")]
        background::app::unhide();
        if self.hidden {
            self.hidden = false;
            ctx.send_viewport_cmd(egui::ViewportCommand::Visible(true));
        }
        if ctx.input(|i| i.viewport().minimized == Some(true)) {
            ctx.send_viewport_cmd(egui::ViewportCommand::Minimized(false));
        }
        ctx.send_viewport_cmd(egui::ViewportCommand::Focus);
        ctx.request_repaint();
    }

    fn hide(&mut self, ctx: &egui::Context) {
        self.hidden = true;
        ctx.send_viewport_cmd(egui::ViewportCommand::Visible(false));
        #[cfg(windows)]
        {
            self.on_screen = false;
            self.auto_setup.pass();
        }
        #[cfg(target_os = "macos")]
        {
            background::app::hide();
            // Still counts as in front until macOS has moved on.
            self.was_active = true;
        }
    }

    fn quit(&mut self, ctx: &egui::Context) {
        self.quitting = true;
        *self.outcome = Outcome::Quit;
        ctx.send_viewport_cmd(egui::ViewportCommand::Close);
    }

    fn close_requested(&mut self, ctx: &egui::Context) {
        if self.quitting {
            return;
        }
        if !self.core.settings.keep_running {
            *self.outcome = Outcome::Quit;
        } else if HIDES_WINDOW {
            ctx.send_viewport_cmd(egui::ViewportCommand::CancelClose);
            self.hide(ctx);
            self.core.save_now();
        } else {
            *self.outcome = Outcome::Background;
            self.closing_to_background = true;
        }
    }
}

impl Core {
    /// Where the window can be found again once closed.
    fn reopen_hint(&self) -> &'static str {
        let tray = self.tray.as_ref().is_some_and(|t| t.is_shown());
        match (cfg!(target_os = "macos"), cfg!(windows), tray) {
            (true, _, _) => "Closed, it stays in the menu bar and the Dock.",
            (_, true, true) => "Closed, it stays in the notification area by the clock (perhaps behind the ^ arrow).",
            (_, _, true) => "Closed, it stays as an icon in the panel; click it to open the window again.",
            _ => "Your desktop shows no icons for apps in its panel: to get the window back, open Sounds Good again.",
        }
    }
}

impl eframe::App for App<'_> {
    /// Runs every frame, and also while the window is hidden.
    fn logic(&mut self, ctx: &egui::Context, _frame: &mut eframe::Frame) {
        if std::mem::take(&mut self.hide_at_start) {
            self.hide(ctx);
        }
        while let Ok(command) = self.commands.try_recv() {
            match command {
                Command::Show => self.show(ctx),
                Command::Quit => self.quit(ctx),
                other => self.core.apply(other),
            }
        }
        if ctx.input(|i| i.viewport().close_requested()) {
            self.close_requested(ctx);
        }
        #[cfg(target_os = "macos")]
        {
            // Brought to the front while hidden: its Dock icon was clicked,
            // or it was opened again.
            let active = background::app::is_active();
            if self.hidden && active && !self.was_active {
                self.show(ctx);
            }
            self.was_active = active;
        }
        self.core.tick();
        ctx.request_repaint_after(if self.hidden { HIDDEN_INTERVAL } else { SAMPLE_INTERVAL });
    }

    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        self.core.rules_shown = false;
        if self.hidden {
            return;
        }
        #[cfg(windows)]
        self.on_screen(_frame);
        self.tick();

        egui::CentralPanel::default().show(ui, |ui| {
            egui::ScrollArea::vertical().auto_shrink([false, false]).show(ui, |ui| {
                self.header(ui);
                #[cfg(windows)]
                self.setup_card(ui);
                ui.add_space(10.0);
                self.presets(ui);
                ui.add_space(12.0);
                self.graph(ui);
                ui.add_space(10.0);
                self.gain_meters(ui);
                ui.add_space(10.0);
                ui.separator();
                ui.add_space(6.0);
                self.main_controls(ui);
                ui.add_space(8.0);
                egui::CollapsingHeader::new("Fine tuning").show(ui, |ui| self.advanced(ui));
                egui::CollapsingHeader::new("Automatic presets").show(ui, |ui| self.automatic(ui));
                egui::CollapsingHeader::new("Devices and routing").show(ui, |ui| self.routing(ui));
                egui::CollapsingHeader::new("Startup and background").show(ui, |ui| self.startup(ui));
                egui::CollapsingHeader::new("Help").show(ui, |ui| self.help(ui));
                if let Some(error) = &self.core.save_error {
                    ui.add_space(6.0);
                    ui.colored_label(ERROR_COLOR, format!("Could not save settings: {error}"));
                }
                if self.core.settings.keep_running {
                    ui.add_space(6.0);
                    ui.horizontal_wrapped(|ui| {
                        ui.weak("Closing this window keeps the sound processed.");
                        if ui.small_button("Quit").clicked() {
                            self.quit(ui.ctx());
                        }
                    });
                }
            });
        });
    }

    fn on_exit(&mut self, _gl: Option<&eframe::glow::Context>) {
        self.core.save_now();
        // Also reached when macOS ends the program from its app menu, with
        // nothing run after it.
        if !self.closing_to_background {
            self.core.engine.stop();
        }
    }
}

/// Windows: setting up the route inside the audio engine.
#[cfg(windows)]
impl App<'_> {
    /// Notices when an action ended, and starts the route again with what
    /// it changed.
    fn setup_tick(&mut self) {
        use crate::apo::setup::Action;

        let Some(report) = self.setup.finished() else {
            return;
        };
        let (action, ok) = (report.action.clone(), report.ok);
        self.devices = None;
        backend::forget_automatic();
        // Removed by the person, the component is set up again only when
        // they ask; declined, or failed, it is not tried again by itself.
        let removed = match (&action, ok) {
            (_, false) => {
                self.auto_setup.hold_back();
                None
            }
            (Action::Install(_), true) => Some(false),
            (Action::Uninstall(devices), true) if devices.is_empty() => Some(true),
            (Action::Uninstall(_), true) => None,
        };
        if let Some(removed) = removed.filter(|r| *r != self.core.settings.apo_removed) {
            self.core.settings.apo_removed = removed;
            self.core.mark_unsaved();
        }
        if self.core.engine.is_running() || ok {
            self.core.engine.start(self.core.settings.clone());
        }
    }

    /// Notices the window coming on screen (for setting up when it opens),
    /// and its handle.
    fn on_screen(&mut self, frame: &eframe::Frame) {
        if !self.on_screen {
            self.on_screen = true;
            self.auto_setup.shown(Instant::now());
        }
        if self.window_handle.is_none() {
            use raw_window_handle::{HasWindowHandle, RawWindowHandle};
            self.window_handle = frame.window_handle().ok().and_then(|handle| match handle.as_raw() {
                RawWindowHandle::Win32(window) => Some(window.hwnd.get()),
                _ => None,
            });
        }
    }

    /// What the user has to do for the sound to be processed, under the
    /// status line; nothing when all is well.
    fn setup_card(&mut self, ui: &mut egui::Ui) {
        use crate::apo::setup::Action;
        use crate::apo::state::{AutoStep, Need};
        use crate::apo::system;

        let resolved = backend::resolve(self.core.settings.route);
        // Someone still on the cable, who has not chosen it: tell them.
        let offer = resolved == Route::Devices
            && self.core.settings.route == Route::Auto
            && backend::available_routes().contains(&Route::Apo);
        if resolved != Route::Apo && !offer {
            self.auto_setup.pass();
            return;
        }
        let need = if offer { None } else { Some(self.setup.need()) };

        // The window just opened, and the component is missing or from
        // another version: set it up (Windows asks the person).
        let step = match (&need, self.setup.busy()) {
            (Some(need), None) => self
                .auto_setup
                .step(need, self.core.settings.apo_removed, Instant::now()),
            (None, _) => {
                self.auto_setup.pass();
                AutoStep::Nothing
            }
            (Some(_), Some(_)) => AutoStep::Nothing,
        };
        match step {
            AutoStep::Start => self.setup.start(Action::Install(Vec::new()), self.window_handle),
            AutoStep::Soon(wait) => ui.ctx().request_repaint_after(wait),
            AutoStep::Nothing => {}
        }
        let about_to = matches!(step, AutoStep::Soon(_)).then(|| Action::Install(Vec::new()));
        if let Some(action) = self.setup.busy().cloned().or(about_to) {
            let text = match (&action, &need) {
                (Action::Install(devices), Some(Need::Install)) if devices.is_empty() => {
                    "Setting up Sounds Good inside Windows' audio engine, which is needed once. Windows \
                     asks for permission, then restarts its sound for a moment."
                        .to_string()
                }
                (Action::Install(devices), Some(Need::Update)) if devices.is_empty() => {
                    "Putting this version's part in Windows' audio engine in place. Windows asks for \
                     permission, then restarts its sound for a moment."
                        .to_string()
                }
                (action, _) => format!(
                    "{} Windows asks for permission, then restarts its sound for a moment.",
                    action.doing()
                ),
            };
            card(ui, None, |ui| {
                ui.horizontal_wrapped(|ui| {
                    ui.spinner();
                    ui.label(text);
                });
            });
            return;
        }
        let failed = self.setup.last.as_ref().filter(|r| !r.ok).map(|r| r.text.clone());
        let failed = failed.as_deref();
        let mut start = None;
        let mut open_settings = false;
        match &need {
            None => card(ui, failed, |ui| {
                ui.label(RichText::new("Less delay, and no cable").strong());
                ui.label(
                    "Sounds Good can now work inside Windows' audio engine: about 1.5 ms of delay \
                     instead of more than 100, without the virtual cable.",
                );
                if ui
                    .button("Set it up")
                    .on_hover_text("Windows asks for permission")
                    .clicked()
                {
                    start = Some(Action::Install(Vec::new()));
                }
            }),
            Some(Need::Nothing) if failed.is_none() => {}
            Some(Need::Nothing) => card(ui, failed, |_| {}),
            Some(Need::Unsupported(why)) => card(ui, failed, |ui| {
                ui.colored_label(
                    WARN_COLOR,
                    format!(
                        "Sounds Good cannot work inside Windows' audio engine here: {why}. Under \
                         \"Devices and routing\", choose \"Between two devices\" instead."
                    ),
                );
            }),
            Some(Need::Install) => card(ui, failed, |ui| {
                ui.label(RichText::new("One more step").strong());
                ui.label(
                    "Sounds Good works inside Windows' audio engine, where it is set up once; until \
                     then, the sound is not processed. Windows asks for permission.",
                );
                if ui.button("Set it up").clicked() {
                    start = Some(Action::Install(Vec::new()));
                }
            }),
            Some(Need::Update) => card(ui, failed, |ui| {
                ui.label("This version of Sounds Good comes with a new version of its part in Windows' audio engine.");
                if ui
                    .button("Update it")
                    .on_hover_text("Windows asks for permission")
                    .clicked()
                {
                    start = Some(Action::Install(Vec::new()));
                }
            }),
            Some(Need::Device { id, name, problem }) => card(ui, failed, |ui| {
                ui.label(format!("{problem}, which Windows plays on now."));
                if ui
                    .button(format!("Set it up for {name}"))
                    .on_hover_text("Windows asks for permission")
                    .clicked()
                {
                    start = Some(Action::Install(vec![id.clone()]));
                }
            }),
            Some(Need::Cable { name }) => card(ui, failed, |ui| {
                ui.label(format!(
                    "Windows plays on {name}, the virtual cable Sounds Good used before, so nothing \
                     you hear goes through it. Choose your speakers or headphones as Windows' output."
                ));
                if ui.button("Open sound settings").clicked() {
                    open_settings = true;
                }
            }),
        }
        if open_settings {
            system::open_sound_settings();
        }
        if let Some(action) = start {
            self.setup.start(action, self.window_handle);
        }
    }

    /// The output devices and where the route is set up, in the routing
    /// grid.
    fn setup_devices(&mut self, ui: &mut egui::Ui) {
        use crate::apo::setup::Action;

        let status = self.setup.status().cloned().map_err(str::to_string);
        let busy = self.setup.busy().is_some();
        let mut start = None;
        ui.label("Output devices").on_hover_text(
            "Windows chooses where the sound plays; Sounds Good processes it on each device it is set up on",
        );
        ui.vertical(|ui| match &status {
            Err(e) => {
                ui.colored_label(ERROR_COLOR, e);
            }
            Ok(status) if status.devices.is_empty() => {
                ui.weak("No output devices");
            }
            Ok(status) => {
                for device in &status.devices {
                    ui.horizontal_wrapped(|ui| {
                        let mut name = RichText::new(&device.endpoint.name);
                        if device.endpoint.is_default {
                            name = name.strong();
                        }
                        ui.label(name);
                        let (color, state) = match device.problem() {
                            None => (OK_COLOR, "set up".to_string()),
                            Some(_) if device.enhancements_off => (WARN_COLOR, "enhancements off".into()),
                            Some(_) if device.is_removable() => (WARN_COLOR, "taken out by a driver update".into()),
                            Some(_) => (INPUT_COLOR, "not set up".into()),
                        };
                        ui.colored_label(color, state);
                        ui.add_enabled_ui(!busy, |ui| {
                            if !device.is_ready() && ui.small_button("Set up").clicked() {
                                start = Some(Action::Install(vec![device.endpoint.id.clone()]));
                            }
                            if device.is_removable() && ui.small_button("Remove").clicked() {
                                start = Some(Action::Uninstall(vec![device.endpoint.id.clone()]));
                            }
                        });
                    });
                }
            }
        });
        ui.end_row();
        if let Some(action) = start {
            self.setup.start(action, self.window_handle);
        }
    }

    /// Under the routing grid: what the route is, and taking it away.
    fn setup_notes(&mut self, ui: &mut egui::Ui) {
        use crate::apo::setup::Action;

        ui.add_space(4.0);
        ui.weak(
            "Windows' sound settings choose where the sound plays, and the volume keys work as \
             usual. Sounds Good processes the sound inside Windows' audio engine, on each device \
             it is set up on, while this app runs.",
        );
        if let Some(report) = &self.setup.last {
            let color = if report.ok { INPUT_COLOR } else { ERROR_COLOR };
            ui.colored_label(color, &report.text);
        }
        let installed = self.setup.status().is_ok_and(|s| s.installed.is_some());
        if installed {
            ui.add_enabled_ui(self.setup.busy().is_none(), |ui| {
                if ui
                    .button("Remove from Windows")
                    .on_hover_text("Takes Sounds Good out of every output device, putting back what they had")
                    .clicked()
                {
                    self.setup.start(Action::Uninstall(Vec::new()), self.window_handle);
                }
            });
        }
    }
}

/// What the tray says when the user has to do something. On Windows, the
/// window sets the audio engine component up when it opens.
fn needs_user_text(message: String) -> String {
    #[cfg(windows)]
    if backend::apo::needs_setting_up(&message) {
        return format!("{message}: open the window to set it up");
    }
    message
}

/// A notice that stands out, with what went wrong last, if anything.
#[cfg(windows)]
fn card(ui: &mut egui::Ui, failed: Option<&str>, contents: impl FnOnce(&mut egui::Ui)) {
    ui.add_space(6.0);
    egui::Frame::group(ui.style()).show(ui, |ui| {
        ui.set_width(ui.available_width());
        contents(ui);
        if let Some(text) = failed {
            ui.colored_label(ERROR_COLOR, text);
        }
    });
}

fn legend(ui: &mut egui::Ui, color: Color32, text: &str) {
    ui.weak(text);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(14.0, 10.0), Sense::hover());
    ui.painter()
        .hline(rect.x_range(), rect.center().y, Stroke::new(2.0, color));
}

/// Drop-down with an "Automatic" entry followed by the devices.
fn device_picker(ui: &mut egui::Ui, id: &str, selection: &mut Option<String>, devices: &[DeviceInfo]) {
    let name_of = |d: &DeviceInfo| {
        if d.is_default {
            format!("{} (system default)", d.name)
        } else {
            d.name.clone()
        }
    };
    let selected = match selection {
        None => "Automatic".to_string(),
        Some(id) => devices
            .iter()
            .find(|d| &d.id == id)
            .map(name_of)
            .unwrap_or_else(|| "Not connected".to_string()),
    };
    egui::ComboBox::from_id_salt(id)
        .selected_text(selected)
        .width(230.0)
        .show_ui(ui, |ui| {
            ui.selectable_value(selection, None, "Automatic");
            for device in devices {
                ui.selectable_value(selection, Some(device.id.clone()), name_of(device));
            }
        });
}

/// The conditions of one rule for automatic presets, each with a box to
/// switch it on.
fn rule_conditions(ui: &mut egui::Ui, rule: &mut Rule, outputs: &[String], situation: &Situation) {
    egui::Grid::new("conditions")
        .num_columns(2)
        .spacing([8.0, 4.0])
        .show(ui, |ui| {
            let mut on = rule.output.is_some();
            if ui
                .checkbox(&mut on, "Playing on")
                .on_hover_text("While the sound plays on this device")
                .changed()
            {
                rule.output = on.then(|| {
                    situation
                        .output
                        .clone()
                        .or_else(|| outputs.first().cloned())
                        .unwrap_or_default()
                });
            }
            ui.add_enabled_ui(on, |ui| {
                let current = rule.output.clone().unwrap_or_default();
                let mut names = outputs.to_vec();
                if !current.is_empty() && !names.contains(&current) {
                    names.push(current.clone());
                }
                egui::ComboBox::from_id_salt("output")
                    .selected_text(current.as_str())
                    .width(200.0)
                    .show_ui(ui, |ui| {
                        for name in names {
                            if ui.selectable_label(current == name, name.as_str()).clicked() {
                                rule.output = Some(name);
                            }
                        }
                    });
            });
            ui.end_row();

            let mut on = rule.app.is_some();
            if ui
                .checkbox(&mut on, "While playing")
                .on_hover_text(
                    "While this app plays sound. Part of its name is enough, in any case: \
                     \"chrome\" also finds \"Google Chrome Helper\"",
                )
                .changed()
            {
                rule.app = on.then(|| {
                    situation
                        .apps
                        .as_ref()
                        .and_then(|apps| apps.first().cloned())
                        .unwrap_or_default()
                });
            }
            ui.add_enabled_ui(on, |ui| {
                ui.horizontal(|ui| {
                    let mut text = rule.app.clone().unwrap_or_default();
                    let edit = egui::TextEdit::singleline(&mut text)
                        .hint_text("app name")
                        .desired_width(130.0);
                    if ui.add(edit).changed() && on {
                        rule.app = Some(text);
                    }
                    let playing = situation.apps.clone().unwrap_or_default();
                    ui.add_enabled_ui(!playing.is_empty(), |ui| {
                        ui.menu_button("Playing now…", |ui| {
                            for app in &playing {
                                if ui.button(app.as_str()).clicked() {
                                    rule.app = Some(app.clone());
                                    ui.close();
                                }
                            }
                        });
                    });
                });
            });
            ui.end_row();

            let mut on = rule.between.is_some();
            let evening = [TimeOfDay::new(22, 0), TimeOfDay::new(7, 0)];
            if ui
                .checkbox(&mut on, "From")
                .on_hover_text("Between these times of day")
                .changed()
            {
                rule.between = on.then_some(evening);
            }
            ui.add_enabled_ui(on, |ui| {
                ui.horizontal(|ui| {
                    let [mut from, mut to] = rule.between.unwrap_or(evening);
                    let mut changed = time_picker(ui, &mut from);
                    ui.label("to");
                    changed |= time_picker(ui, &mut to);
                    if on && changed {
                        rule.between = Some([from, to]);
                    }
                });
            });
            ui.end_row();
        });
}

/// Hours and minutes.
fn time_picker(ui: &mut egui::Ui, time: &mut TimeOfDay) -> bool {
    let mut hour = time.hour();
    let mut minute = time.minute();
    let two_digits = |v: f64, _| format!("{:02}", v as u16);
    let mut changed = ui
        .add(
            egui::DragValue::new(&mut hour)
                .range(0..=23)
                .speed(0.1)
                .custom_formatter(two_digits),
        )
        .changed();
    ui.label(":");
    changed |= ui
        .add(
            egui::DragValue::new(&mut minute)
                .range(0..=59)
                .speed(0.2)
                .custom_formatter(two_digits),
        )
        .changed();
    if changed {
        *time = TimeOfDay::new(hour, minute);
    }
    changed
}

/// An on/off switch.
fn toggle(ui: &mut egui::Ui, on: &mut bool) -> egui::Response {
    let size = Vec2::new(46.0, 24.0);
    let (rect, mut response) = ui.allocate_exact_size(size, Sense::click());
    if response.clicked() {
        *on = !*on;
        response.mark_changed();
    }
    response.widget_info(|| egui::WidgetInfo::selected(egui::Role::Switch, true, *on, "Processing"));
    if ui.is_rect_visible(rect) {
        let how_on = ui.ctx().animate_bool_responsive(response.id, *on);
        let radius = rect.height() / 2.0;
        let off = ui.visuals().widgets.inactive.bg_fill;
        let mix = |a: u8, b: u8| egui::lerp(a as f32..=b as f32, how_on) as u8;
        let fill = Color32::from_rgb(
            mix(off.r(), OK_COLOR.r()),
            mix(off.g(), OK_COLOR.g()),
            mix(off.b(), OK_COLOR.b()),
        );
        ui.painter().rect_filled(rect, radius, fill);
        if response.has_focus() || response.hovered() {
            ui.painter().rect_stroke(
                rect,
                radius,
                Stroke::new(1.0, ui.visuals().strong_text_color()),
                StrokeKind::Inside,
            );
        }
        let x = egui::lerp((rect.left() + radius)..=(rect.right() - radius), how_on);
        ui.painter()
            .circle_filled(Pos2::new(x, rect.center().y), radius - 3.0, Color32::WHITE);
    }
    response
}

fn bar_background(ui: &mut egui::Ui, width: f32) -> Rect {
    let (rect, _) = ui.allocate_exact_size(Vec2::new(width, 12.0), Sense::hover());
    ui.painter().rect_filled(rect, 3.0, ui.visuals().extreme_bg_color);
    rect
}

/// Bar that grows left (cut) or right (boost) from the middle.
fn centered_bar(ui: &mut egui::Ui, width: f32, value_db: f32, range_db: f32) {
    let rect = bar_background(ui, width);
    let centre = rect.center().x;
    let t = (value_db / range_db).clamp(-1.0, 1.0);
    let x = centre + t * rect.width() / 2.0;
    let (left, right, color) = if t >= 0.0 {
        (centre, x, BOOST_COLOR)
    } else {
        (x, centre, CUT_COLOR)
    };
    ui.painter().rect_filled(
        Rect::from_min_max(Pos2::new(left, rect.top()), Pos2::new(right, rect.bottom())),
        2.0,
        color,
    );
    ui.painter()
        .vline(centre, rect.y_range(), Stroke::new(1.0, ui.visuals().weak_text_color()));
}

/// Bar that grows from the left with a boost.
fn boost_bar(ui: &mut egui::Ui, width: f32, value_db: f32, range_db: f32) {
    let rect = bar_background(ui, width);
    let t = (value_db / range_db).clamp(0.0, 1.0);
    ui.painter().rect_filled(
        Rect::from_min_max(
            rect.left_top(),
            Pos2::new(rect.left() + t * rect.width(), rect.bottom()),
        ),
        2.0,
        BOOST_COLOR,
    );
}

/// Bar that grows from the right as gain is taken away.
fn reduction_bar(ui: &mut egui::Ui, width: f32, value_db: f32, range_db: f32) {
    let rect = bar_background(ui, width);
    let t = (-value_db / range_db).clamp(0.0, 1.0);
    ui.painter().rect_filled(
        Rect::from_min_max(
            Pos2::new(rect.right() - t * rect.width(), rect.top()),
            rect.right_bottom(),
        ),
        2.0,
        CUT_COLOR,
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn history_keeps_the_latest_readings() {
        let mut h = History::new();
        for i in 0..h.capacity + 10 {
            h.push(Some((i as f32, -(i as f32))));
        }
        assert_eq!(h.samples.len(), h.capacity);
        let runs = h.runs(false);
        assert_eq!(runs.len(), 1);
        // Newest reading is at age 0.
        assert_eq!(*runs[0].last().unwrap(), (0, (h.capacity + 9) as f32));
        assert_eq!(runs[0][0].0, h.capacity - 1);
        assert_eq!(h.runs(true)[0].last().unwrap().1, -((h.capacity + 9) as f32));
    }

    #[test]
    fn history_breaks_the_line_where_nothing_played() {
        let mut h = History::new();
        for s in [
            Some((-30.0, -20.0)),
            Some((-31.0, -20.0)),
            None,
            None,
            Some((-10.0, -20.0)),
            None,
            Some((-12.0, -19.0)),
            Some((-13.0, -19.0)),
        ] {
            h.push(s);
        }
        let runs = h.runs(false);
        // The lone reading between two gaps cannot form a line and is dropped.
        assert_eq!(runs.len(), 2);
        assert_eq!(runs[0], vec![(7, -30.0), (6, -31.0)]);
        assert_eq!(runs[1], vec![(1, -12.0), (0, -13.0)]);
    }
}
