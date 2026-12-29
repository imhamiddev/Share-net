use super::*;

#[test]
fn validate_network_metadata() {
    let json = r#"{"success":true,"ip":"192.0.2.1","country":"Germany","country_code":"DE","timezone":{"id":"Europe/Berlin"}}"#;
    let info = parse_network_info(json).unwrap();
    assert_eq!(info.code.as_deref(), Some("de"));
    assert_eq!(info.zone.as_deref(), Some("Europe/Berlin"));
    assert!(parse_network_info(&json.replace("true", "false")).is_none());
    assert!(parse_network_info(&json.replace("192.0.2.1", "unknown")).is_none());
    assert!(parse_network_info(&json.replace("DE", "DEU")).unwrap().code.is_none());
}

#[test]
fn updates_require_exact_repo_asset_and_digest() {
    let url = "https://github.com/imhamiddev/Share-net/releases/download/v1.3.0/ShareNet-Windows-Setup.exe";
    let digest = format!("sha256:{}", "ab".repeat(32));
    assert!(valid_update(url, &digest));
    assert!(!valid_update(url, "sha256:123"));
    assert!(!valid_update(&url.replace("Share-net", "another-repo"), &digest));
    assert!(!valid_update(&url.replace("v1.3.0", "latest"), &digest));
    assert!(!valid_update(&url.replace("Setup.exe", "Other.exe"), &digest));
}

#[test]
fn missing_phone_does_not_shift_existing_ports() {
    let backend = pool::Backend::new("phone", "phone", POOL_SOCKS_BASE + 1, POOL_GW_BASE + 1, true);
    let pool = pool::Pool::new(vec![backend], false);
    assert_eq!(available_slot(&pool), Some(0));
    pool.add(pool::Backend::new("added", "added", POOL_SOCKS_BASE, POOL_GW_BASE, true));
    assert_eq!(available_slot(&pool), Some(2));
}

#[test]
fn usage_excludes_previous_session_and_handles_phone_restart() {
    let mut acc = StatsAcc::default();
    let mut p = PhoneStats { started: 1, up: 100, down: 1000, active: 0 };
    acc.ports.insert(PORT, p);
    p.up += 20;
    acc.record(PORT, p);
    acc.record(PORT, p);
    assert_eq!((acc.up, acc.down), (20, 0));
    p.started = 2;
    p.down = 5000;
    acc.record(PORT, p);
    assert_eq!((acc.up, acc.down), (140, 5000));
    p.down = u64::MAX;
    acc.record(PORT + 1, p);
    assert_eq!(acc.down, u64::MAX);
}

// Exercise the real Slint software renderer without ADB, a display or Windows system changes.
#[test]
fn home_animation_sleeps_when_disconnected() {
    use slint::platform::software_renderer::MinimalSoftwareWindow;
    use slint::platform::{Platform, PlatformError, WindowAdapter};
    use std::cell::Cell;
    struct Headless {
        window: Rc<MinimalSoftwareWindow>,
        clock: Rc<Cell<Duration>>,
    }
    impl Platform for Headless {
        fn create_window_adapter(&self) -> Result<Rc<dyn WindowAdapter>, PlatformError> {
            Ok(self.window.clone())
        }
        fn duration_since_start(&self) -> Duration {
            self.clock.get()
        }
    }

    let window = MinimalSoftwareWindow::new(Default::default());
    let clock = Rc::new(Cell::new(Duration::ZERO));
    slint::platform::set_platform(Box::new(Headless { window: window.clone(), clock: clock.clone() })).unwrap();
    let ui = MainWindow::new().unwrap();
    ui.show().unwrap();
    let render_frame = |ms, w, h| {
        clock.set(Duration::from_millis(ms));
        slint::platform::update_timers_and_animations();
        window.set_size(slint::PhysicalSize::new(w, h));
        let mut pixels = vec![slint::Rgb8Pixel::default(); (w * h) as usize];
        ui.window().request_redraw();
        window.draw_if_needed(|renderer| {
            renderer.render(&mut pixels, w as usize);
        });
        assert!(pixels.iter().any(|p| p.r > 230 && p.g < 180 && p.b < 100));
        if let Some(dir) = std::env::var_os("SHARENET_TEST_FRAMES") {
            let file = std::fs::File::create(PathBuf::from(dir).join(format!("home-{ms}.png"))).unwrap();
            let mut encoder = png::Encoder::new(file, w, h);
            encoder.set_color(png::ColorType::Rgb);
            let bytes: Vec<_> = pixels.into_iter().flat_map(|p| [p.r, p.g, p.b]).collect();
            encoder.write_header().unwrap().write_image_data(&bytes).unwrap();
        }
    };
    render_frame(0, 900, 620);
    render_frame(1000, 900, 620);
    assert!(!ui.window().has_active_animations());
    ui.set_connected(true);
    ui.set_phone_text("وصله: Pixel".into());
    render(&ui);
    render_frame(1020, 780, 590);
    render_frame(2020, 780, 590);
    assert!(ui.window().has_active_animations());
    ui.set_connected(false);
    ui.set_dark(false);
    render(&ui);
    render_frame(2050, 900, 620);
    render_frame(3050, 900, 620);
    assert!(!ui.window().has_active_animations());
}

#[test]
fn forward_matches_only_the_exact_device_and_endpoints() {
    let list = "one tcp:1080 tcp:1080\r\ntwo tcp:11080 tcp:1080\n";
    assert!(mapped(list, "two", 11080, 1080));
    assert!(!mapped(list, "one", 11080, 1080));
    assert!(!mapped(list, "two", 11080, 7300));
}
