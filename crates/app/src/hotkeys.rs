//! Горячие клавиши: какие есть, какие можно поменять и где они хранятся.

use crate::{config, editor, tr};
use adw::prelude::*;
use gtk::glib::translate::IntoGlib;
use gtk::{gdk, glib};

/// На сколько первых проектов есть клавиши.
pub const PROJECTS: usize = 9;

/// Действия окна, клавиши которых не настраиваются.
const FIXED: [(&str, &[&str]); 6] = [
    ("search", &["<Control>f"]),
    ("settings", &["<Control>comma"]),
    ("close", &["<Control>w", "<Control>q"]),
    ("zoom-in", &["<Control>plus", "<Control>equal", "<Control>KP_Add"]),
    ("zoom-out", &["<Control>minus", "<Control>KP_Subtract"]),
    ("zoom-reset", &["<Control>0", "<Control>KP_0"]),
];

/// Запасная клавиша обновления, остаётся при любой настройке.
const REFRESH: &str = "F5";

/// Клавиши самого GTK: правка текста и меню.
const SYSTEM: [&str; 9] = [
    "<Control>c",
    "<Control>v",
    "<Control>x",
    "<Control>a",
    "<Control>slash",
    "<Control>backslash",
    "F10",
    "<Shift>F10",
    "<Alt>F4",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Hotkey {
    NewNote,
    Refresh,
    /// Место вкладки, считая с нуля.
    Project(usize),
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Без Ctrl или Alt клавиша мешала бы печатать.
    NeedsModifier,
    /// Занято действием, которое не настраивается.
    Reserved,
}

impl Hotkey {
    pub fn all() -> impl Iterator<Item = Hotkey> {
        [Hotkey::NewNote, Hotkey::Refresh].into_iter().chain((0..PROJECTS).map(Hotkey::Project))
    }

    /// Имя действия окна.
    pub fn action(self) -> String {
        match self {
            Hotkey::NewNote => "new-note".into(),
            Hotkey::Refresh => "sync".into(),
            Hotkey::Project(place) => format!("project-{}", place + 1),
        }
    }

    pub fn title(self) -> String {
        match self {
            Hotkey::NewNote => tr!("New Note", "Новая заметка").into(),
            Hotkey::Refresh => tr!("Refresh", "Обновление").into(),
            Hotkey::Project(place) => format!("{} {}", tr!("Project", "Проект"), place + 1),
        }
    }

    pub fn default(self) -> String {
        match self {
            Hotkey::NewNote => "<Control>n".into(),
            Hotkey::Refresh => "<Control>r".into(),
            Hotkey::Project(place) => format!("<Alt>{}", place + 1),
        }
    }

    fn key(self) -> String {
        format!("key-{}", self.action())
    }

    /// Выбранное сочетание. `None` — отключено.
    pub fn get(self) -> Option<String> {
        match config::get(&self.key()) {
            Some(saved) if saved.is_empty() => None,
            // Испорченное значение не должно оставить действие без клавиши.
            Some(saved) => canonical(&saved).or_else(|| canonical(&self.default())),
            None => canonical(&self.default()),
        }
    }

    pub fn set(self, accel: Option<&str>) -> Result<(), glib::Error> {
        config::set(&self.key(), accel.unwrap_or_default())
    }

    pub fn is_default(self) -> bool {
        self.get() == canonical(&self.default())
    }

    /// Другое действие с этим же сочетанием.
    pub fn conflict(self, accel: &str) -> Option<Hotkey> {
        let accel = canonical(accel)?;
        Hotkey::all().find(|other| *other != self && other.get().as_ref() == Some(&accel))
    }
}

/// Единая запись сочетания, чтобы их можно было сравнивать.
fn canonical(accel: &str) -> Option<String> {
    let (key, modifiers) = gtk::accelerator_parse(accel)?;
    Some(gtk::accelerator_name(key, modifiers).into())
}

pub fn label(accel: &str) -> String {
    gtk::accelerator_parse(accel)
        .map(|(key, modifiers)| gtk::accelerator_get_label(key, modifiers).into())
        .unwrap_or_default()
}

fn reserved(accel: &str) -> bool {
    let fixed = FIXED.iter().flat_map(|(_, keys)| keys.iter().copied());
    let text = editor::KEYS.iter().map(|(key, _)| *key);
    fixed
        .chain(text)
        .chain(SYSTEM)
        .chain([REFRESH])
        .any(|key| canonical(key).as_deref() == Some(accel))
}

/// Двигают курсор, стирают и вставляют текст вместе с любыми модификаторами.
fn edits_text(key: gdk::Key) -> bool {
    use gdk::Key;
    matches!(
        key,
        Key::Left
            | Key::Right
            | Key::Up
            | Key::Down
            | Key::Home
            | Key::End
            | Key::Page_Up
            | Key::Page_Down
            | Key::BackSpace
            | Key::Delete
            | Key::Insert
            | Key::Return
            | Key::KP_Enter
            | Key::Tab
            | Key::ISO_Left_Tab
            | Key::Escape
            | Key::space
    )
}

/// Сочетание из нажатия, если его можно назначить.
pub fn accept(key: gdk::Key, modifiers: gdk::ModifierType) -> Result<String, Refusal> {
    use gdk::ModifierType as M;
    let key = key.to_lower();
    let modifiers = modifiers & gtk::accelerator_get_default_mod_mask();
    let function =
        (gdk::Key::F1.into_glib()..=gdk::Key::F12.into_glib()).contains(&key.into_glib());
    if !function && !modifiers.intersects(M::CONTROL_MASK | M::ALT_MASK) {
        return Err(Refusal::NeedsModifier);
    }
    let accel = String::from(gtk::accelerator_name(key, modifiers));
    if edits_text(key) || reserved(&accel) {
        return Err(Refusal::Reserved);
    }
    Ok(accel)
}

/// Клавиша события. Для кириллицы — латинская буква на той же клавише, чтобы
/// сочетание действовало в обеих раскладках.
pub fn latin(event: &gdk::KeyEvent) -> gdk::Key {
    let key = event.keyval();
    let ascii = |key: &gdk::Key| key.to_unicode().is_some_and(|c| c.is_ascii_graphic());
    if key.to_unicode().is_none_or(|c| c.is_ascii()) {
        return key;
    }
    let same = event.display().and_then(|display| display.map_keycode(event.keycode()));
    same.into_iter()
        .flatten()
        .find(|(at, key)| at.level() == event.level() as i32 && ascii(key))
        .map_or(key, |(_, key)| key)
}

/// Клавиши действия окна.
pub fn accels(action: &str) -> Vec<String> {
    if let Some(hotkey) = Hotkey::all().find(|hotkey| hotkey.action() == action) {
        let spare = (hotkey == Hotkey::Refresh).then(|| REFRESH.to_owned());
        return hotkey.get().into_iter().chain(spare).collect();
    }
    let fixed = FIXED.iter().find(|(name, _)| *name == action);
    fixed.map(|(_, keys)| keys.iter().map(|key| (*key).to_owned()).collect()).unwrap_or_default()
}

/// Назначает клавиши действию `name` главного окна.
pub fn apply(app: &impl IsA<gtk::Application>, name: &str) {
    let accels = accels(name);
    let accels: Vec<&str> = accels.iter().map(String::as_str).collect();
    app.set_accels_for_action(&format!("win.{name}"), &accels);
}

/// Отключает все клавиши приложения. Возвращает действия, которым их вернуть.
pub fn suspend(app: &impl IsA<gtk::Application>) -> Vec<(String, Vec<String>)> {
    let actions = app.list_action_descriptions().into_iter().map(|action| {
        let accels = app.accels_for_action(&action).into_iter().map(Into::into).collect();
        app.set_accels_for_action(&action, &[]);
        (action.into(), accels)
    });
    actions.collect()
}

pub fn resume(app: &impl IsA<gtk::Application>, saved: &[(String, Vec<String>)]) {
    for (action, accels) in saved {
        let accels: Vec<&str> = accels.iter().map(String::as_str).collect();
        app.set_accels_for_action(action, &accels);
    }
}
