//! Config for the split-tunnel engine (sing-box): a TUN device whose traffic is sent either to the
//! phone (through our local relay) or straight out, depending on the program that opened the
//! connection.

use serde_json::{json, Value};
use std::path::Path;

/// `mode` 1 = only `apps` use the phone, 2 = everything except `apps` uses the phone.
pub fn config(mode: u8, apps: &[String], relay_port: u16) -> String {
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

    let (listed_outbound, final_outbound) = if mode == 1 { ("phone", "direct") } else { ("direct", "phone") };

    let mut rules: Vec<Value> = vec![
        json!({ "action": "sniff" }),
        json!({ "protocol": "dns", "action": "hijack-dns" }),
    ];
    if !paths.is_empty() {
        rules.push(json!({ "process_path": paths, "action": "route", "outbound": listed_outbound }));
        rules.push(json!({ "process_name": names, "action": "route", "outbound": listed_outbound }));
    }

    let cfg = json!({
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
        "outbounds": [
            { "type": "socks", "tag": "phone", "server": "127.0.0.1", "server_port": relay_port, "version": "5" },
            { "type": "direct", "tag": "direct" }
        ],
        "route": {
            "auto_detect_interface": true,
            "default_domain_resolver": "local-dns",
            "rules": rules,
            "final": final_outbound
        }
    });
    serde_json::to_string_pretty(&cfg).unwrap_or_default()
}
