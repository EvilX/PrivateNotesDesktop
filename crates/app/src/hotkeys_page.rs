//! Страница «Клавиши» в настройках.

use crate::dialogs::confirm;
use crate::hotkeys::{self, Hotkey, Refusal};
use crate::settings::not_saved;
use crate::tr;
use adw::prelude::*;
use gtk::{gdk, glib};
use std::rc::{Rc, Weak};

struct Row {
    hotkey: Hotkey,
    accel: gtk::Label,
    reset: gtk::Button,
}

struct Page {
    dialog: glib::WeakRef<adw::PreferencesDialog>,
    rows: Vec<Row>,
}

pub fn build(dialog: &adw::PreferencesDialog) -> adw::PreferencesPage {
    let widget = adw::PreferencesPage::builder()
        .title(tr!("Shortcuts", "Клавиши"))
        .icon_name("input-keyboard-symbolic")
        .build();
    let page = Rc::new_cyclic(|this: &Weak<Page>| {
        let actions = adw::PreferencesGroup::builder().title(tr!("Actions", "Действия")).build();
        let projects = adw::PreferencesGroup::builder()
            .title(tr!("Projects", "Проекты"))
            .description(tr!(
                "The number is the place of the tab, from left to right",
                "Номер — это место вкладки слева направо"
            ))
            .build();
        widget.add(&actions);
        widget.add(&projects);
        let rows = Hotkey::all().map(|hotkey| {
            let group = if let Hotkey::Project(_) = hotkey { &projects } else { &actions };
            row(this, group, hotkey)
        });
        Page { dialog: dialog.downgrade(), rows: rows.collect() }
    });
    page.update();

    let all = gtk::Button::builder()
        .label(tr!("Reset All", "Сбросить все"))
        .halign(gtk::Align::Center)
        .css_classes(["pill"])
        .build();
    let bottom = adw::PreferencesGroup::new();
    bottom.add(&all);
    widget.add(&bottom);
    // Кнопка владеет страницей, остальные держат слабые ссылки.
    all.connect_clicked(move |_| {
        let defaults: Vec<_> = Hotkey::all().map(|h| (h, Some(h.default()))).collect();
        page.save(&defaults);
    });
    widget
}

fn row(page: &Weak<Page>, group: &adw::PreferencesGroup, hotkey: Hotkey) -> Row {
    let accel = gtk::Label::builder().css_classes(["dim-label"]).build();
    let tip = tr!("Reset", "Вернуть исходное");
    let reset = gtk::Button::builder()
        .icon_name("edit-undo-symbolic")
        .tooltip_text(tip)
        .valign(gtk::Align::Center)
        .css_classes(["flat"])
        .build();
    reset.update_property(&[gtk::accessible::Property::Label(&format!(
        "{tip}: {}",
        hotkey.title()
    ))]);
    let row = adw::ActionRow::builder().title(hotkey.title()).activatable(true).build();
    row.add_suffix(&accel);
    row.add_suffix(&reset);
    group.add(&row);
    let this = page.clone();
    row.connect_activated(move |_| {
        if let Some(page) = this.upgrade() {
            page.ask(hotkey);
        }
    });
    let this = page.clone();
    reset.connect_clicked(move |_| {
        if let Some(page) = this.upgrade() {
            page.assign(hotkey, hotkey.default());
        }
    });
    Row { hotkey, accel, reset }
}

impl Page {
    fn update(&self) {
        for row in &self.rows {
            let accel = row.hotkey.get().map(|accel| hotkeys::label(&accel));
            row.accel.set_label(accel.as_deref().unwrap_or(tr!("Disabled", "Отключено")));
            row.reset.set_sensitive(!row.hotkey.is_default());
        }
    }

    /// В окне входа приложения может не быть: тогда клавиши назначит главное окно.
    fn app(&self) -> Option<gtk::Application> {
        self.dialog.upgrade()?.root().and_downcast::<gtk::Window>()?.application()
    }

