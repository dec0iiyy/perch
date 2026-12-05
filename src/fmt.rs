//! Human-friendly numbers for the menu.

const KIB: f64 = 1024.0;

/// `1.2 GB`, `340 MB`, `12 KB`, binary units like Activity Monitor.
pub fn bytes(n: u64) -> String {
    let mut v = n as f64;
    for unit in ["B", "KB", "MB", "GB"] {
        if v < KIB {
            return match unit {
                "B" => format!("{v:.0} {unit}"),
                _ if v < 10.0 => format!("{v:.1} {unit}"),
                _ => format!("{v:.0} {unit}"),
            };
        }
        v /= KIB;
    }
    format!("{v:.1} TB")
}

/// `1.2 MB/s`.
pub fn rate(per_sec: u64) -> String {
    format!("{}/s", bytes(per_sec))
}

/// `3d 4h`, `5h 12m`, `7m`.
pub fn uptime(secs: u64) -> String {
    let (d, h, m) = (secs / 86_400, secs / 3_600 % 24, secs / 60 % 60);
    match (d, h) {
        (0, 0) => format!("{m}m"),
        (0, _) => format!("{h}h {m}m"),
        _ => format!("{d}d {h}h"),
    }
}

/// `6.8 W` below ten watts, `14 W` above.
pub fn watts(w: f32) -> String {
    if w < 10.0 {
        format!("{w:.1} W")
    } else {
        format!("{w:.0} W")
    }
}

/// `3.2 GHz` from MHz.
pub fn ghz(mhz: u32) -> String {
    format!("{:.1} GHz", f64::from(mhz) / 1000.0)
}

/// Cuts a long name to `max` characters with an ellipsis.
pub fn clip(name: &str, max: usize) -> String {
    if name.chars().count() <= max {
        name.to_owned()
    } else {
        let cut: String = name.chars().take(max - 1).collect();
        format!("{cut}…")
    }
}
