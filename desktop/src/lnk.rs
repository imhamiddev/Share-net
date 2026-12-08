//! Minimal Windows shortcut (.lnk) reader: only the path of the local file a shortcut points to.
//! (Format: MS-SHLLINK. Shortcuts to Store apps have no such path and are skipped.)

use std::path::Path;

fn u32le(b: &[u8], o: usize) -> Option<u32> {
    Some(u32::from_le_bytes(b.get(o..o + 4)?.try_into().ok()?))
}

fn u16le(b: &[u8], o: usize) -> Option<u16> {
    Some(u16::from_le_bytes(b.get(o..o + 2)?.try_into().ok()?))
}

fn cstr_ansi(b: &[u8], o: usize) -> Option<String> {
    let s = b.get(o..)?;
    let end = s.iter().position(|&c| c == 0)?;
    Some(String::from_utf8_lossy(&s[..end]).to_string())
}

fn cstr_utf16(b: &[u8], o: usize) -> Option<String> {
    let s = b.get(o..)?;
    let mut units = Vec::new();
    for pair in s.chunks_exact(2) {
        let u = u16::from_le_bytes([pair[0], pair[1]]);
        if u == 0 {
            return Some(String::from_utf16_lossy(&units));
        }
        units.push(u);
    }
    None
}

fn read_str(b: &[u8], pos: &mut usize, unicode: bool) -> Option<String> {
    let n = u16le(b, *pos)? as usize;
    *pos += 2;
    if unicode {
        let raw = b.get(*pos..*pos + n * 2)?;
        *pos += n * 2;
        let units: Vec<u16> = raw.chunks_exact(2).map(|p| u16::from_le_bytes([p[0], p[1]])).collect();
        Some(String::from_utf16_lossy(&units))
    } else {
        let raw = b.get(*pos..*pos + n)?;
        *pos += n;
        Some(String::from_utf8_lossy(raw).to_string())
    }
}

/// Where the program a shortcut starts probably lives, best guess first. The caller checks that the
/// files exist: the list can hold paths that are only educated guesses.
pub fn targets(path: &Path) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    let Ok(b) = std::fs::read(path) else { return out };
    if b.len() < 0x4C || u32le(&b, 0) != Some(0x4C) {
        return out;
    }
    let Some(flags) = u32le(&b, 0x14) else { return out };
    let mut pos = 0x4C;
    if flags & 0x01 != 0 {
        // HasLinkTargetIDList: skip it
        let Some(sz) = u16le(&b, pos) else { return out };
        pos += 2 + sz as usize;
    }
    if flags & 0x02 != 0 {
        let li = pos;
        if let (Some(size), Some(header_size), Some(lf)) = (u32le(&b, li), u32le(&b, li + 4), u32le(&b, li + 8)) {
            if lf & 1 != 0 {
                let base_off = u32le(&b, li + 16).unwrap_or(0) as usize;
                let suffix_off = u32le(&b, li + 24).unwrap_or(0) as usize;
                let mut base = cstr_ansi(&b, li + base_off).unwrap_or_default();
                let mut suffix = cstr_ansi(&b, li + suffix_off).unwrap_or_default();
                if header_size >= 0x24 {
                    let ub = u32le(&b, li + 28).unwrap_or(0) as usize;
                    let us = u32le(&b, li + 32).unwrap_or(0) as usize;
                    if ub != 0 {
                        if let Some(x) = cstr_utf16(&b, li + ub) {
                            base = x;
                        }
                    }
                    if us != 0 {
                        if let Some(x) = cstr_utf16(&b, li + us) {
                            suffix = x;
                        }
                    }
                }
                if !base.is_empty() {
                    out.push(format!("{base}{suffix}"));
                }
            }
            pos = li + size as usize;
        }
    }
    // StringData: name, relative path, working dir, arguments, icon location
    let unicode = flags & 0x80 != 0;
    let (mut relative, mut work_dir, mut icon) = (None, None, None);
    if flags & 0x04 != 0 {
        let _ = read_str(&b, &mut pos, unicode);
    }
    if flags & 0x08 != 0 {
        relative = read_str(&b, &mut pos, unicode);
    }
    if flags & 0x10 != 0 {
        work_dir = read_str(&b, &mut pos, unicode);
    }
    if flags & 0x20 != 0 {
        let _ = read_str(&b, &mut pos, unicode);
    }
    if flags & 0x40 != 0 {
        icon = read_str(&b, &mut pos, unicode);
    }
    if let (Some(rel), Some(dir)) = (&relative, &work_dir) {
        if let Some(name) = rel.rsplit(['\\', '/']).next() {
            if !name.is_empty() && !dir.is_empty() {
                out.push(format!("{}\\{}", dir.trim_end_matches('\\'), name));
            }
        }
    }
    if let Some(i) = icon {
        out.push(i);
    }
    out
}
