mod common;

use common::FakeRemote;
use private_notes_core::remote::{Remote, RemoteError};
use private_notes_core::store::{Id, NoteFilter, Store};
use private_notes_core::sync::{SyncError, sync_once};
use std::cell::Cell;
use std::path::PathBuf;
use std::time::Duration;

const PNG: &[u8] = b"\x89PNG\r\n\x1a\nimage";
const SUFFIX: &str = "(конфликт)";

struct Device {
    _dir: tempfile::TempDir,
    path: PathBuf,
    store: Store,
}

impl Device {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("data");
        let store = Store::open(&path).unwrap();
        Device { _dir: dir, path, store }
    }

    fn sync(&self, remote: &FakeRemote) {
        sync_once(&self.store, remote, SUFFIX, &|| ()).unwrap();
    }

    fn project(&self) -> Id {
        self.store.projects().unwrap()[0].id
    }

    /// Заголовок и текст всех заметок по порядку заголовков.
    fn notes(&self) -> Vec<(String, String)> {
        let mut out = Vec::new();
        for project in self.store.projects().unwrap() {
            for info in self.store.notes(project.id, NoteFilter::All).unwrap() {
                let note = self.store.note(info.id).unwrap().unwrap();
                out.push((note.info.title, note.text));
            }
        }
        out.sort();
        out
    }

    fn note_id(&self, title: &str) -> Id {
        let notes = self.store.notes(self.project(), NoteFilter::All).unwrap();
        notes.iter().find(|n| n.title == title).unwrap().id
    }
}

fn pair(title: &str, text: &str) -> (String, String) {
    (title.into(), text.into())
}

/// Устройство и сервер с одной общей заметкой «t».
fn shared() -> (Device, FakeRemote, uuid::Uuid, Id) {
    let remote = FakeRemote::new();
    let project = remote.add_project("Дом");
    let server = remote.add_note(project, None, "t", "старый");
    let device = Device::new();
    device.sync(&remote);
    let local = device.note_id("t");
    (device, remote, server, local)
}

#[test]
fn offline_work_reaches_server() {
    let device = Device::new();
    let store = &device.store;
    let project = store.create_project("Дом").unwrap();
    let a = store.create_category(project, None, "1").unwrap();
    let b = store.create_category(project, Some(a), "2").unwrap();
    let c = store.create_category(project, Some(b), "3").unwrap();
    let note = store.create_note(project, Some(c)).unwrap();
    store.save_note(note, "Ремонт", "# План").unwrap();

    let remote = FakeRemote::new();
    device.sync(&remote);

    let categories = remote.all_categories();
    let find = |name: &str| categories.iter().find(|c| c.name == name).unwrap();
    assert_eq!(find("3").parent, Some(find("2").id));
    assert_eq!(find("2").parent, Some(find("1").id));
    let notes = remote.all_notes();
    assert_eq!(notes.len(), 1);
    assert_eq!(notes[0].info.category, Some(find("3").id));
    assert_eq!(notes[0].text, "# План");
    assert_eq!(store.pending().unwrap().count, 0);

    let other = Device::new();
    other.sync(&remote);
    assert_eq!(other.notes(), device.notes());
}

#[test]
fn second_sync_sends_nothing() {
    let (device, remote, _, note) = shared();
    device.store.save_note(note, "t", "новый").unwrap();
    device.sync(&remote);
    remote.clear_calls();
    device.sync(&remote);
    assert_eq!(remote.calls(), ["projects", "categories", "notes"]);
}

#[test]
fn edit_during_push_survives() {
    let (device, remote, server, note) = shared();
    device.store.save_note(note, "t", "первый").unwrap();
    let path = device.path.clone();
    remote.on_next("update_note", move |_| {
        Store::open(&path).unwrap().save_note(note, "t", "второй").unwrap();
    });
    device.sync(&remote);
    device.sync(&remote);
    assert_eq!(device.notes(), [pair("t", "второй")]);
    assert_eq!(remote.note(server).unwrap().text, "второй");
    assert_eq!(device.store.pending().unwrap().count, 0);
}

#[test]
fn delete_during_create_reaches_server() {
    let (device, remote, ..) = shared();
    let note = device.store.create_note(device.project(), None).unwrap();
    let path = device.path.clone();
    remote.on_next("create_note", move |_| {
        Store::open(&path).unwrap().delete_note(note).unwrap();
    });
    device.sync(&remote);
    device.sync(&remote);
    assert_eq!(remote.all_notes().len(), 1);
    assert_eq!(device.notes().len(), 1);
}

#[test]
fn conflict_keeps_both() {
    let (device, remote, server, note) = shared();
    device.store.save_note(note, "t", "мой").unwrap();
    remote.edit_note(server, "t", "чужой");
    device.sync(&remote);
    let expected = [pair("t", "чужой"), pair("t (конфликт)", "мой")];
    assert_eq!(device.notes(), expected);
    // Открытая заметка остаётся той же строкой.
    assert_eq!(device.store.note(note).unwrap().unwrap().text, "чужой");
    device.sync(&remote);
    let other = Device::new();
    other.sync(&remote);
    assert_eq!(other.notes(), expected);
}

#[test]
fn conflict_title_fits_the_limit() {
    let (device, remote, server, note) = shared();
    device.store.save_note(note, &"я".repeat(500), "мой").unwrap();
    remote.edit_note(server, "t", "чужой");
    device.sync(&remote);
    let (title, _) = device.notes().into_iter().find(|(_, text)| text == "мой").unwrap();
    assert_eq!(title.chars().count(), 500);
    assert!(title.ends_with(" (конфликт)"));
}

