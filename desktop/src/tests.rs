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
        // Sample the top edge of the profile indicator, clear of text and sidebar.
        let indicator = pixels.chunks_exact(w as usize).nth(76).unwrap().iter().enumerate()
            .skip(150).find(|(_, p)| p.r > 235 && p.g < 155 && p.b < 70).map(|(x, _)| x);
        if let Some(dir) = std::env::var_os("SHARENET_TEST_FRAMES") {
            let file = std::fs::File::create(PathBuf::from(dir).join(format!("home-{ms}.png"))).unwrap();
            let mut encoder = png::Encoder::new(file, w, h);
            encoder.set_color(png::ColorType::Rgb);
            let bytes: Vec<_> = pixels.into_iter().flat_map(|p| [p.r, p.g, p.b]).collect();
            encoder.write_header().unwrap().write_image_data(&bytes).unwrap();
        }
        indicator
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
    ui.set_view(7);
    ui.set_dark(true);
    ui.set_connected(true);
    ui.set_total_rate("32.4 MB/s".into());
    ui.set_peak_text("40 MB/s".into());
    let samples: Vec<f32> =
        (0..60).map(|n| 0.48 + 0.18 * (n as f32 * 0.2).sin() + 0.25 * (n as f32 * 0.76).cos()).collect();
    ui.set_speed_history(ModelRc::new(VecModel::from(samples)));
    let data: Vec<PhoneItem> = ["Wi-Fi · Home", "Pixel 9", "Ethernet"]
        .iter()
        .enumerate()
        .map(|(i, n)| PhoneItem {
            serial: i.to_string().into(),
            name: (*n).into(),
            state: 0,
            state_text: "عالی · \u{200e}34 ms".into(),
            share_percent: if i == 0 { 50.0 } else { 25.0 },
            down: "12.3 MB/s".into(),
            up: "452 KB/s".into(),
            conns: "12".into(),
            traffic: 1.2,
            limit: "5 GB".into(),
            used: "2.4 GB".into(),
            can_off: true,
            action_text: "قطع".into(),
            adjustable: true,
            ..Default::default()
        })
        .collect();
    ui.set_phones(ModelRc::new(VecModel::from(data)));
    render_frame(3150, 900, 620);
    render_frame(3480, 900, 620);
    render_frame(3980, 900, 620);
    let start = render_frame(4520, 900, 620).unwrap();
    use slint::platform::{PointerEventButton, WindowEvent};
    let click = |x, y| {
        let position = slint::LogicalPosition::new(x, y);
        let button = PointerEventButton::Left;
        ui.window().dispatch_event(WindowEvent::PointerPressed { position, button });
        ui.window().dispatch_event(WindowEvent::PointerReleased { position, button });
    };
    let weak = ui.as_weak();
    ui.on_profile_selected(move |mode| weak.unwrap().set_profile(mode));
    click(615.0, 87.0);
    assert_eq!(ui.get_profile(), 3);
    let rows = ui.get_phones();
    for (i, share) in [60.0, 20.0, 20.0].into_iter().enumerate() {
        let mut row = rows.row_data(i).unwrap();
        row.share_percent = share;
        rows.set_row_data(i, row);
    }
    render_frame(4530, 900, 620);
    let middle = render_frame(4650, 900, 620).unwrap();
    let end = render_frame(4930, 900, 620).unwrap();
    assert!(start < middle && middle < end, "profile indicator must slide across frames");

    // A stale first click must never authorize a later counter reset.
    let resets = Rc::new(Cell::new(0));
    let seen = resets.clone();
    ui.on_source_setting(move |id, action| {
        assert_eq!(id, "0");
        assert_eq!(action, 2);
        seen.set(seen.get() + 1);
    });
    click(265.0, 427.0);
    render_frame(5000, 900, 620);
    render_frame(5300, 900, 620);
    render_frame(8400, 900, 620);
    click(265.0, 427.0);
    assert_eq!(resets.get(), 0);
    render_frame(8600, 900, 620);
    click(265.0, 427.0);
    assert_eq!(resets.get(), 1);
    ui.set_dark(false);
    render_frame(8700, 780, 590);
    render_frame(9150, 780, 590);
}

#[test]
fn forward_matches_only_the_exact_device_and_endpoints() {
    let list = "one tcp:1080 tcp:1080\r\ntwo tcp:11080 tcp:1080\n";
    assert!(mapped(list, "two", 11080, 1080));
    assert!(!mapped(list, "one", 11080, 1080));
    assert!(!mapped(list, "two", 11080, 7300));
}

