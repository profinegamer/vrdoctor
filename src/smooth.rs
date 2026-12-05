//! Smooth mode — one-click WiVRn streaming preset.
//!
//! The idea: one button that puts the whole streaming chain into its
//! steadiest shape for this user's hardware (Arch, AMD RX 7600 XT,
//! Quest 3 over home Wi-Fi), and can be undone just as easily.
//!
//! What it sets (and why — every value is justified here, not magic):
//!
//! * WiVRn server config (`~/.config/wivrn/config.json`, or the Flatpak
//!   equivalent): `"encoder": {"encoder": "vaapi", "codec": "h265"}`.
//!   VAAPI is the hardware encoder WiVRn's own docs name for AMD/Intel
//!   GPUs, and H.265 (HEVC) compresses better than H.264 at the same
//!   bitrate, so the same Wi-Fi carries a cleaner stream with fewer
//!   stalls. This pins the encoder instead of WiVRn's default order
//!   (Vulkan Video first, if supported), because VAAPI on AMD is the
//!   known-good path — no guessing on the user's machine.
//! * VRDoctor `default_refresh` = 90 Hz. 90 is the Quest 3's standard
//!   smooth target; 120 Hz asks the GPU and the encoder for a third
//!   more frames every second, and over Wi-Fi the steadier choice wins.
//!   (This is also VRDoctor's default, so for a fresh config this
//!   changes nothing — the preset records and enforces it anyway.)
//! * VRDoctor `render_scale` = 1.0 (100%). Native resolution: no
//!   supersampling tax on the GPU and no oversized frames for the
//!   encoder to chew through. If the user had it cranked to 150–200%,
//!   Smooth mode brings it back to native.
//!
//! What it deliberately does NOT set: bitrate, foveated rendering,
//! streaming resolution, and the headset refresh rate. None of those
//! keys exist in the WiVRn *server* config — they are chosen in the
//! WiVRn app on the Quest itself (verified against
//! https://github.com/WiVRn/WiVRn/blob/master/docs/configuration.md,
//! which lists the full server schema: `bit-depth`, `encoder`,
//! `application`, `tcp-only`, `publish-service`, `openvr-compat-path`,
//! `hid-forwarding`, `debug-gui`, `use-steamvr-lh`, `lh-*`, `port`,
//! `hostname`). No PC-side app can set them, and Smooth mode does not
//! pretend otherwise — the GUI and README say so in plain words.
//!
//! Reversibility: before changing anything, the preset writes the
//! previous values to `~/.config/vrdoctor/smooth-backup.conf` (same
//! simple `key=value` format as config.conf). Restore puts every value
//! back — including removing the WiVRn `encoder` key again if it was
//! absent before — and deletes the backup. If a backup already exists
//! (Smooth mode was applied and not yet restored), applying again
//! keeps the original backup, so restore always returns to the state
//! before Smooth mode was first applied — a double-click can't eat
//! your original settings.
//!
//! The WiVRn config is merged, never rewritten: only the `encoder`
//! key is touched, every other key keeps its exact original text.
//! The merge is done by a small hand-rolled top-level JSON scanner
//! (this project has no JSON dependency, and the rest of the codebase
//! hand-rolls JSON too). If the existing file is not a JSON object,
//! Smooth mode refuses to touch it and says why.

use std::fs;
use std::path::{Path, PathBuf};

use crate::{config_dir, Config};

/// Refresh rate Smooth mode asks for (Hz). See the module docs.
pub const SMOOTH_REFRESH_HZ: u32 = 90;
/// Render scale Smooth mode sets (1.0 = 100%, native resolution).
pub const SMOOTH_RENDER_SCALE: f32 = 1.0;
/// The `encoder` value Smooth mode writes into the WiVRn config.
pub const SMOOTH_ENCODER_JSON: &str = r#"{"encoder": "vaapi", "codec": "h265"}"#;

/// Where Smooth mode stores the pre-preset values for restore.
pub fn backup_path() -> PathBuf {
    config_dir().join("smooth-backup.conf")
}

pub fn backup_exists() -> bool {
    backup_path().exists()
}

/// Which WiVRn install is present, for picking the right config path.
#[derive(Debug, Clone, Copy, Default)]
pub struct WivrnInstall {
    pub native: bool,
    pub flatpak: bool,
}

