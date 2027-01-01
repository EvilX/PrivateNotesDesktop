//! Когда приложение проверяет, нет ли на сервере нового.

use crate::config;
use gtk::glib;
use std::time::Duration;

/// Период в минутах. 0 — только вручную.
pub const MINUTES: [u64; 5] = [0, 5, 15, 30, 60];
const DEFAULT: usize = 1;
const INTERVAL: &str = "sync-interval";
const AT_START: &str = "sync-at-start";

pub fn index() -> usize {
    let saved = config::get(INTERVAL).and_then(|minutes| minutes.parse().ok());
    saved.and_then(|saved: u64| MINUTES.iter().position(|m| *m == saved)).unwrap_or(DEFAULT)
}

pub fn set(index: usize) -> Result<(), glib::Error> {
    config::set(INTERVAL, &MINUTES[index].to_string())
}

/// `None` — только вручную.
pub fn interval() -> Option<Duration> {
    Some(MINUTES[index()]).filter(|m| *m > 0).map(|m| Duration::from_secs(m * 60))
}

pub fn at_start() -> bool {
    config::get(AT_START).as_deref() != Some("false")
}

pub fn set_at_start(on: bool) -> Result<(), glib::Error> {
    config::set(AT_START, if on { "true" } else { "false" })
}
