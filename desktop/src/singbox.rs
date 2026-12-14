//! Config for the split-tunnel engine (sing-box): a TUN device whose traffic is sent either to the
//! phone (through our local relay) or straight out, depending on the program that opened the
//! connection.

use serde_json::{json, Value};
use std::path::Path;

/// The program names / paths of a list of .exe paths, in the two spellings sing-box may see.
fn names_and_paths(apps: &[String]) -> (Vec<String>, Vec<String>) {
    let mut names: Vec<String> = Vec::new();
    let mut paths: Vec<String> = Vec::new();
    for a in apps {
        paths.push(a.clone());
        paths.push(a.to_lowercase());
        if let Some(n) = Path::new(a).file_name() {
            names.push(n.to_string_lossy().to_string());
            names.push(n.to_string_lossy().to_lowercase());
        }
    }
    names.sort();
    names.dedup();
    paths.sort();
    paths.dedup();
    (names, paths)
}

/// File that holds the programs pinned to phone number `i` (sing-box watches it and picks up changes
/// without a restart, so moving a program to another phone is instant).
pub fn pin_file(dir: &Path, i: usize) -> std::path::PathBuf {
    dir.join(format!("pin-{i}.json"))
}

/// Write the pin file of every phone: `pins` are (program path, phone number).
pub fn write_pins(dir: &Path, pins: &[(String, usize)], phones: usize) {
    let _ = std::fs::create_dir_all(dir);
    for i in 0..phones {
        let mine: Vec<String> = pins.iter().filter(|(_, p)| *p == i).map(|(a, _)| a.clone()).collect();
        let (mut names, mut paths) = names_and_paths(&mine);
        if names.is_empty() {
            // a rule without conditions is not allowed: this one never matches anything
            names.push("__sharenet_nothing__.exe".to_string());
            paths.clear();
        }
        let mut rule = serde_json::Map::new();
        rule.insert("process_name".into(), json!(names));
        if !paths.is_empty() {
            rule.insert("process_path".into(), json!(paths));
        }
        let doc = json!({ "version": 3, "rules": [Value::Object(rule)] });
        let f = pin_file(dir, i);
        let tmp = f.with_extension("json.tmp");
        let text = serde_json::to_string_pretty(&doc).unwrap_or_default();
        // write + rename, so sing-box never reads a half-written file
        if std::fs::write(&tmp, &text).is_ok() {
            if std::fs::rename(&tmp, &f).is_err() {
                let _ = std::fs::write(&f, &text);
            }
        } else {
            let _ = std::fs::write(&f, &text);
        }
    }
}

/// Everything the engine needs besides the program list.
pub struct Extra<'a> {
    /// local relay port of phone number i (a door that always uses that phone)
    pub phone_ports: &'a [u16],
    /// folder with the pin-N.json files
    pub pin_dir: &'a Path,
    /// local address of sing-box's control API: (port, secret). It tells which program uses what.
    pub api: Option<(u16, &'a str)>,
}

/// `mode` 1 = only `apps` use the phone, 2 = everything except `apps` uses the phone.
pub fn config(mode: u8, apps: &[String], relay_port: u16, extra: &Extra) -> String {
    let (names, paths) = names_and_paths(apps);

    let (listed_outbound, final_outbound) = if mode == 1 { ("phone", "direct") } else { ("direct", "phone") };

    let mut rules: Vec<Value> = vec![
        json!({ "action": "sniff" }),
        json!({ "protocol": "dns", "action": "hijack-dns" }),
    ];
    // programs the user moved to one particular phone come first
    let mut rule_sets: Vec<Value> = Vec::new();
    for i in 0..extra.phone_ports.len() {
        let tag = format!("pin-{i}");
        rule_sets.push(json!({
            "type": "local",
            "tag": tag,
            "format": "source",
            "path": pin_file(extra.pin_dir, i).to_string_lossy()
        }));
        rules.push(json!({ "rule_set": [tag], "action": "route", "outbound": format!("phone-{i}") }));
    }
    if !paths.is_empty() {
        rules.push(json!({ "process_path": paths, "action": "route", "outbound": listed_outbound }));
        rules.push(json!({ "process_name": names, "action": "route", "outbound": listed_outbound }));
    }

    let mut outbounds: Vec<Value> = vec![
        json!({ "type": "socks", "tag": "phone", "server": "127.0.0.1", "server_port": relay_port, "version": "5" }),
        json!({ "type": "direct", "tag": "direct" }),
    ];
    for (i, port) in extra.phone_ports.iter().enumerate() {
        outbounds.push(json!({
            "type": "socks",
            "tag": format!("phone-{i}"),
            "server": "127.0.0.1",
            "server_port": port,
            "version": "5"
        }));
    }

    let mut cfg = json!({
        "log": { "level": "warn", "timestamp": false },
        "dns": {
            "servers": [
                // names are always resolved by the phone (over TCP, so no UDP is needed)
                { "type": "tcp", "tag": "phone-dns", "server": "1.1.1.1", "detour": "phone" },
                { "type": "local", "tag": "local-dns" }
            ],
            "final": "phone-dns",
            "strategy": "ipv4_only"
        },
        "inbounds": [{
            "type": "tun",
            "tag": "tun-in",
            "address": ["172.19.0.1/30"],
            "auto_route": true,
            "strict_route": true,
            "stack": "mixed",
            "mtu": 1500
        }],
        "outbounds": outbounds,
        "route": {
            "auto_detect_interface": true,
            "default_domain_resolver": "local-dns",
            "rules": rules,
            "rule_set": rule_sets,
            "final": final_outbound
        }
    });
    if let Some((port, secret)) = extra.api {
        cfg["experimental"] = json!({
            "clash_api": { "external_controller": format!("127.0.0.1:{port}"), "secret": secret }
        });
    }
    serde_json::to_string_pretty(&cfg).unwrap_or_default()
}