#[test]
fn network_selection_is_opt_in_and_precise() {
    let mut cfg: Settings = serde_json::from_str("{}").unwrap();
    assert!(!cfg.selected("win:123"));
    assert!(cfg.selected("usb"));
    let a = "win:123".to_string();
    let b = "usb".to_string();
    cfg.sources.entry(a.clone()).or_default().enabled = Some(true);
    let ids = [a.clone(), b.clone()];
    for _ in 0..4 {
        sources::adjust(&mut cfg, &ids, &a, 5);
    }
    assert_eq!(cfg.source(&a).weight, 70);
    assert_eq!(cfg.source(&b).weight, 30);
    cfg.sources.entry(a.clone()).or_default().cap_mb = 500;
    let restored: Settings = serde_json::from_str(&serde_json::to_string(&cfg).unwrap()).unwrap();
    assert!(restored.selected(&a));
    assert_eq!(restored.source(&a).weight, 70);
    assert_eq!(restored.source(&a).cap_mb, 500);
}

#[test]
fn profiles_and_health_follow_real_measurements() {
    let p = pool::Pool::new(
        vec![pool::Backend::new("a", "A", 1, 2, true), pool::Backend::new("b", "B", 3, 4, true)],
        false,
    );
    let a = p.get("a").unwrap();
    let b = p.get("b").unwrap();
    a.meter.sample(Some(40));
    b.meter.sample(Some(220));
    b.meter.speed.store(20 << 20, Ordering::Relaxed);
    let count = |pro| {
        p.profile.store(pro, Ordering::Relaxed);
        (0..100).filter(|_| p.pick(Some(b"host"), false, &[]).unwrap().backend().serial == "a").count()
    };
    assert_eq!(count(0), 50);
    assert!(count(1) < 35);
    assert!(matches!(count(2), 0 | 100));
    assert!(count(3) < 50);
    assert_eq!(count(4), 100);
    for _ in 0..3 {
        a.meter.sample(None);
    }
    assert!(!a.usable());
    assert_eq!(count(4), 0);
    a.meter.sample(Some(42));
    assert_eq!(count(4), 100);
}

#[test]
fn more_than_eight_sources_and_interface_reconnection() {
    let p = pool::Pool::new(
        (0..12).map(|i| pool::Backend::new(&format!("win:{i}"), "nic", POOL_SOCKS_BASE + i, 0, true)).collect(),
        false,
    );
    assert_eq!(available_slot(&p), Some(12));
    reconcile(&p, &[], true);
    assert_eq!(p.alive_count(), 0);
    let d = Dev {
        serial: "win:3".into(),
        name: "Wi-Fi".into(),
        adapter: Some(native::Adapter { index: 2, ip: [192, 0, 2, 1].into() }),
    };
    reconcile(&p, std::slice::from_ref(&d), true);
    assert_eq!(p.alive_count(), 1);
    let b = p.get(&d.serial).unwrap();
    assert_eq!(*b.adapter.lock().unwrap(), d.adapter);
    b.enabled.store(false, Ordering::SeqCst);
    reconcile(&p, &[d], true);
    assert_eq!(p.alive_count(), 0);
}

#[test]
fn local_adapter_udp_roundtrip_and_accounting() {
    use std::net::UdpSocket;
    let b = pool::Backend::new("win:local", "NIC", 0, 0, true);
    *b.adapter.lock().unwrap() = Some(native::Adapter { index: 0, ip: [127, 0, 0, 1].into() });
    let pool = pool::Pool::new(vec![b], false);
    let relay = relay::Relay::start(0, pool.clone()).unwrap();
    let mut c = TcpStream::connect(relay.address()).unwrap();
    c.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    c.write_all(&[5, 1, 0, 5, 3, 0, 1, 0, 0, 0, 0, 0, 0]).unwrap();
    let mut ack = [0; 12];
    c.read_exact(&mut ack).unwrap();
    assert_eq!(ack[..4], [5, 0, 5, 0]);
    let port = u16::from_be_bytes([ack[10], ack[11]]);
    let dst = UdpSocket::bind("127.0.0.1:0").unwrap();
    let local = UdpSocket::bind("127.0.0.1:0").unwrap();
    for s in [&dst, &local] {
        s.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
    }
    let [hi, lo] = dst.local_addr().unwrap().port().to_be_bytes();
    let packet = [0, 0, 0, 1, 127, 0, 0, 1, hi, lo, 42];
    local.send_to(&packet, ("127.0.0.1", port)).unwrap();
    let mut buf = [0u8; 100];
    let (n, sender) = dst.recv_from(&mut buf).unwrap();
    assert_eq!(buf[..n], [42]);
    dst.send_to(&buf[..n], sender).unwrap();
    let n = local.recv(&mut buf).unwrap();
    assert_eq!(buf[..n], packet);
    assert_eq!(pool.list()[0].meter.used.load(Ordering::Relaxed), 2);
}