/// Pick the WiVRn server config path, in the order WiVRn itself reads
/// them: an existing user config wins; otherwise prefer the install
/// that is actually present. `home` and `xdg_config_home` are
/// parameters so tests can point at a scratch tree.
pub fn wivrn_config_path(home: &Path, xdg_config_home: Option<&Path>, install: WivrnInstall) -> PathBuf {
    let user_dir = match xdg_config_home {
        Some(x) if !x.as_os_str().is_empty() => x.to_path_buf(),
        _ => home.join(".config"),
    };
    let native = user_dir.join("wivrn").join("config.json");
    if native.exists() {
        return native;
    }
    let flatpak = home
        .join(".var/app/io.github.wivrn.wivrn/config/wivrn/config.json");
    if flatpak.exists() {
        return flatpak;
    }
    // Nothing exists yet: write where the installed WiVRn will read it.
    // Flatpak-only installs read the sandboxed path; otherwise native.
    if install.flatpak && !install.native {
        flatpak
    } else {
        native
    }
}

// ---------------------------------------------------------------- JSON merge

/// Scan a JSON object and return the byte range of the top-level value
/// for `key`, plus the position of the object's closing `}`.
/// Returns (value_range, closing_brace_pos) or None when the key is
/// absent. Err when the text is not a JSON object at all.
fn scan_top_level(text: &str, key: &str) -> Result<Option<((usize, usize), usize)>, String> {
    let b = text.as_bytes();
    let mut i = 0usize;
    let n = b.len();
    let skip_ws = |mut i: usize| -> usize {
        while i < n && matches!(b[i], b' ' | b'\t' | b'\n' | b'\r') {
            i += 1;
        }
        i
    };
    i = skip_ws(i);
    if i >= n || b[i] != b'{' {
        return Err("not a JSON object (expected '{')".to_string());
    }
    i += 1;
    // Parse a JSON string starting at `i` (b[i] == '"'); returns the
    // decoded value and the index just past the closing quote.
    fn parse_string(b: &[u8], mut i: usize) -> Result<(String, usize), String> {
        if i >= b.len() || b[i] != b'"' {
            return Err("expected a string".to_string());
        }
        i += 1;
        let mut out = String::new();
        while i < b.len() {
            match b[i] {
                b'"' => return Ok((out, i + 1)),
                b'\\' => {
                    i += 1;
                    if i >= b.len() {
                        break;
                    }
                    // Keep escapes simple: \uXXXX becomes '?', the rest
                    // decode to the escaped char itself. Keys in WiVRn
                    // configs are plain ASCII, so this is plenty.
                    match b[i] {
                        b'u' => {
                            out.push('?');
                            i += 4;
                        }
                        c => {
                            out.push(c as char);
                            i += 1;
                        }
                    }
                }
                c => {
                    // Copy one UTF-8 char through (byte-wise is fine:
                    // we only compare the result against plain keys).
                    let ch_len = utf8_len(c);
                    let end = (i + ch_len).min(b.len());
                    out.push_str(&String::from_utf8_lossy(&b[i..end]));
                    i = end;
                }
            }
        }
        Err("unterminated string".to_string())
    }
    // Parse one JSON value starting at `i`; returns the index just past it.
    fn parse_value(b: &[u8], mut i: usize) -> Result<usize, String> {
        if i >= b.len() {
            return Err("unexpected end of JSON".to_string());
        }
        match b[i] {
            b'"' => Ok(parse_string(b, i)?.1),
            b'{' | b'[' => {
                let open = b[i];
                let close = if open == b'{' { b'}' } else { b']' };
                let mut depth = 0usize;
                while i < b.len() {
                    match b[i] {
                        b'"' => i = parse_string(b, i)?.1,
                        c if c == open => {
                            depth += 1;
                            i += 1;
                        }
                        c if c == close => {
                            depth -= 1;
                            i += 1;
                            if depth == 0 {
                                return Ok(i);
                            }
                        }
                        _ => i += 1,
                    }
                }
                Err("unbalanced brackets in JSON value".to_string())
            }
            _ => {
                // Literal values only: true / false / null / number.
                // Anything else (e.g. `{"a": }`) is malformed JSON,
                // not a value — refuse rather than silently accept it.
                for lit in ["true", "false", "null"] {
                    if text_starts_with(b, i, lit) {
                        return Ok(i + lit.len());
                    }
                }
                if b[i] == b'-' || b[i].is_ascii_digit() {
                    let start = i;
                    while i < b.len() && matches!(b[i], b'0'..=b'9' | b'e' | b'E' | b'+' | b'-' | b'.') {
                        i += 1;
                    }
                    let num = std::str::from_utf8(&b[start..i]).unwrap_or("");
                    if num.parse::<f64>().is_ok() {
                        return Ok(i);
                    }
                }
                Err("invalid JSON value".to_string())
            }
        }
    }
    loop {
        i = skip_ws(i);
        if i >= n {
            return Err("unterminated JSON object".to_string());
        }
        if b[i] == b'}' {
            return Ok(None);
        }
        let (k, after_key) = parse_string(b, i)?;
        i = skip_ws(after_key);
        if i >= n || b[i] != b':' {
            return Err("expected ':' after object key".to_string());
        }
        i = skip_ws(i + 1);
        let value_start = i;
        let value_end = parse_value(b, i)?;
        if k == key {
            return Ok(Some(((value_start, value_end), usize::MAX)));
        }
        i = skip_ws(value_end);
        if i < n && b[i] == b',' {
            i += 1;
            continue;
        }
        if i < n && b[i] == b'}' {
            return Ok(None);
        }
        return Err("expected ',' or '}' in JSON object".to_string());
    }
}

