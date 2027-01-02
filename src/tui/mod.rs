//! Interactive Ratatui terminal interface (enabled via the `tui` Cargo feature).

pub mod app;
pub mod runner;
pub mod ui;

fn format_iec(value: f64, units: [&str; 5]) -> String {
    if !value.is_finite() || value <= 0.0 {
        return format!("0 {}", units[0]);
    }
    if value < 1024.0 {
        return format!("{value:.0} {}", units[0]);
    }
    let mut scaled = value;
    let mut idx = 0;
    while scaled >= 1024.0 && idx + 1 < units.len() {
        scaled /= 1024.0;
        idx += 1;
    }
    format!("{scaled:.1} {}", units[idx])
}

#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    format_iec(bytes as f64, ["B", "KiB", "MiB", "GiB", "TiB"])
}

#[must_use]
pub fn format_rate(bytes_per_sec: f64) -> String {
    format_iec(bytes_per_sec, ["B/s", "KiB/s", "MiB/s", "GiB/s", "TiB/s"])
}

#[must_use]
pub fn format_count(n: u64) -> String {
    let digits = n.to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3);
    for (idx, ch) in digits.chars().rev().enumerate() {
        if idx > 0 && idx % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out.chars().rev().collect()
}