#[test]
fn same_content_no_copy() {
    let (device, remote, server, note) = shared();
    device.store.save_note(note, "t", "одинаково").unwrap();
    remote.edit_note(server, "t", "одинаково");
    device.sync(&remote);
    assert_eq!(device.notes(), [pair("t", "одинаково")]);
    assert_eq!(device.store.pending().unwrap().count, 0);
}

#[test]
fn move_and_remote_text_merge() {
    let (device, remote, server, note) = shared();
    let category = device.store.create_category(device.project(), None, "Кухня").unwrap();
    device.store.move_note(note, device.project(), Some(category)).unwrap();
    remote.edit_note(server, "t", "чужой");
    device.sync(&remote);
    assert_eq!(device.notes(), [pair("t", "чужой")]);
    assert_eq!(device.store.note(note).unwrap().unwrap().info.category, Some(category));
    let on_server = remote.note(server).unwrap();
    assert_eq!(on_server.text, "чужой");
    assert_eq!(on_server.info.category, Some(remote.all_categories()[0].id));
}

#[test]
fn edited_here_deleted_there_recreated() {
    let (device, remote, server, note) = shared();
    device.store.save_note(note, "t", "мой").unwrap();
    remote.remove_note(server);
    device.sync(&remote);
    assert_eq!(device.notes(), [pair("t", "мой")]);
    assert_eq!(remote.all_notes()[0].text, "мой");
}

#[test]
fn edited_here_project_deleted_there_recreated() {
    let remote = FakeRemote::new();
    let project = remote.add_project("Дом");
    let outer = remote.add_category(project, None, "Кухня");
    let inner = remote.add_category(project, Some(outer), "Техника");
    remote.add_category(project, None, "Сад");
    remote.add_note(project, Some(inner), "t", "старый");
    remote.add_note(project, None, "лишняя", "");
    let device = Device::new();
    device.sync(&remote);
    device.store.save_note(device.note_id("t"), "t", "мой").unwrap();
    remote.remove_project(project);

    device.sync(&remote);
    device.sync(&remote);

    assert_eq!(device.notes(), [pair("t", "мой")]);
    assert_eq!(remote.all_projects().len(), 1);
    let names: Vec<_> = remote.all_categories().into_iter().map(|c| c.name).collect();
    assert_eq!(names, ["Кухня", "Техника"]);
    assert_eq!(remote.all_notes().len(), 1);
    assert_eq!(device.store.pending().unwrap().count, 0);
}

#[test]
fn edited_here_category_deleted_there_recreated() {
    let remote = FakeRemote::new();
    let project = remote.add_project("Дом");
    let category = remote.add_category(project, None, "Кухня");
    remote.add_note(project, Some(category), "t", "старый");
    let device = Device::new();
    device.sync(&remote);
    device.store.save_note(device.note_id("t"), "t", "мой").unwrap();
    remote.delete_category(category).unwrap();
    device.sync(&remote);
    device.sync(&remote);
    assert_eq!(device.notes(), [pair("t", "мой")]);
    assert_eq!(remote.all_notes()[0].info.category, Some(remote.all_categories()[0].id));
    assert_eq!(device.store.pending().unwrap().count, 0);
}

#[test]
fn deleted_there_unchanged_here_disappears() {
    let (device, remote, server, _) = shared();
    remote.remove_note(server);
    device.sync(&remote);
    assert!(device.notes().is_empty());
    assert_eq!(remote.all_notes().len(), 0);
}

#[test]
fn deleted_here_edited_there_returns() {
    let (device, remote, server, note) = shared();
    device.store.delete_note(note).unwrap();
    remote.edit_note(server, "t", "чужой");
    device.sync(&remote);
    assert_eq!(device.notes(), [pair("t", "чужой")]);
    assert!(remote.note(server).is_ok());
}

#[test]
fn deletes_reach_server() {
    let (device, remote, _, note) = shared();
    device.store.delete_note(note).unwrap();
    device.sync(&remote);
    assert!(remote.all_notes().is_empty());
    device.store.delete_project(device.project()).unwrap();
    device.sync(&remote);
    assert!(remote.all_projects().is_empty());
    assert_eq!(device.store.pending().unwrap().count, 0);
}

#[test]
fn note_moved_out_survives_category_deletion() {
    let remote = FakeRemote::new();
    let project = remote.add_project("Дом");
    let category = remote.add_category(project, None, "Кухня");
    remote.add_note(project, Some(category), "t", "x");
    let device = Device::new();
    device.sync(&remote);
    let local = device.store.categories(device.project()).unwrap()[0].id;
    device.store.move_note(device.note_id("t"), device.project(), None).unwrap();
    device.store.delete_category(local).unwrap();
    device.sync(&remote);
    assert_eq!(device.notes(), [pair("t", "x")]);
    assert_eq!(remote.all_notes().len(), 1);
}

#[test]
fn interrupted_list_deletes_nothing() {
    let (device, remote, server, _) = shared();
    for method in ["projects", "categories", "notes"] {
        remote.fail_next(method, RemoteError::Offline);
        let result = sync_once(&device.store, &remote, SUFFIX, &|| ());
        assert!(matches!(result, Err(SyncError::Offline)));
        assert_eq!(device.notes().len(), 1);
    }
    // Список без заметки, но сама заметка на месте.
    let note = remote.note(server).unwrap();
    remote.remove_note(server);
    remote.on_next("note", move |r| r.restore(note));
    device.sync(&remote);
    assert_eq!(device.notes().len(), 1);
}