fn text_starts_with(b: &[u8], at: usize, lit: &str) -> bool {
    b.len() >= at + lit.len() && &b[at..at + lit.len()] == lit.as_bytes()
}

fn utf8_len(first: u8) -> usize {
    if first < 0x80 {
        1
    } else if first >> 5 == 0b110 {
        2
    } else if first >> 4 == 0b1110 {
        3
    } else {
        4
    }
}

/// The position of the top-level object's closing `}`.
fn closing_brace(text: &str) -> Result<usize, String> {
    let b = text.as_bytes();
    let n = b.len();
    let mut i = 0usize;
    while i < n && matches!(b[i], b' ' | b'\t' | b'\n' | b'\r') {
        i += 1;
    }
    if i >= n || b[i] != b'{' {
        return Err("not a JSON object (expected '{')".to_string());
    }
    // Walk the whole object with the same value parser: parse entries
    // until the closing brace, tracking strings so braces inside
    // string values don't fool us.
    let mut depth = 0usize;
    let mut in_str = false;
    let mut esc = false;
    while i < n {
        let c = b[i];
        if in_str {
            if esc {
                esc = false;
            } else if c == b'\\' {
                esc = true;
            } else if c == b'"' {
                in_str = false;
            }
            i += 1;
            continue;
        }
        match c {
            b'"' => in_str = true,
            b'{' | b'[' => depth += 1,
            b'}' | b']' => {
                depth -= 1;
                if depth == 0 {
                    return Ok(i);
                }
            }
            _ => {}
        }
        i += 1;
    }
    Err("unterminated JSON object".to_string())
}

/// Read the raw JSON text of the top-level value for `key`, if present.
pub fn json_get(text: &str, key: &str) -> Result<Option<String>, String> {
    match scan_top_level(text, key)? {
        Some(((start, end), _)) => Ok(Some(text[start..end].trim().to_string())),
        None => Ok(None),
    }
}

/// Set (or add) a top-level key in a JSON object, preserving every
/// other key's exact original text. Empty input creates a fresh object.
pub fn json_set(text: &str, key: &str, new_value: &str) -> Result<String, String> {
    if text.trim().is_empty() {
        return Ok(format!("{{\n  \"{key}\": {new_value}\n}}\n"));
    }
    let replacement = new_value.trim();
    match scan_top_level(text, key)? {
        Some(((start, end), _)) => {
            let mut out = String::with_capacity(text.len() + replacement.len());
            out.push_str(&text[..start]);
            out.push_str(replacement);
            out.push_str(&text[end..]);
            Ok(out)
        }
        None => {
            let close = closing_brace(text)?;
            let before = &text[..close];
            let after = &text[close..];
            // Is the object empty ({})? Then no leading comma.
            let inner = before.trim_start_matches('{').trim();
            let mut out = String::with_capacity(text.len() + key.len() + replacement.len() + 4);
            if inner.is_empty() {
                out.push_str(before);
                out.push_str(&format!("\n  \"{key}\": {replacement}\n"));
            } else {
                // Trim the trailing newline so the comma lands at the
                // end of the previous entry's line, not on a line of
                // its own — otherwise a later removal leaves a blank
                // line behind.
                out.push_str(before.trim_end());
                out.push_str(&format!(",\n  \"{key}\": {replacement}\n"));
            }
            out.push_str(after);
            Ok(out)
        }
    }
}

