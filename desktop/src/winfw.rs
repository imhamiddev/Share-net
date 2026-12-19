//! Windows Firewall helpers (netsh): the kill switch and the blocked-programs list.
//! Everything here is a no-op on other systems.

#[cfg(windows)]
use std::process::{Command, Stdio};

const KILL_RULE: &str = "ShareNet KillSwitch";
const APP_RULE: &str = "ShareNet AppBlock";
const V6_RULE: &str = "ShareNet NoIPv6";

/// Run `netsh advfirewall firewall <args>`; `true` when it exited with 0.
#[cfg(windows)]
fn netsh(args: &str) -> bool {
    use std::os::windows::process::CommandExt;
    let mut c = Command::new("netsh");
    c.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    c.raw_arg("advfirewall firewall ").raw_arg(args);
    c.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
    c.status().map(|s| s.success()).unwrap_or(false)
}

#[cfg(not(windows))]
fn netsh(_args: &str) -> bool {
    false
}

/// Block every outgoing connection except loopback (adb and the phone proxy live on 127.0.0.1).
pub fn killswitch_on() -> bool {
    killswitch_off();
    netsh(&format!(
        "add rule name=\"{KILL_RULE}\" dir=out action=block enable=yes profile=any"
    ))
}

pub fn killswitch_off() -> bool {
    netsh(&format!("delete rule name=\"{KILL_RULE}\""))
}

pub fn killswitch_active() -> bool {
    netsh(&format!("show rule name=\"{KILL_RULE}\""))
}

/// Cut the given programs off from the internet. Returns how many rules were added.
pub fn block_apps(paths: &[String]) -> usize {
    unblock_apps();
    let mut n = 0;
    for p in paths {
        if p.contains('"') || !p.to_lowercase().ends_with(".exe") || !std::path::Path::new(p).exists() {
            continue;
        }
        if netsh(&format!(
            "add rule name=\"{APP_RULE}\" dir=out action=block program=\"{p}\" enable=yes profile=any"
        )) {
            n += 1;
        }
    }
    n
}

pub fn unblock_apps() -> bool {
    netsh(&format!("delete rule name=\"{APP_RULE}\""))
}

/// Block IPv6 to the internet (global unicast 2000::/3): the phone carries IPv4 only, so IPv6
/// would go out of the PC's own connection and show the real country.
pub fn ipv6_block_on() -> bool {
    ipv6_block_off();
    netsh(&format!(
        "add rule name=\"{V6_RULE}\" dir=out action=block remoteip=2000::/3 enable=yes profile=any"
    ))
}

pub fn ipv6_block_off() -> bool {
    netsh(&format!("delete rule name=\"{V6_RULE}\""))
}