#[test]
fn errors_stop_the_cycle() {
    let (device, remote, ..) = shared();
    remote.fail_next("projects", RemoteError::SessionExpired);
    let result = sync_once(&device.store, &remote, SUFFIX, &|| ());
    assert!(matches!(result, Err(SyncError::SessionExpired)));
    remote.fail_next("projects", RemoteError::RetryAfter(Duration::from_secs(7)));
    let result = sync_once(&device.store, &remote, SUFFIX, &|| ());
    assert!(matches!(result, Err(SyncError::RetryAfter(d)) if d.as_secs() == 7));
}

#[test]
fn oversized_note_does_not_block_others() {
    let (device, remote, _, note) = shared();
    let long = "я".repeat(1_000_001);
    device.store.save_note(note, "t", &long).unwrap();
    let other = device.store.create_note(device.project(), None).unwrap();
    device.store.save_note(other, "b", "b").unwrap();
    device.sync(&remote);
    assert!(remote.all_notes().iter().any(|n| n.text == "b"));
    let pending = device.store.pending().unwrap();
    assert_eq!((pending.count, pending.errors), (1, 1));
    let stored = device.store.note(note).unwrap().unwrap();
    assert_eq!(stored.text, long);
    assert!(stored.info.error.is_some());
    // Отклонённое не отправляется снова, пока его не исправят.
    remote.clear_calls();
    device.sync(&remote);
    assert!(!remote.calls().contains(&"update_note"));
    device.store.save_note(note, "t", "короче").unwrap();
    device.sync(&remote);
    assert_eq!(device.store.pending().unwrap().count, 0);
}

#[test]
fn offline_image_is_uploaded() {
    let (device, remote, server, note) = shared();
    let image = device.store.add_image(note, "a.png", PNG).unwrap();
    device.store.save_note(note, "t", &format!("![a](attachment:{image})")).unwrap();
    device.sync(&remote);
    let on_server = remote.note(server).unwrap();
    let id = on_server.attachments[0].id;
    assert_eq!(on_server.text, format!("![a](attachment:{id})"));
    assert_eq!(device.notes()[0].1, on_server.text);
    let by_new_id = device.store.attachment(id).unwrap().unwrap();
    assert_eq!(std::fs::read(by_new_id.path).unwrap(), PNG);

    // Другое устройство скачает картинку, только когда она понадобится.
    let other = Device::new();
    other.sync(&remote);
    assert!(!remote.calls().contains(&"download"));
    assert!(other.store.needs_image(id).unwrap());
    other.store.image_loaded(id, Some(PNG)).unwrap();
    assert!(!other.store.needs_image(id).unwrap());
    let image = other.store.attachment(id).unwrap().unwrap();
    assert_eq!(std::fs::read(image.path).unwrap(), PNG);
}

#[test]
fn image_in_new_note_is_uploaded() {
    let (device, remote, ..) = shared();
    let note = device.store.create_note(device.project(), None).unwrap();
    let image = device.store.add_image(note, "a.png", PNG).unwrap();
    device.store.save_note(note, "n", &format!("![a](attachment:{image})")).unwrap();
    device.sync(&remote);
    let on_server = remote.all_notes().into_iter().find(|n| n.info.title == "n").unwrap();
    assert!(on_server.text.contains(&on_server.attachments[0].id.to_string()));
    assert_eq!(device.store.pending().unwrap().count, 0);
}

#[test]
fn storage_failure_does_not_block_others() {
    let (device, remote, _, note) = shared();
    let image = device.store.add_image(note, "a.png", PNG).unwrap();
    device.store.save_note(note, "t", &format!("![a](attachment:{image})")).unwrap();
    let other = device.store.create_note(device.project(), None).unwrap();
    device.store.save_note(other, "b", "b").unwrap();
    for _ in 0..2 {
        remote.fail_next(
            "upload",
            RemoteError::Rejected { code: "storage_unavailable".into(), detail: "x".into() },
        );
    }
    device.sync(&remote);
    assert!(remote.all_notes().iter().any(|n| n.text == "b"));
    device.sync(&remote);
    device.sync(&remote);
    assert_eq!(device.store.pending().unwrap().count, 0);
}

#[test]
fn conflict_copy_keeps_images() {
    let (device, remote, server, note) = shared();
    let image = device.store.add_image(note, "a.png", PNG).unwrap();
    device.store.save_note(note, "t", &format!("![a](attachment:{image})")).unwrap();
    device.sync(&remote);
    let text = device.notes()[0].1.clone();
    device.store.save_note(note, "t", &format!("{text} мой")).unwrap();
    remote.edit_note(server, "t", "чужой");
    device.sync(&remote);
    device.sync(&remote);
    let copy = remote.all_notes().into_iter().find(|n| n.info.id != server).unwrap();
    assert_eq!(copy.attachments.len(), 1);
    assert_eq!(copy.text, format!("![a](attachment:{}) мой", copy.attachments[0].id));
    assert_eq!(remote.file(&copy.attachments[0].url).unwrap(), PNG);
}

#[test]
fn recreated_note_keeps_images() {
    let (device, remote, server, note) = shared();
    let image = device.store.add_image(note, "a.png", PNG).unwrap();
    device.store.save_note(note, "t", &format!("![a](attachment:{image})")).unwrap();
    device.sync(&remote);
    let text = device.notes()[0].1.clone();
    device.store.save_note(note, "t", &format!("{text} мой")).unwrap();
    remote.remove_note(server);
    device.sync(&remote);
    let new = &remote.all_notes()[0];
    assert_eq!(new.text, format!("![a](attachment:{}) мой", new.attachments[0].id));
}