/// Remove a top-level key (and one neighbouring comma) from a JSON
/// object. Absent keys leave the text unchanged.
pub fn json_remove(text: &str, key: &str) -> Result<String, String> {
    let b = text.as_bytes();
    // Find the key's string span by re-scanning: locate the value range,
    // then walk back over the `"key":` prefix.
    let ((vstart, vend), _) = match scan_top_level(text, key)? {
        Some(r) => r,
        None => return Ok(text.to_string()),
    };
    // Walk back from vstart over whitespace and ':' to the key string.
    let mut kstart = vstart;
    while kstart > 0 && matches!(b[kstart - 1], b' ' | b'\t' | b'\n' | b'\r') {
        kstart -= 1;
    }
    if kstart == 0 || b[kstart - 1] != b':' {
        return Err("could not find the key for removal".to_string());
    }
    kstart -= 1;
    while kstart > 0 && matches!(b[kstart - 1], b' ' | b'\t' | b'\n' | b'\r') {
        kstart -= 1;
    }
    if kstart == 0 || b[kstart - 1] != b'"' {
        return Err("could not find the key for removal".to_string());
    }
    // The key string starts at the opening quote: walk back over the
    // string, honouring escapes.
    let mut ks = kstart - 1;
    loop {
        if ks == 0 {
            return Err("could not find the key for removal".to_string());
        }
        ks -= 1;
        if b[ks] == b'"' {
            // Count preceding backslashes: odd => escaped, keep going.
            let mut bs = 0;
            let mut j = ks;
            while j > 0 && b[j - 1] == b'\\' {
                bs += 1;
                j -= 1;
            }
            if bs % 2 == 0 {
                break;
            }
        }
    }
    let mut kend = vend;
    // Prefer swallowing the following comma (and its trailing space);
    // otherwise swallow the preceding comma.
    let mut j = vend;
    while j < b.len() && matches!(b[j], b' ' | b'\t' | b'\n' | b'\r') {
        j += 1;
    }
    if j < b.len() && b[j] == b',' {
        kend = j + 1;
    } else {
        let mut k2 = ks;
        while k2 > 0 && matches!(b[k2 - 1], b' ' | b'\t' | b'\n' | b'\r') {
            k2 -= 1;
        }
        if k2 > 0 && b[k2 - 1] == b',' {
            ks = k2 - 1;
        }
    }
    let mut out = String::with_capacity(text.len());
    out.push_str(&text[..ks]);
    out.push_str(&text[kend..]);
    // If that was the only key, collapse the hollow shell so the
    // file reads `{}` instead of `{  }`.
    let compact: String = out.chars().filter(|c| !c.is_whitespace()).collect();
    if compact == "{}" {
        return Ok("{}\n".to_string());
    }
    Ok(out)
}

// ---------------------------------------------------------------- backup

/// The values Smooth mode needs to put everything back.
#[derive(Debug, Clone, PartialEq)]
pub struct SmoothBackup {
    pub refresh: u32,
    pub render_scale: f32,
    /// Path of the WiVRn config that was touched.
    pub wivrn_config: PathBuf,
    /// The raw JSON of the previous `encoder` value, or None if the
    /// key was absent (restore then removes the key again).
    pub wivrn_encoder: Option<String>,
}

fn backup_text(b: &SmoothBackup) -> String {
    let mut s = String::from("# vrdoctor smooth-mode backup — written by `vrdoctor smooth`; deleted by `vrdoctor smooth --restore`\n");
    s.push_str(&format!("refresh={}\n", b.refresh));
    s.push_str(&format!("render_scale={:.2}\n", b.render_scale));
    s.push_str(&format!("wivrn_config={}\n", b.wivrn_config.display()));
    match &b.wivrn_encoder {
        Some(v) => {
            let compact: String = v.chars().filter(|c| *c != '\n' && *c != '\r').collect();
            s.push_str(&format!("wivrn_encoder_present=1\nwivrn_encoder={compact}\n"));
        }
        None => s.push_str("wivrn_encoder_present=0\n"),
    }
    s
}

