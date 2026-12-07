//! System tray icon (Windows). On other systems this is an inert stub so the project still builds.

pub enum TrayAction {
    Open,
    Disconnect,
    Quit,
}

#[cfg(windows)]
mod imp {
    use super::TrayAction;
    use tray_icon::menu::{Menu, MenuEvent, MenuItem, PredefinedMenuItem};
    use tray_icon::{Icon, MouseButton, MouseButtonState, TrayIcon, TrayIconBuilder, TrayIconEvent};

    pub struct Tray {
        icon: TrayIcon,
        open: MenuItem,
        disc: MenuItem,
        quit: MenuItem,
        last_tip: String,
    }

    /// The exe carries the orange icon as resource 1; fall back to a plain orange dot if that fails.
    fn load_icon() -> Option<Icon> {
        if let Ok(i) = Icon::from_resource(1, Some((32, 32))) {
            return Some(i);
        }
        let (w, h) = (32u32, 32u32);
        let mut px = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let (dx, dy) = (x as f32 - 15.5, y as f32 - 15.5);
                let inside = dx * dx + dy * dy <= 14.5 * 14.5;
                px.extend_from_slice(if inside { &[255, 122, 26, 255] } else { &[0, 0, 0, 0] });
            }
        }
        Icon::from_rgba(px, w, h).ok()
    }

    pub fn create() -> Option<Tray> {
        let menu = Menu::new();
        let open = MenuItem::new("باز کردن ShareNet", true, None);
        let disc = MenuItem::new("قطع اتصال", false, None);
        let quit = MenuItem::new("خروج", true, None);
        menu.append_items(&[&open, &disc, &PredefinedMenuItem::separator(), &quit]).ok()?;
        let icon = TrayIconBuilder::new()
            .with_menu(Box::new(menu))
            .with_menu_on_left_click(false)
            .with_tooltip("ShareNet")
            .with_icon(load_icon()?)
            .build()
            .ok()?;
        Some(Tray { icon, open, disc, quit, last_tip: String::new() })
    }

    impl Tray {
        pub fn poll(&self) -> Vec<TrayAction> {
            let mut out = Vec::new();
            while let Ok(ev) = MenuEvent::receiver().try_recv() {
                if ev.id == *self.open.id() {
                    out.push(TrayAction::Open);
                } else if ev.id == *self.disc.id() {
                    out.push(TrayAction::Disconnect);
                } else if ev.id == *self.quit.id() {
                    out.push(TrayAction::Quit);
                }
            }
            while let Ok(ev) = TrayIconEvent::receiver().try_recv() {
                if let TrayIconEvent::Click {
                    button: MouseButton::Left,
                    button_state: MouseButtonState::Up,
                    ..
                } = ev
                {
                    out.push(TrayAction::Open);
                }
            }
            out
        }

        pub fn update(&mut self, connected: bool, tip: &str) {
            self.disc.set_enabled(connected);
            if self.last_tip != tip {
                let _ = self.icon.set_tooltip(Some(tip));
                self.last_tip = tip.to_string();
            }
        }
    }
}

#[cfg(not(windows))]
mod imp {
    use super::TrayAction;

    pub struct Tray;

    pub fn create() -> Option<Tray> {
        None
    }

    impl Tray {
        pub fn poll(&self) -> Vec<TrayAction> {
            Vec::new()
        }
        pub fn update(&mut self, _connected: bool, _tip: &str) {}
    }
}

pub use imp::{create, Tray};