#[test]
fn trailing_space_in_title_is_not_yanked_while_typing() {
    let (device, remote, _, note) = shared();
    device.store.save_note(note, "купить ", "x").unwrap();
    device.sync(&remote);
    device.sync(&remote);
    assert_eq!(device.store.note(note).unwrap().unwrap().info.title, "купить ");
    assert_eq!(device.store.pending().unwrap().count, 0);
}

#[test]
fn notes_appear_while_syncing() {
    let remote = FakeRemote::new();
    let project = remote.add_project("Дом");
    for i in 0..3 {
        remote.add_note(project, None, &i.to_string(), "");
    }
    let device = Device::new();
    let calls = Cell::new(0);
    sync_once(&device.store, &remote, SUFFIX, &|| calls.set(calls.get() + 1)).unwrap();
    assert!(calls.get() >= 4);
    calls.set(0);
    sync_once(&device.store, &remote, SUFFIX, &|| calls.set(calls.get() + 1)).unwrap();
    assert_eq!(calls.get(), 0);
}

// Сохранение из редактора, пока синхронизация меняет ту же заметку.

#[test]
fn editor_save_after_remote_update_keeps_both() {
    let (device, remote, server, note) = shared();
    remote.edit_note(server, "t", "чужой");
    device.sync(&remote);
    let saved =
        device.store.save_edited(note, ("t", "старый"), ("t", "старый мой"), SUFFIX).unwrap();
    assert_ne!(saved, note);
    assert_eq!(device.notes(), [pair("t", "чужой"), pair("t (конфликт)", "старый мой")]);
}

#[test]
fn editor_save_after_deletion_creates_a_note() {
    let (device, remote, server, note) = shared();
    remote.remove_note(server);
    device.sync(&remote);
    let saved = device.store.save_edited(note, ("t", "старый"), ("t", "мой"), SUFFIX);
    // Проект заметки уже не узнать, его называет редактор.
    assert!(saved.is_err());
    let id = device.store.restore_note(device.project(), None, "t", "мой").unwrap();
    assert_eq!(device.store.note(id).unwrap().unwrap().text, "мой");
}

#[test]
fn editor_save_after_image_upload_is_not_a_conflict() {
    let (device, remote, _, note) = shared();
    let image = device.store.add_image(note, "a.png", PNG).unwrap();
    let opened = format!("![a](attachment:{image})");
    device.store.save_note(note, "t", &opened).unwrap();
    device.sync(&remote);
    let typed = format!("{opened} ещё");
    let saved = device.store.save_edited(note, ("t", &opened), ("t", &typed), SUFFIX).unwrap();
    assert_eq!(saved, note);
    assert_eq!(device.notes().len(), 1);
    assert!(!device.notes()[0].1.contains(&image.to_string()));
}

/// Каскадное удаление на сервере не должно уносить то, чего здесь ещё не видели.
#[test]
fn deleted_category_returns_with_foreign_changes() {
    let remote = FakeRemote::new();
    let project = remote.add_project("Дом");
    let category = remote.add_category(project, None, "Кухня");
    let nested = remote.add_category(project, Some(category), "Техника");
    let empty = remote.add_category(project, Some(category), "Пустая");
    let edited = remote.add_note(project, Some(nested), "a", "старый");
    remote.add_note(project, Some(category), "b", "не тронута");
    let device = Device::new();
    device.sync(&remote);
    let id = |name: &str| {
        let list = device.store.categories(device.project()).unwrap();
        list.iter().find(|c| c.name == name).unwrap().id
    };
    device.store.delete_category(id("Кухня")).unwrap();
    remote.edit_note(edited, "a", "новый");
    remote.add_note(project, Some(nested), "c", "создана там");
    device.sync(&remote);
    device.sync(&remote);
    assert_eq!(device.notes(), [pair("a", "новый"), pair("c", "создана там")]);
    assert_eq!(remote.all_notes().len(), 2);
    assert!(remote.all_categories().iter().all(|c| c.id != empty));
    id("Техника");
    assert_eq!(device.store.pending().unwrap().count, 0);
}

#[test]
fn deleted_project_returns_with_foreign_changes() {
    let (device, remote, server, _) = shared();
    let project = remote.all_projects()[0].id;
    remote.add_note(project, None, "не тронута", "x");
    device.sync(&remote);
    device.store.delete_project(device.project()).unwrap();
    remote.edit_note(server, "t", "новый");
    device.sync(&remote);
    device.sync(&remote);
    assert_eq!(device.notes(), [pair("t", "новый")]);
    assert_eq!(remote.all_notes().len(), 1);
}

/// Копии заметки нужна картинка, которую здесь ещё не открывали. Страница входа в Wi-Fi
/// вместо неё откладывает синхронизацию.
#[test]
fn conflict_copy_loads_missing_images() {
    let (_, remote, server, _) = shared();
    let image = remote.upload(server, "a.png", PNG).unwrap();
    remote.edit_note(server, "t", &format!("![a](attachment:{})", image.id));
    let device = Device::new();
    device.sync(&remote);
    let note = device.store.local_note(server).unwrap().unwrap();
    let text = device.notes()[0].1.clone();
    device.store.save_note(note, "t", &format!("{text} мой")).unwrap();
    remote.edit_note(server, "t", "чужой");
    remote.set_file(&image.url, b"\n<!DOCTYPE html><html>Wi-Fi</html>");
    let _ = private_notes_core::sync::sync_once(&device.store, &remote, "", &|| ());
    assert_eq!(remote.all_notes().len(), 1);
    remote.set_file(&image.url, PNG);
    device.sync(&remote);
    device.sync(&remote);
    let copy = remote.all_notes().into_iter().find(|n| n.info.id != server).unwrap();
    assert_eq!(copy.text, format!("![a](attachment:{}) мой", copy.attachments[0].id));
    assert_eq!(remote.file(&copy.attachments[0].url).unwrap(), PNG);
}