fn parse_backup(text: &str) -> Result<SmoothBackup, String> {
    let mut refresh = None;
    let mut render_scale = None;
    let mut wivrn_config = None;
    let mut present = None;
    let mut encoder = None;
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        match k.trim() {
            "refresh" => refresh = v.trim().parse().ok(),
            "render_scale" => render_scale = v.trim().parse().ok(),
            "wivrn_config" => wivrn_config = Some(PathBuf::from(v.trim())),
            "wivrn_encoder_present" => present = Some(matches!(v.trim(), "1" | "true")),
            "wivrn_encoder" => encoder = Some(v.trim().to_string()),
            _ => {}
        }
    }
    Ok(SmoothBackup {
        refresh: refresh.ok_or("backup is missing refresh")?,
        render_scale: render_scale.ok_or("backup is missing render_scale")?,
        wivrn_config: wivrn_config.ok_or("backup is missing wivrn_config")?,
        wivrn_encoder: match present {
            Some(true) => Some(encoder.ok_or("backup says an encoder was saved but has no value")?),
            _ => None,
        },
    })
}

// ---------------------------------------------------------------- plan/apply

/// One change Smooth mode is about to make, in plain words.
#[derive(Debug, Clone)]
pub struct SmoothChange {
    pub what: String,
    pub before: String,
    pub after: String,
}

/// Everything needed to apply (or dry-run) the preset, computed
/// without writing anything.
#[derive(Debug, Clone)]
pub struct SmoothPlan {
    pub wivrn_config: PathBuf,
    pub wivrn_exists: bool,
    pub prev_encoder: Option<String>,
    pub changes: Vec<SmoothChange>,
}

fn xdg_config_home(home: &Path) -> Option<PathBuf> {
    std::env::var_os("XDG_CONFIG_HOME").map(PathBuf::from).filter(|p| !p.as_os_str().is_empty()).or_else(|| Some(home.join(".config")))
}

/// Compute the plan for this machine. `cfg` is the current VRDoctor
/// config; `install` describes which WiVRn flavour is installed.
pub fn plan_smooth(cfg: &Config, home: &Path, install: WivrnInstall) -> SmoothPlan {
    let xdg = xdg_config_home(home);
    let wivrn_config = wivrn_config_path(home, xdg.as_deref(), install);
    let wivrn_exists = wivrn_config.exists();
    let prev_encoder = fs::read_to_string(&wivrn_config)
        .ok()
        .and_then(|t| json_get(&t, "encoder").ok().flatten());
    let mut changes = Vec::new();
    let enc_before = prev_encoder.clone().unwrap_or_else(|| "(not set)".to_string());
    if prev_encoder.as_deref() != Some(SMOOTH_ENCODER_JSON) {
        changes.push(SmoothChange {
            what: format!("WiVRn encoder (in {})", wivrn_config.display()),
            before: enc_before,
            after: "vaapi + h265".to_string(),
        });
    }
    if cfg.default_refresh != SMOOTH_REFRESH_HZ {
        changes.push(SmoothChange {
            what: "Refresh rate".to_string(),
            before: format!("{} Hz", cfg.default_refresh),
            after: format!("{SMOOTH_REFRESH_HZ} Hz"),
        });
    }
    if (cfg.render_scale - SMOOTH_RENDER_SCALE).abs() > f32::EPSILON {
        changes.push(SmoothChange {
            what: "VR resolution".to_string(),
            before: format!("{}%", (cfg.render_scale * 100.0).round() as i32),
            after: format!("{}%", (SMOOTH_RENDER_SCALE * 100.0).round() as i32),
        });
    }
    SmoothPlan { wivrn_config, wivrn_exists, prev_encoder, changes }
}