    fn save(&self, changes: &[(Hotkey, Option<String>)]) {
        let app = self.app();
        for (hotkey, accel) in changes {
            if let Err(e) = hotkey.set(accel.as_deref()) {
                if let Some(dialog) = self.dialog.upgrade() {
                    not_saved(&dialog, &e);
                }
                break;
            }
            if let Some(app) = &app {
                hotkeys::apply(app, &hotkey.action());
            }
        }
        self.update();
    }

    /// Назначает сочетание. Если оно занято, сначала спрашивает.
    fn assign(self: &Rc<Self>, hotkey: Hotkey, accel: String) {
        let Some(other) = hotkey.conflict(&accel) else {
            return self.save(&[(hotkey, Some(accel))]);
        };
        let Some(dialog) = self.dialog.upgrade() else { return };
        let body = tr!(
            "{key} is used for “{other}”. That action will be left without a shortcut",
            "{key} уже назначено действию «{other}». Оно останется без клавиши"
        )
        .replace("{key}", &hotkeys::label(&accel))
        .replace("{other}", &other.title());
        let this = Rc::downgrade(self);
        confirm(
            &dialog,
            tr!("Reassign the Shortcut?", "Переназначить сочетание?"),
            &body,
            tr!("Reassign", "Переназначить"),
            move || {
                if let Some(page) = this.upgrade() {
                    page.save(&[(other, None), (hotkey, Some(accel.clone()))]);
                }
            },
        );
    }

    /// Ждёт нажатия нового сочетания.
    fn ask(self: &Rc<Self>, hotkey: Hotkey) {
        let Some(parent) = self.dialog.upgrade() else { return };
        let hint = tr!(
            "Press a new shortcut. Esc cancels, Backspace disables the shortcut",
            "Нажмите новое сочетание. Esc — отмена, Backspace — отключить"
        );
        let dialog = adw::AlertDialog::new(Some(&hotkey.title()), Some(hint));
        dialog.add_response("cancel", tr!("Cancel", "Отмена"));
        dialog.set_close_response("cancel");

        // Иначе нажатое сочетание сработало бы, а не записалось.
        if let Some(app) = self.app() {
            let saved = hotkeys::suspend(&app);
            dialog.connect_closed(move |_| hotkeys::resume(&app, &saved));
        }
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let (this, weak) = (Rc::downgrade(self), dialog.downgrade());
        keys.connect_key_pressed(move |keys, key, _, state| {
            let (Some(page), Some(dialog)) = (this.upgrade(), weak.upgrade()) else {
                return glib::Propagation::Proceed;
            };
            let event = keys.current_event().and_then(|e| e.downcast::<gdk::KeyEvent>().ok());
            if event.as_ref().is_some_and(|event| event.is_modifier()) {
                return glib::Propagation::Proceed;
            }
            let key = event.as_ref().map_or(key, hotkeys::latin);
            let plain = (state & gtk::accelerator_get_default_mod_mask()).is_empty();
            let chosen = match key {
                gdk::Key::Escape if plain => {
                    dialog.close();
                    return glib::Propagation::Stop;
                }
                gdk::Key::BackSpace if plain => None,
                _ => match hotkeys::accept(key, state) {
                    Ok(accel) => Some(accel),
                    Err(refusal) => {
                        dialog.set_body(match refusal {
                            Refusal::NeedsModifier => tr!(
                                "Add Ctrl or Alt, or use F1–F12",
                                "Добавьте Ctrl или Alt либо выберите F1–F12"
                            ),
                            Refusal::Reserved => tr!(
                                "This shortcut is already used by the app. Press another one",
                                "Это сочетание уже занято приложением. Нажмите другое"
                            ),
                        });
                        return glib::Propagation::Stop;
                    }
                },
            };
            // Новые клавиши назначаются после того, как вернутся прежние.
            let page = Rc::downgrade(&page);
            dialog.connect_closed(move |_| {
                let Some(page) = page.upgrade() else { return };
                match &chosen {
                    Some(accel) => page.assign(hotkey, accel.clone()),
                    None => page.save(&[(hotkey, None)]),
                }
            });
            dialog.close();
            glib::Propagation::Stop
        });
        dialog.add_controller(keys);
        dialog.present(Some(&parent));
    }
}