/// Очистка удаляет только то, что можно скачать снова.
#[test]
fn cache_is_cleared() {
    let (device, remote, _, note) = shared();
    let store = &device.store;
    let image = store.add_image(note, "a.png", PNG).unwrap();
    store.save_note(note, "t", &format!("![a](attachment:{image})")).unwrap();
    assert_eq!(store.images_size().unwrap(), 0);
    store.clear_images().unwrap();
    device.sync(&remote);
    assert_eq!(store.images_size().unwrap(), PNG.len() as u64);

    let server = remote.all_notes()[0].attachments[0].id;
    let file = store.attachment(server).unwrap().unwrap().path;
    store.clear_images().unwrap();
    assert!(!file.exists() && store.needs_image(server).unwrap());
    assert_eq!(store.images_size().unwrap(), 0);
    store.image_loaded(server, Some(PNG)).unwrap();
    assert_eq!(std::fs::read(file).unwrap(), PNG);
}

fn category_names(device: &Device) -> Vec<String> {
    let all = device.store.categories(device.project()).unwrap();
    let name = |id| all.iter().find(|c| Some(c.id) == id).map_or("", |c| &c.name);
    all.iter().map(|c| format!("{}/{}", name(c.parent), c.name)).collect()
}

#[test]
fn order_is_shared_between_devices() {
    let remote = FakeRemote::new();
    for name in ["a", "b", "c"] {
        remote.add_project(name);
    }
    let project = remote.all_projects()[0].id;
    for name in ["1", "2", "3"] {
        remote.add_category(project, None, name);
    }
    let (here, there) = (Device::new(), Device::new());
    here.sync(&remote);
    there.sync(&remote);
    let projects = |d: &Device| -> Vec<String> {
        d.store.projects().unwrap().into_iter().map(|p| p.name).collect()
    };
    let categories = here.store.categories(here.project()).unwrap();
    here.store.place_category(categories[2].id, None, Some(0)).unwrap();
    here.store.place_category(categories[1].id, Some(categories[0].id), None).unwrap();
    here.sync(&remote);
    there.sync(&remote);
    assert_eq!(category_names(&here), category_names(&there));
    assert_eq!(category_names(&there).len(), 3);
    assert!(category_names(&there).contains(&"1/2".into()));
    assert_eq!(there.store.categories(there.project()).unwrap()[0].name, "3");

    let last = here.store.projects().unwrap()[2].id;
    here.store.place_project(last, 0).unwrap();
    here.sync(&remote);
    there.sync(&remote);
    assert_eq!(projects(&here), ["c", "a", "b"]);
    assert_eq!(projects(&there), projects(&here));
}

/// Родителя и вложенную поменяли местами: по отдельности сервер такое не примет.
#[test]
fn parent_and_child_swap() {
    let remote = FakeRemote::new();
    let project = remote.add_project("p");
    let a = remote.add_category(project, None, "a");
    remote.add_category(project, Some(a), "b");
    let device = Device::new();
    device.sync(&remote);
    let all = device.store.categories(device.project()).unwrap();
    let id = |name: &str| all.iter().find(|c| c.name == name).unwrap().id;
    device.store.place_category(id("b"), None, None).unwrap();
    device.store.place_category(id("a"), Some(id("b")), None).unwrap();
    device.sync(&remote);
    assert_eq!(device.store.pending().unwrap().count, 0);
    let on_server = remote.categories(project).unwrap();
    assert_eq!(on_server[0].name, "b");
    assert_eq!(on_server[1].parent, Some(on_server[0].id));
}

/// Здесь «a» положили в «b», а на другом устройстве «b» в «a».
#[test]
fn opposite_moves_keep_both_categories() {
    let remote = FakeRemote::new();
    let project = remote.add_project("p");
    let a = remote.add_category(project, None, "a");
    let b = remote.add_category(project, None, "b");
    let device = Device::new();
    device.sync(&remote);
    let all = device.store.categories(device.project()).unwrap();
    device.store.place_category(all[0].id, Some(all[1].id), None).unwrap();
    remote.place_category(b, Some(a), 10);
    device.sync(&remote);
    device.sync(&remote);
    let mut names = category_names(&device);
    names.sort();
    assert_eq!(names, ["/a", "a/b"]);
    assert_eq!(device.store.pending().unwrap().count, 0);
}

fn only_note(device: &Device) -> private_notes_core::store::NoteInfo {
    device.store.notes(device.project(), NoteFilter::All).unwrap().remove(0)
}

#[test]
fn pin_is_shared_and_keeps_the_date() {
    let remote = FakeRemote::new();
    let project = remote.add_project("p");
    remote.add_note(project, None, "t", "x");
    let (here, there) = (Device::new(), Device::new());
    here.sync(&remote);
    there.sync(&remote);
    let before = remote.all_notes()[0].info.clone();
    here.store.pin_note(only_note(&here).id, true).unwrap();
    here.sync(&remote);
    let after = remote.all_notes()[0].info.clone();
    assert!(after.pinned && after.updated_at == before.updated_at);
    there.sync(&remote);
    assert!(only_note(&there).pinned);
    assert_eq!(here.store.pending().unwrap().count, 0);
}