/// Apply the preset: save the backup, merge the WiVRn config, and
/// update `cfg` in place (the caller persists it with `save_config`).
/// Returns human-readable report lines.
pub fn apply_smooth(cfg: &mut Config, home: &Path, install: WivrnInstall) -> Result<Vec<String>, String> {
    let plan = plan_smooth(cfg, home, install);
    let backup = SmoothBackup {
        refresh: cfg.default_refresh,
        render_scale: cfg.render_scale,
        wivrn_config: plan.wivrn_config.clone(),
        wivrn_encoder: plan.prev_encoder.clone(),
    };
    // Write the backup FIRST — if anything below fails, restore can
    // still put the old values back. But never overwrite an existing
    // backup: restore must return to the state before Smooth mode was
    // first applied, not before the latest re-apply.
    let bp = backup_path();
    if !bp.exists() {
        if let Some(parent) = bp.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("could not create {}: {e}", parent.display()))?;
        }
        fs::write(&bp, backup_text(&backup)).map_err(|e| format!("could not write {}: {e}", bp.display()))?;
    }

    let mut report = Vec::new();
    if plan.changes.iter().any(|c| c.what.starts_with("WiVRn encoder")) {
        let existing = if plan.wivrn_exists {
            fs::read_to_string(&plan.wivrn_config).map_err(|e| format!("could not read {}: {e}", plan.wivrn_config.display()))?
        } else {
            String::new()
        };
        let merged = json_set(&existing, "encoder", SMOOTH_ENCODER_JSON)
            .map_err(|e| format!("{} is not a JSON object I can merge into ({e}) — left untouched; fix or delete it and try again", plan.wivrn_config.display()))?;
        if let Some(parent) = plan.wivrn_config.parent() {
            fs::create_dir_all(parent).map_err(|e| format!("could not create {}: {e}", parent.display()))?;
        }
        fs::write(&plan.wivrn_config, merged).map_err(|e| format!("could not write {}: {e}", plan.wivrn_config.display()))?;
    }
    cfg.default_refresh = SMOOTH_REFRESH_HZ;
    cfg.render_scale = SMOOTH_RENDER_SCALE;
    if plan.changes.is_empty() {
        report.push("Smooth mode is already on — nothing to change (90 Hz, 100%, VAAPI + H.265).".to_string());
    } else {
        for c in &plan.changes {
            report.push(format!("{}: {} → {}", c.what, c.before, c.after));
        }
    }
    report.push(format!(
        "Previous settings saved to {} — undo any time with `vrdoctor smooth --restore` (or the Settings tab).",
        bp.display()
    ));
    Ok(report)
}

/// Undo the last apply: restore every value from the backup file,
/// then delete the backup. Errors if no backup exists.
pub fn restore_smooth(cfg: &mut Config) -> Result<Vec<String>, String> {
    let bp = backup_path();
    let text = fs::read_to_string(&bp)
        .map_err(|_| "Nothing to restore — Smooth mode hasn't been applied (or it was already restored).".to_string())?;
    let backup = parse_backup(&text)?;
    let mut report = Vec::new();
    if backup.wivrn_config.exists() {
        let existing = fs::read_to_string(&backup.wivrn_config)
            .map_err(|e| format!("could not read {}: {e}", backup.wivrn_config.display()))?;
        let merged = match &backup.wivrn_encoder {
            Some(prev) => json_set(&existing, "encoder", prev)
                .map_err(|e| format!("could not merge the old encoder back into {} ({e})", backup.wivrn_config.display()))?,
            None => json_remove(&existing, "encoder")
                .map_err(|e| format!("could not remove the encoder key from {} ({e})", backup.wivrn_config.display()))?,
        };
        fs::write(&backup.wivrn_config, merged).map_err(|e| format!("could not write {}: {e}", backup.wivrn_config.display()))?;
        report.push(format!(
            "WiVRn encoder: {}",
            backup.wivrn_encoder.clone().unwrap_or_else(|| "(removed — it wasn't set before)".to_string())
        ));
    } else {
        report.push(format!("WiVRn config {} no longer exists — nothing to restore there.", backup.wivrn_config.display()));
    }
    cfg.default_refresh = backup.refresh;
    cfg.render_scale = backup.render_scale;
    report.push(format!("Refresh rate: back to {} Hz", backup.refresh));
    report.push(format!("VR resolution: back to {}%", (backup.render_scale * 100.0).round() as i32));
    let _ = fs::remove_file(&bp);
    Ok(report)
}

