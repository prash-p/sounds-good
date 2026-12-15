//! The icon in the panel (Linux), the notification area (Windows) or the menu
//! bar (macOS), with a menu to switch the processing, pick a preset, open the
//! window and quit.

use sounds_good_dsp::Preset;

use crate::background::{Command, Remote};
use crate::icon::{icon_rgba, OFF_COLOR, ON_COLOR};

/// What the icon and its menu show.
#[derive(Clone, Debug, PartialEq)]
pub struct TrayState {
    /// Processing, as opposed to off or stopped.
    pub on: bool,
    pub preset: Option<Preset>,
    /// One line on how things are going.
    pub status: String,
}

/// The window's icon, in the colours of the app.
pub fn window_icon() -> eframe::egui::IconData {
    const SIZE: u32 = 64;
    eframe::egui::IconData {
        rgba: icon_rgba(SIZE, ON_COLOR, 1.0),
        width: SIZE,
        height: SIZE,
    }
}

#[cfg(any(windows, target_os = "macos", test))]
fn preset_from_name(name: &str) -> Option<Preset> {
    Preset::ALL.into_iter().find(|p| p.name() == name)
}

pub use imp::Tray;

/// Linux: a StatusNotifierItem on the session bus, shown by KDE, Cinnamon,
/// Xfce, Budgie, Ubuntu's GNOME and others; plain GNOME needs the
/// AppIndicator extension.
#[cfg(target_os = "linux")]
mod imp {
    use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
    use std::sync::Arc;

    use ksni::blocking::{Handle, TrayMethods};
    use ksni::menu::{CheckmarkItem, RadioGroup, RadioItem, StandardItem};
    use ksni::MenuItem;

    use super::*;

    const SIZES: [u32; 3] = [22, 32, 48];

    pub struct Tray {
        handle: Handle<Item>,
        shown: Arc<AtomicBool>,
    }

    struct Item {
        remote: Remote,
        state: TrayState,
        on: Vec<ksni::Icon>,
        off: Vec<ksni::Icon>,
        shown: Arc<AtomicBool>,
    }

    fn pixmaps(color: [u8; 3], opacity: f32) -> Vec<ksni::Icon> {
        SIZES
            .iter()
            .map(|&size| {
                let mut data = icon_rgba(size, color, opacity);
                // RGBA to ARGB.
                for pixel in data.chunks_exact_mut(4) {
                    pixel.rotate_right(1);
                }
                ksni::Icon {
                    width: size as i32,
                    height: size as i32,
                    data,
                }
            })
            .collect()
    }

    impl Tray {
        /// Puts the icon up. `None` without a session bus.
        pub fn start(remote: Remote, state: &TrayState) -> Option<Self> {
            let shown = Arc::new(AtomicBool::new(true));
            let item = Item {
                remote,
                state: state.clone(),
                on: pixmaps(ON_COLOR, 1.0),
                off: pixmaps(OFF_COLOR, 1.0),
                shown: shown.clone(),
            };
            // A login start can come before the panel; the icon appears
            // once the panel does.
            match item.assume_sni_available(true).spawn() {
                Ok(handle) => Some(Self { handle, shown }),
                Err(e) => {
                    log::warn!("no icon in the panel: {e}");
                    None
                }
            }
        }

        pub fn update(&mut self, state: &TrayState) {
            let state = state.clone();
            self.handle.update(move |item| item.state = state);
        }

        /// Whether the desktop shows the icon.
        pub fn is_shown(&self) -> bool {
            self.shown.load(Relaxed) && !self.handle.is_closed()
        }
    }

    impl Drop for Tray {
        fn drop(&mut self) {
            self.handle.shutdown().wait();
        }
    }

    impl ksni::Tray for Item {
        fn id(&self) -> String {
            "sounds-good".into()
        }

        fn title(&self) -> String {
            "Sounds Good".into()
        }

        fn icon_pixmap(&self) -> Vec<ksni::Icon> {
            if self.state.on {
                self.on.clone()
            } else {
                self.off.clone()
            }
        }

