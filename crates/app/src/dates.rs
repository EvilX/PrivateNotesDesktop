//! Дата и время по настройкам системы. Формат времени можно выбрать в настройках.

use crate::config;
use gtk::prelude::*;
use gtk::{gio, glib};
use std::sync::atomic::{AtomicUsize, Ordering};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TimeFormat {
    Auto,
    H24,
    H12,
}

pub const FORMATS: [(&str, TimeFormat); 3] =
    [("auto", TimeFormat::Auto), ("24", TimeFormat::H24), ("12", TimeFormat::H12)];

const KEY: &str = "time-format";
const UNKNOWN: usize = usize::MAX;
static CURRENT: AtomicUsize = AtomicUsize::new(UNKNOWN);

pub fn index() -> usize {
    if CURRENT.load(Ordering::Relaxed) == UNKNOWN {
        let saved = config::get(KEY).unwrap_or_default();
        let index = FORMATS.iter().position(|(name, _)| *name == saved).unwrap_or(0);
        CURRENT.store(index, Ordering::Relaxed);
    }
    CURRENT.load(Ordering::Relaxed)
}

pub fn set(index: usize) -> Result<(), glib::Error> {
    config::set(KEY, FORMATS[index].0)?;
    CURRENT.store(index, Ordering::Relaxed);
    Ok(())
}

/// `gnome` — переключатель часов GNOME, `sample` — время 13:05 в локали системы.
pub fn twelve_hours(format: TimeFormat, gnome: Option<&str>, sample: &str) -> bool {
    match (format, gnome) {
        (TimeFormat::H12, _) => true,
        (TimeFormat::H24, _) => false,
        (TimeFormat::Auto, Some(gnome)) => gnome == "12h",
        (TimeFormat::Auto, None) => {
            let digits = sample.trim_start_matches(|c: char| !c.is_ascii_digit());
            let end = digits.find(|c: char| !c.is_ascii_digit()).unwrap_or(digits.len());
            digits[..end].parse() == Ok(1)
        }
    }
}

/// `sample` — 25 ноября 2033 года в локали системы.
pub fn month_first(sample: &str) -> bool {
    matches!((sample.find("11"), sample.find("25")), (Some(month), Some(day)) if month < day)
}

fn sample(format: &str) -> String {
    let date = glib::DateTime::from_local(2033, 11, 25, 13, 5, 0.0);
    date.and_then(|d| d.format(format)).map(Into::into).unwrap_or_default()
}

fn gnome_clock() -> Option<String> {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").ok()?;
    if !desktop.split(':').any(|name| name == "GNOME") {
        return None;
    }
    let id = "org.gnome.desktop.interface";
    let schema = gio::SettingsSchemaSource::default()?.lookup(id, true)?;
    schema.has_key("clock-format").then(|| gio::Settings::new(id).string("clock-format").into())
}

fn local(iso: &str) -> Option<glib::DateTime> {
    glib::DateTime::from_iso8601(iso, None).and_then(|d| d.to_local()).ok()
}

fn time(date: &glib::DateTime) -> String {
    let text = |format| date.format(format).map(String::from).unwrap_or_default();
    if twelve_hours(FORMATS[index()].1, gnome_clock().as_deref(), &sample("%X")) {
        // Во многих локалях нет обозначений половины дня.
        let half = Some(text("%p")).filter(|half| !half.trim().is_empty());
        let half = half.unwrap_or_else(|| if date.hour() < 12 { "AM" } else { "PM" }.into());
        format!("{} {half}", text("%-I:%M"))
    } else {
        text("%H:%M")
    }
}

/// Сегодня — время, в этом году — день и месяц, иначе полная дата.
pub fn short(iso: &str) -> String {
    let Some(date) = local(iso) else { return String::new() };
    let format = match glib::DateTime::now_local() {
        Ok(now) if now.ymd() == date.ymd() => return time(&date),
        Ok(now) if now.year() == date.year() && month_first(&sample("%x")) => "%b %-d",
        Ok(now) if now.year() == date.year() => "%-d %b",
        _ => "%x",
    };
    date.format(format).map(Into::into).unwrap_or_default()
}

pub fn full(iso: &str) -> String {
    let Some(date) = local(iso) else { return String::new() };
    let day = date.format("%x").map(String::from).unwrap_or_default();
    format!("{day}, {}", time(&date))
}