/// Здесь закрепили, там изменили текст: остаётся и то и другое, копии нет.
#[test]
fn pin_merges_with_a_foreign_edit() {
    let remote = FakeRemote::new();
    let project = remote.add_project("p");
    let note = remote.add_note(project, None, "t", "x");
    let device = Device::new();
    device.sync(&remote);
    device.store.pin_note(only_note(&device).id, true).unwrap();
    remote.edit_note(note, "t", "новый");
    device.sync(&remote);
    assert_eq!(device.notes(), [pair("t", "новый")]);
    assert!(only_note(&device).pinned);
    let on_server = remote.note(note).unwrap();
    assert!(on_server.info.pinned && on_server.text == "новый");
}

/// Заметку закрепили до обновления приложения: версия та же, признака здесь нет.
#[test]
fn old_pin_arrives_without_a_new_version() {
    let remote = FakeRemote::new();
    let project = remote.add_project("p");
    let note = remote.add_note(project, None, "t", "x");
    let device = Device::new();
    device.sync(&remote);
    remote.pin_note(note, true);
    device.sync(&remote);
    assert!(only_note(&device).pinned && !only_note(&device).unsent);
    device.store.pin_note(only_note(&device).id, false).unwrap();
    device.sync(&remote);
    assert!(!remote.note(note).unwrap().info.pinned);
}

fn place(device: &Device, note: Id) -> (String, Option<Id>) {
    let info = device.store.note(note).unwrap().unwrap().info;
    let projects = device.store.projects().unwrap();
    (projects.into_iter().find(|p| p.id == info.project).unwrap().name, info.category)
}

fn project_id(device: &Device, name: &str) -> Id {
    device.store.projects().unwrap().into_iter().find(|p| p.name == name).unwrap().id
}

#[test]
fn note_moves_to_a_new_project() {
    let (device, remote, server, note) = shared();
    let other = device.store.add_project("Сад", "#3A944A").unwrap();
    let category = device.store.create_category(other, None, "Грядки").unwrap();
    device.store.move_note(note, other, Some(category)).unwrap();
    device.sync(&remote);
    let on_server = remote.note(server).unwrap();
    let garden = remote.all_projects().into_iter().find(|p| p.name == "Сад").unwrap();
    assert_eq!(garden.color, "#3A944A");
    assert_eq!(on_server.info.project, garden.id);
    assert_eq!(on_server.info.category, Some(remote.all_categories()[0].id));
    assert_eq!(on_server.text, "старый");
    assert_eq!(device.store.pending().unwrap().count, 0);

    let second = Device::new();
    second.sync(&remote);
    let moved = second.store.notes(project_id(&second, "Сад"), NoteFilter::All).unwrap();
    assert_eq!(moved.len(), 1);
}

#[test]
fn project_move_merges_with_a_foreign_edit() {
    let (device, remote, server, note) = shared();
    let garden = remote.add_project("Сад");
    device.sync(&remote);
    device.store.move_note(note, project_id(&device, "Сад"), None).unwrap();
    remote.edit_note(server, "t", "чужой");
    device.sync(&remote);
    let on_server = remote.note(server).unwrap();
    assert_eq!((on_server.info.project, on_server.text.as_str()), (garden, "чужой"));
    assert_eq!(device.notes(), [pair("t", "чужой")]);
}

#[test]
fn edit_merges_with_a_foreign_project_move() {
    let (device, remote, server, note) = shared();
    let garden = remote.add_project("Сад");
    device.store.save_note(note, "t", "мой").unwrap();
    remote.move_note(server, garden, None);
    device.sync(&remote);
    assert_eq!(place(&device, note), ("Сад".into(), None));
    let on_server = remote.note(server).unwrap();
    assert_eq!((on_server.info.project, on_server.text.as_str()), (garden, "мой"));
}

/// Заметку перенесли здесь, а её прежний проект там удалили вместе с ней.
#[test]
fn note_moved_out_survives_project_deletion() {
    let (device, remote, _, note) = shared();
    let old = remote.all_projects()[0].id;
    remote.add_project("Сад");
    device.sync(&remote);
    device.store.move_note(note, project_id(&device, "Сад"), None).unwrap();
    remote.remove_project(old);
    device.sync(&remote);
    assert_eq!(remote.all_notes().len(), 1);
    assert_eq!(place(&device, note).0, "Сад");
    assert_eq!(device.store.projects().unwrap().len(), 1);
}

/// Проект, куда перенесли заметку, там удалили: он создаётся заново, заметка одна.
#[test]
fn note_moved_into_a_deleted_project_is_not_doubled() {
    let (device, remote, server, note) = shared();
    let garden = remote.add_project("Сад");
    device.sync(&remote);
    device.store.move_note(note, project_id(&device, "Сад"), None).unwrap();
    remote.remove_project(garden);
    device.sync(&remote);
    device.sync(&remote);
    assert_eq!(remote.all_notes().len(), 1);
    assert_eq!(remote.all_notes()[0].info.id, server);
    assert_eq!(device.notes().len(), 1);
    assert_eq!(place(&device, note).0, "Сад");
}

/// Перенесли и удалили здесь, а там изменили: возвращается на прежнее место.
#[test]
fn moved_and_deleted_here_edited_there_returns() {
    let (device, remote, server, note) = shared();
    remote.add_project("Сад");
    device.sync(&remote);
    device.store.move_note(note, project_id(&device, "Сад"), None).unwrap();
    device.store.delete_note(note).unwrap();
    remote.edit_note(server, "t", "чужой");
    device.sync(&remote);
    assert_eq!(place(&device, note).0, "Дом");
    assert_eq!(device.notes(), [pair("t", "чужой")]);
}