        fn tool_tip(&self) -> ksni::ToolTip {
            ksni::ToolTip {
                title: "Sounds Good".into(),
                description: self.state.status.clone(),
                ..Default::default()
            }
        }

        fn activate(&mut self, _x: i32, _y: i32) {
            self.remote.send(Command::Show);
        }

        fn menu(&self) -> Vec<MenuItem<Self>> {
            let selected = self
                .state
                .preset
                .and_then(|p| Preset::ALL.iter().position(|&q| q == p))
                .unwrap_or(usize::MAX);
            vec![
                StandardItem {
                    label: self.state.status.clone(),
                    enabled: false,
                    ..Default::default()
                }
                .into(),
                CheckmarkItem {
                    label: "Processing on".into(),
                    checked: self.state.on,
                    activate: Box::new(|item: &mut Self| item.remote.send(Command::Toggle)),
                    ..Default::default()
                }
                .into(),
                MenuItem::Separator,
                RadioGroup {
                    selected,
                    select: Box::new(|item: &mut Self, index| {
                        if let Some(&preset) = Preset::ALL.get(index) {
                            item.remote.send(Command::Preset(preset));
                        }
                    }),
                    options: Preset::ALL
                        .iter()
                        .map(|p| RadioItem {
                            label: p.name().into(),
                            ..Default::default()
                        })
                        .collect(),
                }
                .into(),
                MenuItem::Separator,
                StandardItem {
                    label: "Open Sounds Good".into(),
                    activate: Box::new(|item: &mut Self| item.remote.send(Command::Show)),
                    ..Default::default()
                }
                .into(),
                StandardItem {
                    label: "Quit".into(),
                    icon_name: "application-exit".into(),
                    activate: Box::new(|item: &mut Self| item.remote.send(Command::Quit)),
                    ..Default::default()
                }
                .into(),
            ]
        }

        fn watcher_online(&self) {
            self.shown.store(true, Relaxed);
        }

        fn watcher_offline(&self, reason: ksni::OfflineReason) -> bool {
            log::info!("the panel shows no icons for now: {reason:?}");
            self.shown.store(false, Relaxed);
            true // keep going; it may come back
        }
    }
}

/// Windows and macOS. Must be created, used and dropped on the thread that
/// runs the window's event loop.
#[cfg(any(windows, target_os = "macos"))]
mod imp {
    use std::sync::Arc;