// ---------------------------------------------------------------- tests

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn unique_temp(prefix: &str) -> PathBuf {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::SeqCst);
        std::env::temp_dir().join(format!("{prefix}-{}-{n}", std::process::id()))
    }

    fn sample_wivrn() -> &'static str {
        "{\n  \"application\": [\"steam\", \"steam://launch/275850/VR\"],\n  \"port\": 9757,\n  \"encoder\": \"x264\",\n  \"tcp-only\": false\n}\n"
    }

    #[test]
    fn json_set_creates_fresh_object() {
        assert_eq!(json_set("", "encoder", SMOOTH_ENCODER_JSON).unwrap(), "{\n  \"encoder\": {\"encoder\": \"vaapi\", \"codec\": \"h265\"}\n}\n");
        assert_eq!(json_set("  \n", "encoder", "1").unwrap(), "{\n  \"encoder\": 1\n}\n");
    }

    #[test]
    fn json_set_adds_key_and_preserves_others() {
        let src = "{\n  \"port\": 9757,\n  \"tcp-only\": false\n}\n";
        let out = json_set(src, "encoder", SMOOTH_ENCODER_JSON).unwrap();
        assert!(out.contains("\"port\": 9757"), "{out}");
        assert!(out.contains("\"tcp-only\": false"), "{out}");
        assert!(out.contains(SMOOTH_ENCODER_JSON), "{out}");
        assert_eq!(json_get(&out, "encoder").unwrap().as_deref(), Some(SMOOTH_ENCODER_JSON));
    }

    #[test]
    fn json_set_replaces_nested_object_value() {
        let out = json_set(sample_wivrn(), "encoder", SMOOTH_ENCODER_JSON).unwrap();
        assert!(out.contains("\"application\": [\"steam\", \"steam://launch/275850/VR\"]"), "{out}");
        assert!(out.contains("\"port\": 9757"), "{out}");
        assert!(out.contains(SMOOTH_ENCODER_JSON), "{out}");
        assert!(!out.contains("\"x264\""), "{out}");
    }

    #[test]
    fn json_set_replaces_object_with_nested_braces_and_strings() {
        let src = "{\"encoder\": {\"encoder\": \"vulkan\", \"codec\": \"av1\", \"options\": {\"a\": \"b}c\"}}, \"port\": 9757}";
        let out = json_set(src, "encoder", SMOOTH_ENCODER_JSON).unwrap();
        assert_eq!(json_get(&out, "encoder").unwrap().as_deref(), Some(SMOOTH_ENCODER_JSON));
        assert_eq!(json_get(&out, "port").unwrap().as_deref(), Some("9757"));
    }

    #[test]
    fn json_set_on_empty_object() {
        assert_eq!(json_set("{}", "encoder", "1").unwrap(), "{\n  \"encoder\": 1\n}");
    }

    #[test]
    fn json_set_rejects_non_object() {
        assert!(json_set("not json", "encoder", "1").is_err());
        assert!(json_set("[1, 2]", "encoder", "1").is_err());
        assert!(json_set("{\"a\": }", "encoder", "1").is_err());
    }

    #[test]
    fn json_get_finds_string_number_and_object() {
        assert_eq!(json_get(sample_wivrn(), "encoder").unwrap().as_deref(), Some("\"x264\""));
        assert_eq!(json_get(sample_wivrn(), "port").unwrap().as_deref(), Some("9757"));
        assert_eq!(json_get(sample_wivrn(), "nope").unwrap(), None);
        let obj = json_set(sample_wivrn(), "encoder", SMOOTH_ENCODER_JSON).unwrap();
        assert_eq!(json_get(&obj, "encoder").unwrap().as_deref(), Some(SMOOTH_ENCODER_JSON));
    }

    #[test]
    fn json_remove_middle_first_last_and_only() {
        let mid = json_remove(sample_wivrn(), "port").unwrap();
        assert!(!mid.contains("\"port\""), "{mid}");
        assert!(mid.contains("\"encoder\": \"x264\""), "{mid}");
        assert!(mid.contains("\"tcp-only\": false"), "{mid}");
        assert!(json_get(&mid, "port").unwrap().is_none());

        let first = json_remove(sample_wivrn(), "application").unwrap();
        assert!(!first.contains("\"application\""), "{first}");
        assert!(json_get(&first, "port").unwrap().is_some());

        let last = json_remove(sample_wivrn(), "tcp-only").unwrap();
        assert!(!last.contains("\"tcp-only\""), "{last}");
        assert!(json_get(&last, "encoder").unwrap().is_some());

        let only = json_remove("{\"encoder\": \"x264\"}", "encoder").unwrap();
        assert_eq!(only, "{}\n");
        let only_pretty = json_remove("{\n  \"encoder\": {\"encoder\": \"vaapi\", \"codec\": \"h265\"}\n}\n", "encoder").unwrap();
        assert_eq!(only_pretty, "{}\n");
        assert!(json_remove(sample_wivrn(), "nope").unwrap() == sample_wivrn());
    }

    #[test]
    fn backup_round_trip() {
        let b = SmoothBackup {
            refresh: 120,
            render_scale: 1.5,
            wivrn_config: PathBuf::from("/home/test/.config/wivrn/config.json"),
            wivrn_encoder: Some("{\"encoder\": \"vulkan\", \"codec\": \"av1\"}".to_string()),
        };
        assert_eq!(parse_backup(&backup_text(&b)).unwrap(), b);
        let absent = SmoothBackup { wivrn_encoder: None, ..b.clone() };
        assert_eq!(parse_backup(&backup_text(&absent)).unwrap(), absent);
    }

    #[test]
    fn wivrn_path_prefers_existing_then_install() {
        let home = unique_temp("smooth-home");
        let native = home.join(".config/wivrn/config.json");
        let flatpak = home.join(".var/app/io.github.wivrn.wivrn/config/wivrn/config.json");
        // Neither exists: flatpak-only install -> flatpak path.
        assert_eq!(
            wivrn_config_path(&home, None, WivrnInstall { native: false, flatpak: true }),
            flatpak
        );
        // Neither exists: native present -> native path.
        assert_eq!(
            wivrn_config_path(&home, None, WivrnInstall { native: true, flatpak: false }),
            native
        );
        // Existing native config wins even for a flatpak-only install.
        fs::create_dir_all(native.parent().unwrap()).unwrap();
        fs::write(&native, "{}\n").unwrap();
        assert_eq!(
            wivrn_config_path(&home, None, WivrnInstall { native: false, flatpak: true }),
            native
        );
        let _ = fs::remove_dir_all(&home);
    }

    /// Run apply + restore against a scratch HOME. The real
    /// `backup_path()` points at the real config dir, so this test
    /// drives the pieces directly instead of `apply_smooth`.
    #[test]
    fn apply_restore_round_trip_with_existing_encoder() {
        let home = unique_temp("smooth-rt1");
        let wivrn = home.join(".config/wivrn/config.json");
        fs::create_dir_all(wivrn.parent().unwrap()).unwrap();
        fs::write(&wivrn, sample_wivrn()).unwrap();
        // Simulate apply: merge + record backup.
        let prev = json_get(&fs::read_to_string(&wivrn).unwrap(), "encoder").unwrap();
        let merged = json_set(&fs::read_to_string(&wivrn).unwrap(), "encoder", SMOOTH_ENCODER_JSON).unwrap();
        fs::write(&wivrn, &merged).unwrap();
        let after = fs::read_to_string(&wivrn).unwrap();
        assert_eq!(json_get(&after, "encoder").unwrap().as_deref(), Some(SMOOTH_ENCODER_JSON));
        assert!(after.contains("\"port\": 9757"));
        // Simulate restore: previous value was the string "x264".
        let restored = json_set(&after, "encoder", prev.as_deref().unwrap()).unwrap();
        assert_eq!(json_get(&restored, "encoder").unwrap().as_deref(), Some("\"x264\""));
        assert!(restored.contains("\"application\""));
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn apply_restore_round_trip_with_absent_encoder() {
        let home = unique_temp("smooth-rt2");
        let wivrn = home.join(".config/wivrn/config.json");
        fs::create_dir_all(wivrn.parent().unwrap()).unwrap();
        let src = "{\n  \"port\": 9757\n}\n";
        fs::write(&wivrn, src).unwrap();
        let merged = json_set(src, "encoder", SMOOTH_ENCODER_JSON).unwrap();
        assert_eq!(json_get(&merged, "encoder").unwrap().as_deref(), Some(SMOOTH_ENCODER_JSON));
        // Restore removes the key again, leaving the original intact.
        let restored = json_remove(&merged, "encoder").unwrap();
        assert_eq!(restored, src);
        let _ = fs::remove_dir_all(&home);
    }

    #[test]
    fn plan_lists_only_real_changes() {
        let home = unique_temp("smooth-plan");
        let mut cfg = Config::default(); // 90 Hz, 1.0 already
        let plan = plan_smooth(&cfg, &home, WivrnInstall { native: true, flatpak: false });
        // WiVRn config doesn't exist yet, so the encoder change is listed;
        // refresh/scale already match, so they are not.
        assert_eq!(plan.changes.len(), 1);
        assert!(plan.changes[0].what.starts_with("WiVRn encoder"));
        cfg.default_refresh = 120;
        cfg.render_scale = 1.5;
        let plan2 = plan_smooth(&cfg, &home, WivrnInstall { native: true, flatpak: false });
        assert_eq!(plan2.changes.len(), 3);
        assert!(plan2.changes.iter().any(|c| c.after == "90 Hz"));
        assert!(plan2.changes.iter().any(|c| c.after == "100%"));
        let _ = fs::remove_dir_all(&home);
    }
}