/// Там вынесли заметку из проекта и удалили его: здесь это та же заметка с той же правкой.
#[test]
fn foreign_move_out_of_a_deleted_project() {
    let (device, remote, server, note) = shared();
    let old = remote.all_projects()[0].id;
    let garden = remote.add_project("Сад");
    device.sync(&remote);
    remote.move_note(server, garden, None);
    remote.remove_project(old);
    // Правка, сделанная уже после отправки своего и до чтения проектов.
    let path = device.path.clone();
    remote.on_next("projects", move |_| {
        Store::open(&path).unwrap().save_note(note, "t", "мой").unwrap();
    });
    device.sync(&remote);
    assert_eq!(place(&device, note), ("Сад".into(), None));
    assert_eq!(remote.all_notes().len(), 1);
    assert_eq!(remote.note(server).unwrap().text, "мой");
    assert_eq!(device.store.projects().unwrap().len(), 1);
}

/// В корзину на сервере попадает то, что было в заметке перед удалением.
#[test]
fn offline_edits_reach_the_trash() {
    for place in ["note", "category", "project"] {
        let remote = FakeRemote::new();
        let project = remote.add_project("Дом");
        let category = remote.add_category(project, None, "Кухня");
        remote.add_note(project, Some(category), "t", "старый");
        let device = Device::new();
        device.sync(&remote);
        let (store, note) = (&device.store, device.note_id("t"));
        store.save_note(note, "t", "новый").unwrap();
        let category = store.categories(device.project()).unwrap()[0].id;
        let fresh = store.create_note(device.project(), Some(category)).unwrap();
        let image = store.add_image(fresh, "a.png", PNG).unwrap();
        store.save_note(fresh, "свежая", &format!("![a](attachment:{image})")).unwrap();
        // Пустую заметку создали и передумали.
        let empty = store.create_note(device.project(), Some(category)).unwrap();
        store.delete_note(empty).unwrap();
        match place {
            "note" => [note, fresh].iter().for_each(|id| store.delete_note(*id).unwrap()),
            "category" => store.delete_category(category).unwrap(),
            _ => store.delete_project(device.project()).unwrap(),
        }
        device.sync(&remote);
        let mut trash = remote.trash();
        trash.sort_by_key(|n| n.info.title.clone());
        assert_eq!(trash.len(), 2, "{place}");
        assert_eq!(trash[1].text, format!("![a](attachment:{})", trash[1].attachments[0].id));
        assert_eq!((trash[0].info.title.as_str(), trash[0].text.as_str()), ("t", "новый"));
        assert!(remote.all_notes().is_empty(), "{place}");
        assert_eq!(store.pending().unwrap().count, 0);
    }
}

/// Отказ сервера принять последнюю правку не мешает удалить заметку.
#[test]
fn rejected_edit_does_not_block_deletion() {
    let (device, remote, _, note) = shared();
    device.store.save_note(note, "t", &"я".repeat(1_000_001)).unwrap();
    device.store.delete_note(note).unwrap();
    device.sync(&remote);
    assert_eq!(remote.trash().len(), 1);
    assert_eq!(device.store.pending().unwrap().count, 0);
}

#[test]
fn restored_note_returns_here() {
    let (device, remote, server, note) = shared();
    device.store.delete_note(note).unwrap();
    device.sync(&remote);
    assert_eq!(device.store.local_note(server).unwrap(), None);
    remote.take_from_trash(server);
    device.sync(&remote);
    assert_eq!(device.notes().len(), 1);
    assert_eq!(device.store.local_note(server).unwrap(), Some(device.note_id("t")));
}

/// Два проекта; в «Доме» Кухня / Техника с заметкой «t».
fn two_projects() -> (Device, FakeRemote, [uuid::Uuid; 5]) {
    let remote = FakeRemote::new();
    let home = remote.add_project("Дом");
    let away = remote.add_project("Ранчо");
    let outer = remote.add_category(home, None, "Кухня");
    let inner = remote.add_category(home, Some(outer), "Техника");
    let note = remote.add_note(home, Some(inner), "t", "старый");
    let device = Device::new();
    device.sync(&remote);
    (device, remote, [home, away, outer, inner, note])
}

fn project_named(device: &Device, name: &str) -> Id {
    device.store.projects().unwrap().into_iter().find(|p| p.name == name).unwrap().id
}

fn category_named(device: &Device, project: &str, name: &str) -> Option<Id> {
    let all = device.store.categories(project_named(device, project)).unwrap();
    all.into_iter().find(|c| c.name == name).map(|c| c.id)
}

#[test]
fn category_moved_here_moves_on_the_server() {
    let (device, remote, [_, away, outer, inner, note]) = two_projects();
    let (kitchen, ranch) =
        (category_named(&device, "Дом", "Кухня").unwrap(), project_named(&device, "Ранчо"));
    let local = device.note_id("t");
    // Вместе с переносом: правка внутри, удаление внутри и новая вложенная.
    let doomed = device.store.create_note(device.project(), Some(kitchen)).unwrap();
    device.store.save_note(doomed, "лишняя", "x").unwrap();
    device.sync(&remote);
    device.store.save_note(local, "t", "новый").unwrap();
    device.store.delete_note(doomed).unwrap();
    device.store.move_category(kitchen, ranch, None).unwrap();
    device.store.create_category(ranch, Some(kitchen), "Посуда").unwrap();
    device.sync(&remote);

    let all = remote.all_categories();
    assert!(all.iter().all(|c| c.project == away), "{all:?}");
    assert_eq!(all.len(), 3);
    assert_eq!(all.iter().find(|c| c.id == inner).unwrap().parent, Some(outer));
    let on_server = remote.note(note).unwrap();
    assert_eq!((on_server.info.project, on_server.info.category), (away, Some(inner)));
    assert_eq!(on_server.text, "новый");
    assert_eq!(remote.all_notes().len(), 1, "удалённая не вернулась");
    assert_eq!(device.notes(), [pair("t", "новый")]);
    assert_eq!(device.store.pending().unwrap().count, 0);
    remote.clear_calls();
    device.sync(&remote);
    assert!(!remote.calls().iter().any(|c| c.starts_with("update")), "{:?}", remote.calls());
}