    use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, TrayIcon, TrayIconBuilder};

    use super::*;

    /// macOS draws menu bar icons 18 points high; this is twice that.
    const SIZE: u32 = if cfg!(target_os = "macos") { 36 } else { 32 };
    const TOGGLE: &str = "toggle";
    const SHOW: &str = "show";
    const QUIT: &str = "quit";

    pub struct Tray {
        icon: TrayIcon,
        status: MenuItem,
        on: CheckMenuItem,
        presets: Vec<(Preset, CheckMenuItem)>,
    }

    fn icon(on: bool) -> Option<Icon> {
        // macOS colours a "template" icon to suit the menu bar; only its
        // opacity counts there.
        let (color, opacity) = match (cfg!(target_os = "macos"), on) {
            (true, true) => ([0, 0, 0], 1.0),
            (true, false) => ([0, 0, 0], 0.45),
            (false, true) => (ON_COLOR, 1.0),
            (false, false) => (OFF_COLOR, 1.0),
        };
        Icon::from_rgba(icon_rgba(SIZE, color, opacity), SIZE, SIZE)
            .map_err(|e| log::warn!("tray icon: {e}"))
            .ok()
    }

    fn tooltip(state: &TrayState) -> String {
        // Windows cuts tooltips off at 127 characters.
        format!("Sounds Good: {}", state.status).chars().take(120).collect()
    }

    impl Tray {
        /// Puts the icon up. `None` if the system refuses.
        pub fn start(remote: Remote, state: &TrayState) -> Option<Self> {
            let status = MenuItem::new(&state.status, false, None);
            let on = CheckMenuItem::with_id(TOGGLE, "Processing on", true, state.on, None);
            let presets: Vec<_> = Preset::ALL
                .into_iter()
                .map(|p| {
                    (
                        p,
                        CheckMenuItem::with_id(p.name(), p.name(), true, state.preset == Some(p), None),
                    )
                })
                .collect();
            let show = MenuItem::with_id(SHOW, "Open Sounds Good", true, None);
            let quit = MenuItem::with_id(QUIT, "Quit Sounds Good", true, None);

            let menu = Menu::new();
            let separator = PredefinedMenuItem::separator();
            let other = PredefinedMenuItem::separator();
            let mut items: Vec<&dyn tray_icon::menu::IsMenuItem> = vec![&status, &on, &separator];
            items.extend(presets.iter().map(|(_, item)| item as &dyn tray_icon::menu::IsMenuItem));
            items.extend([&other as &dyn tray_icon::menu::IsMenuItem, &show, &quit]);
            if let Err(e) = menu.append_items(&items) {
                log::warn!("tray menu: {e}");
                return None;
            }

            let from_menu = remote.clone();
            MenuEvent::set_event_handler(Some(Arc::new(move |event: MenuEvent| {
                let command = match event.id.as_ref() {
                    TOGGLE => Some(Command::Toggle),
                    SHOW => Some(Command::Show),
                    QUIT => Some(Command::Quit),
                    name => preset_from_name(name).map(Command::Preset),
                };
                if let Some(command) = command {
                    from_menu.send(command);
                }
            })));
            // Windows: a click opens the window, the right button the menu.
            // macOS: a click opens the menu, as everywhere in the menu bar.
            #[cfg(windows)]
            tray_icon::TrayIconEvent::set_event_handler(Some(move |event| {
                use tray_icon::{MouseButton, MouseButtonState, TrayIconEvent};
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = event
                {
                    remote.send(Command::Show);
                }
            }));
            #[cfg(not(windows))]
            drop(remote);

            let mut builder = TrayIconBuilder::new()
                .with_id("sounds-good")
                .with_menu(Box::new(menu))
                .with_tooltip(tooltip(state))
                .with_menu_on_left_click(cfg!(target_os = "macos"));
            if let Some(icon) = icon(state.on) {
                #[cfg(target_os = "macos")]
                {
                    builder = builder.with_icon_templated(icon);
                }
                #[cfg(not(target_os = "macos"))]
                {
                    builder = builder.with_icon(icon);
                }
            }
            match builder.build() {
                Ok(icon) => Some(Self {
                    icon,
                    status,
                    on,
                    presets,
                }),
                Err(e) => {
                    log::warn!("no tray icon: {e}");
                    None
                }
            }
        }

        pub fn update(&mut self, state: &TrayState) {
            self.status.set_text(&state.status);
            self.on.set_checked(state.on);
            for (preset, item) in &self.presets {
                item.set_checked(state.preset == Some(*preset));
            }
            let _ = self.icon.set_tooltip(Some(tooltip(state)));
            if let Some(icon) = icon(state.on) {
                #[cfg(target_os = "macos")]
                let _ = self.icon.set_icon_templated(Some(icon));
                #[cfg(not(target_os = "macos"))]
                let _ = self.icon.set_icon(Some(icon));
            }
        }

        pub fn is_shown(&self) -> bool {
            true
        }
    }
}

/// Nowhere to put an icon.
#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
mod imp {
    use super::*;

    pub struct Tray;

    impl Tray {
        pub fn start(_: Remote, _: &TrayState) -> Option<Self> {
            None
        }
        pub fn update(&mut self, _: &TrayState) {}
        pub fn is_shown(&self) -> bool {
            false
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_names_lead_back_to_presets() {
        for preset in Preset::ALL {
            assert_eq!(preset_from_name(preset.name()), Some(preset));
        }
        assert_eq!(preset_from_name("show"), None);
    }
}