#[test]
fn category_moved_there_moves_here() {
    let (device, remote, [_, away, outer, _, note]) = two_projects();
    let (kitchen, local) = (category_named(&device, "Дом", "Кухня").unwrap(), device.note_id("t"));
    device.store.save_note(local, "t", "мой").unwrap();
    remote.carry_category(outer, away);
    device.sync(&remote);
    // Те же строки: выбранная категория и открытая заметка остаются на месте.
    assert_eq!(category_named(&device, "Ранчо", "Кухня"), Some(kitchen));
    assert!(category_named(&device, "Ранчо", "Техника").is_some());
    assert_eq!(category_named(&device, "Дом", "Кухня"), None);
    let info = device.store.note(local).unwrap().unwrap().info;
    assert_eq!(info.project, project_named(&device, "Ранчо"));
    assert_eq!(device.notes(), [pair("t", "мой")]);
    assert_eq!(remote.note(note).unwrap().text, "мой");
    assert_eq!(device.store.pending().unwrap().count, 0);
}

/// Категорию унесли из проекта и удалили его: она должна остаться.
#[test]
fn moved_category_survives_the_old_project() {
    let (device, remote, [home, away, outer, _, note]) = two_projects();
    remote.carry_category(outer, away);
    remote.remove_project(home);
    device.sync(&remote);
    assert!(category_named(&device, "Ранчо", "Техника").is_some());
    assert_eq!(device.notes(), [pair("t", "старый")]);

    let (device, remote, [home, _, outer, ..]) = two_projects();
    let kitchen = category_named(&device, "Дом", "Кухня").unwrap();
    device.store.move_category(kitchen, project_named(&device, "Ранчо"), None).unwrap();
    device.store.delete_project(project_named(&device, "Дом")).unwrap();
    device.sync(&remote);
    assert!(remote.all_categories().iter().any(|c| c.id == outer && c.project != home));
    assert_eq!(remote.all_notes().len(), 1);
    let _ = note;
}

/// Сервер места не принял: категория возвращается туда, где она на сервере.
#[test]
fn refused_category_move_is_undone() {
    let (device, remote, [home, ..]) = two_projects();
    let kitchen = category_named(&device, "Дом", "Кухня").unwrap();
    device.store.move_category(kitchen, project_named(&device, "Ранчо"), None).unwrap();
    for _ in 0..3 {
        let code = "category_too_deep".into();
        remote.fail_next("update_category", RemoteError::Rejected { code, detail: "".into() });
    }
    device.sync(&remote);
    assert_eq!(category_named(&device, "Дом", "Кухня"), Some(kitchen));
    assert!(category_named(&device, "Дом", "Техника").is_some());
    assert_eq!(device.note_id("t"), device.note_id("t"));
    assert!(remote.all_categories().iter().all(|c| c.project == home));
    assert_eq!(device.store.pending().unwrap().count, 0);
}

/// Обе категории уносят разом, и вложенная может уйти раньше новой хозяйки.
#[test]
fn categories_moved_into_each_other_across_projects() {
    let (device, remote, [home, away, ..]) = two_projects();
    remote.add_category(home, None, "Альфа");
    device.sync(&remote);
    let ranch = project_named(&device, "Ранчо");
    let (kitchen, alpha) = (
        category_named(&device, "Дом", "Кухня").unwrap(),
        category_named(&device, "Дом", "Альфа").unwrap(),
    );
    device.store.move_category(alpha, ranch, None).unwrap();
    device.store.move_category(kitchen, ranch, Some(alpha)).unwrap();
    device.sync(&remote);
    let all = remote.all_categories();
    let find = |name: &str| all.iter().find(|c| c.name == name).unwrap();
    assert!(all.iter().all(|c| c.project == away));
    assert_eq!(find("Кухня").parent, Some(find("Альфа").id));
    assert_eq!(device.store.pending().unwrap().count, 0);
}

/// Черновик быстрой заметки лежит в своей базе. В основную он попадает с вложениями,
/// которые остались в тексте, и считается отправленным только вместе с ними.
#[test]
fn draft_is_imported_with_files() {
    let (device, remote, ..) = shared();
    let dir = tempfile::tempdir().unwrap();
    let draft = Store::open(dir.path()).unwrap();
    let note = draft.create_note(draft.create_project("x").unwrap(), None).unwrap();
    let image = draft.add_image(note, "a.png", PNG).unwrap();
    let file = draft.add_image(note, "b.pdf", b"%PDF").unwrap();
    draft.add_image(note, "removed.pdf", b"%PDF").unwrap();
    let text = format!("![a](attachment:{image}) [b](attachment:{file})");
    draft.save_note(note, "быстрая", &text).unwrap();

    let store = &device.store;
    let new = store.import_note(&draft, note, device.project(), None).unwrap();
    assert!(!store.is_sent(new).unwrap());
    device.sync(&remote);
    assert!(store.is_sent(new).unwrap());
    let sent = remote.all_notes().into_iter().find(|n| n.info.title == "быстрая").unwrap();
    let names: Vec<&str> = sent.attachments.iter().map(|a| a.filename.as_str()).collect();
    assert_eq!(names, ["a.png", "b.pdf"]);
    for a in &sent.attachments {
        assert!(sent.text.contains(&a.id.to_string()), "{}", sent.text);
    }
}
