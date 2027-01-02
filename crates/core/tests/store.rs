use private_notes_core::store::{Category, Error, Id, NoteFilter, NoteOrder, Store};
use std::os::unix::fs::PermissionsExt;

fn open() -> (tempfile::TempDir, Store) {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(&dir.path().join("data")).unwrap();
    (dir, store)
}

#[test]
fn reopen_keeps_note() {
    let (dir, store) = open();
    let project = store.create_project("Дом").unwrap();
    let id = store.create_note(project, None).unwrap();
    store.save_note(id, "Ремонт", "# План\n").unwrap();
    drop(store);

    let store = Store::open(&dir.path().join("data")).unwrap();
    let note = store.note(id).unwrap().unwrap();
    assert_eq!(note.info.title, "Ремонт");
    assert_eq!(note.text, "# План\n");
    assert!(note.info.unsent);
}

#[test]
fn save_without_changes_is_not_a_change() {
    let (_dir, store) = open();
    let project = store.create_project("Дом").unwrap();
    let id = store.create_note(project, None).unwrap();
    store.save_note(id, "a", "b").unwrap();
    let before = store.note(id).unwrap().unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    store.save_note(id, "a", "b").unwrap();
    let after = store.note(id).unwrap().unwrap();
    assert_eq!(before.info.updated_at, after.info.updated_at);
    assert_eq!(store.pending().unwrap().count, 2); // проект и заметка
}

#[test]
fn saving_missing_or_deleted_note_is_an_error() {
    let (_dir, store) = open();
    let project = store.create_project("Дом").unwrap();
    let id = store.create_note(project, None).unwrap();
    store.delete_note(id).unwrap();
    assert!(store.note(id).unwrap().is_none());
    assert!(matches!(store.save_note(id, "a", "b"), Err(Error::NotFound)));
}

#[test]
fn fourth_level_category_is_rejected() {
    let (_dir, store) = open();
    let project = store.create_project("Дом").unwrap();
    let mut parent = None;
    for name in ["1", "2", "3"] {
        parent = Some(store.create_category(project, parent, name).unwrap());
    }
    assert!(matches!(store.create_category(project, parent, "4"), Err(Error::TooDeep)));
}

#[test]
fn delete_category_hides_nested_notes() {
    let (_dir, store) = open();
    let project = store.create_project("Дом").unwrap();
    let outer = store.create_category(project, None, "Кухня").unwrap();
    let inner = store.create_category(project, Some(outer), "Техника").unwrap();
    store.create_note(project, Some(inner)).unwrap();
    let kept = store.create_note(project, None).unwrap();

    store.delete_category(outer).unwrap();

    assert!(store.categories(project).unwrap().is_empty());
    let notes = store.notes(project, NoteFilter::All).unwrap();
    assert_eq!(notes.iter().map(|n| n.id).collect::<Vec<_>>(), [kept]);
}

#[test]
fn delete_project_hides_everything() {
    let (_dir, store) = open();
    let project = store.create_project("Дом").unwrap();
    let note = store.create_note(project, None).unwrap();
    store.delete_project(project).unwrap();
    assert!(store.projects().unwrap().is_empty());
    assert!(store.note(note).unwrap().is_none());
}

#[test]
fn note_filters() {
    let (_dir, store) = open();
    let project = store.create_project("Дом").unwrap();
    let outer = store.create_category(project, None, "Кухня").unwrap();
    let inner = store.create_category(project, Some(outer), "Техника").unwrap();
    let free = store.create_note(project, None).unwrap();
    let in_outer = store.create_note(project, Some(outer)).unwrap();
    store.create_note(project, Some(inner)).unwrap();

    let ids = |filter| -> Vec<_> {
        store.notes(project, filter).unwrap().into_iter().map(|n| n.id).collect()
    };
    assert_eq!(ids(NoteFilter::All).len(), 3);
    assert_eq!(ids(NoteFilter::Uncategorized), [free]);
    assert_eq!(ids(NoteFilter::Category(outer)), [in_outer]);

    store.move_note(free, project, Some(outer)).unwrap();
    assert!(ids(NoteFilter::Uncategorized).is_empty());
    assert_eq!(ids(NoteFilter::Category(outer)).len(), 2);
}

#[test]
fn projects_are_sorted_by_name_ignoring_case() {
    let (_dir, store) = open();
    for name in ["ёлка", "Яма", "дом", "Ель"] {
        store.create_project(name).unwrap();
    }
    let names: Vec<_> = store.projects().unwrap().into_iter().map(|p| p.name).collect();
    assert_eq!(names, ["дом", "ёлка", "Ель", "Яма"]);
}

#[test]
fn image_is_stored_as_a_file() {
    let (_dir, store) = open();
    let project = store.create_project("Дом").unwrap();
    let note = store.create_note(project, None).unwrap();
    let png = b"\x89PNG\r\n\x1a\nrest";
    let id = store.add_image(note, "plan.png", png).unwrap();
    let attachment = store.attachment(id).unwrap().unwrap();
    assert_eq!(attachment.content_type, "image/png");
    assert_eq!(attachment.filename, "plan.png");
    assert_eq!(std::fs::read(attachment.path).unwrap(), png);
}

#[test]
fn files_are_private() {
    let (dir, _store) = open();
    let mode =
        |path: &str| std::fs::metadata(dir.path().join(path)).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode("data"), 0o700);
    assert_eq!(mode("data/files"), 0o700);
    assert_eq!(mode("data/notes.db"), 0o600);
}

#[test]
fn newer_schema_is_refused() {
    let (dir, store) = open();
    drop(store);
    let path = dir.path().join("data");
    let db = rusqlite::Connection::open(path.join("notes.db")).unwrap();
    db.pragma_update(None, "user_version", 999).unwrap();
    drop(db);
    assert!(matches!(Store::open(&path), Err(Error::NewerSchema)));
}

#[test]
fn wipe_removes_everything() {
    let (dir, store) = open();
    store.set_meta("email", Some("me@example.com")).unwrap();
    let project = store.create_project("Дом").unwrap();
    let note = store.create_note(project, None).unwrap();
    store.add_image(note, "a.png", b"\x89PNG\r\n\x1a\n").unwrap();

    store.wipe().unwrap();

    assert_eq!(store.meta("email").unwrap(), None);
    assert!(store.projects().unwrap().is_empty());
    assert_eq!(store.pending().unwrap().count, 0);
    assert_eq!(std::fs::read_dir(dir.path().join("data/files")).unwrap().count(), 0);
}

fn project_names(store: &Store) -> Vec<String> {
    store.projects().unwrap().into_iter().map(|p| p.name).collect()
}

/// Имена категорий по порядку, вложенные с отступом.
fn tree(store: &Store, project: Id) -> Vec<String> {
    let all = store.categories(project).unwrap();
    fn add(all: &[Category], parent: Option<Id>, depth: usize, out: &mut Vec<String>) {
        for c in all.iter().filter(|c| c.parent == parent) {
            out.push(format!("{}{}", " ".repeat(depth), c.name));
            add(all, Some(c.id), depth + 1, out);
        }
    }
    let mut out = Vec::new();
    add(&all, None, 0, &mut out);
    out
}

#[test]
fn projects_are_placed_by_hand() {
    let (_dir, store) = open();
    let ids: Vec<Id> = ["a", "b", "c", "d"].map(|n| store.create_project(n).unwrap()).into();
    store.place_project(ids[3], 0).unwrap();
    assert_eq!(project_names(&store), ["d", "a", "b", "c"]);
    // Между соседями каждый раз остаётся всё меньше места.
    for _ in 0..20 {
        store.place_project(ids[0], 2).unwrap();
        store.place_project(ids[1], 2).unwrap();
    }
    assert_eq!(project_names(&store), ["d", "a", "b", "c"]);
    store.place_project(ids[3], 99).unwrap();
    assert_eq!(project_names(&store), ["a", "b", "c", "d"]);
    store.create_project("0").unwrap();
    assert_eq!(project_names(&store), ["a", "b", "c", "d", "0"]);
}

#[test]
fn categories_are_placed_by_hand() {
    let (_dir, store) = open();
    let project = store.create_project("p").unwrap();
    let new = |parent, name| store.create_category(project, parent, name).unwrap();
    let a = new(None, "a");
    let b = new(None, "b");
    let c = new(None, "c");
    let a1 = new(Some(a), "a1");
    store.place_category(c, None, Some(0)).unwrap();
    assert_eq!(tree(&store, project), ["c", "a", " a1", "b"]);
    store.place_category(b, Some(a), Some(0)).unwrap();
    assert_eq!(tree(&store, project), ["c", "a", " b", " a1"]);
    store.place_category(a, Some(c), None).unwrap();
    assert_eq!(tree(&store, project), ["c", " a", "  b", "  a1"]);
    assert!(matches!(store.place_category(c, Some(a1), None), Err(Error::TooDeep)));
    assert!(matches!(store.place_category(b, Some(a1), None), Err(Error::TooDeep)));
    store.place_category(a1, None, None).unwrap();
    assert_eq!(tree(&store, project), ["c", " a", "  b", "a1"]);
}

/// База первой версии открывается, данные на месте.
#[test]
fn old_database_gets_the_order() {
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let a = store.create_project("a").unwrap();
    let note = store.create_note(a, None).unwrap();
    drop(store);
    let db = rusqlite::Connection::open(dir.path().join("notes.db")).unwrap();
    db.execute_batch(
        "ALTER TABLE project DROP COLUMN sort; ALTER TABLE category DROP COLUMN sort;
         ALTER TABLE note DROP COLUMN pinned; ALTER TABLE note DROP COLUMN base_pinned;
         ALTER TABLE note DROP COLUMN created_at; ALTER TABLE note DROP COLUMN base_project;
         PRAGMA user_version = 1;",
    )
    .unwrap();
    drop(db);
    let store = Store::open(dir.path()).unwrap();
    let b = store.create_project("b").unwrap();
    store.place_project(b, 0).unwrap();
    assert_eq!(project_names(&store), ["b", "a"]);
    let info = store.note(note).unwrap().unwrap().info;
    assert!(!info.pinned && info.created_at == info.updated_at);
}

#[test]
fn notes_are_ordered_and_pinned() {
    let (_dir, store) = open();
    let project = store.create_project("p").unwrap();
    let mut ids = Vec::new();
    for title in ["б", "А", "в"] {
        let id = store.create_note(project, None).unwrap();
        store.save_note(id, title, "").unwrap();
        std::thread::sleep(std::time::Duration::from_millis(5));
        ids.push(id);
    }
    store.save_note(ids[0], "б", "новое").unwrap();
    let titles = |order: NoteOrder| {
        let mut notes = store.notes(project, NoteFilter::All).unwrap();
        order.sort(&mut notes);
        notes.into_iter().map(|n| n.title).collect::<String>()
    };
    assert_eq!(titles(NoteOrder::Updated), "бвА");
    assert_eq!(titles(NoteOrder::Created), "вАб");
    assert_eq!(titles(NoteOrder::Title), "Абв");
    let before = store.note(ids[1]).unwrap().unwrap().info.updated_at;
    store.pin_note(ids[2], true).unwrap();
    store.pin_note(ids[1], true).unwrap();
    assert_eq!(store.note(ids[1]).unwrap().unwrap().info.updated_at, before);
    assert_eq!(titles(NoteOrder::Updated), "вАб");
    assert_eq!(titles(NoteOrder::Title), "Авб");
}

#[test]
fn project_has_a_color() {
    let (_dir, store) = open();
    let id = store.add_project("Дом", "#1C71D8").unwrap();
    assert_eq!(store.projects().unwrap()[0].color, "#1C71D8");
    store.edit_project(id, "Дача", "#3A944A").unwrap();
    let project = &store.projects().unwrap()[0];
    assert_eq!((project.name.as_str(), project.color.as_str()), ("Дача", "#3A944A"));
}

#[test]
fn note_moves_only_to_a_category_of_the_project() {
    let (_dir, store) = open();
    let id = store.add_project("Дом", "#1C71D8").unwrap();
    let other = store.create_project("Сад").unwrap();
    let category = store.create_category(other, None, "Грядки").unwrap();
    let note = store.create_note(id, None).unwrap();
    assert!(matches!(store.move_note(note, id, Some(category)), Err(Error::NotFound)));
    store.move_note(note, other, Some(category)).unwrap();
    let info = store.note(note).unwrap().unwrap().info;
    assert_eq!((info.project, info.category), (other, Some(category)));
}

/// Файл, который уже на сервере, заново не отправляется.
#[test]
fn uploaded_image_is_remembered() {
    let (_dir, store) = open();
    let project = store.create_project("Дом").unwrap();
    let note = store.create_note(project, None).unwrap();
    assert_eq!(store.server_note(note).unwrap(), None);
    let server = Id::new_v4();
    let png = b"\x89PNG\r\n\x1a\nimage";
    store.remember_image(note, server, "a.png", png).unwrap();
    store.remember_image(note, server, "a.png", png).unwrap();
    let image = store.attachment(server).unwrap().unwrap();
    assert_eq!(std::fs::read(image.path).unwrap(), png);
    assert_eq!(image.content_type, "image/png");
    store.forget_image(server).unwrap();
    assert!(store.attachment(server).unwrap().is_none());
}

/// Как на сервере: слова в любом порядке, «"фраза"», «-исключить», по всем проектам.
#[test]
fn search_looks_in_every_project() {
    let (_dir, store) = open();
    let add = |project, title: &str, text: &str| {
        let id = store.create_note(project, None).unwrap();
        store.save_note(id, title, text).unwrap();
        std::thread::sleep(std::time::Duration::from_millis(3));
        id
    };
    let (a, b) = (store.create_project("a").unwrap(), store.create_project("b").unwrap());
    add(a, "Ёлка", "купить гирлянду и шары");
    add(b, "Покупки", "Гирлянда, ЕЛКА");
    let gone = add(b, "Елка старая", "");
    store.delete_note(gone).unwrap();
    let find = |query: &str| -> Vec<String> {
        store.search(query).unwrap().into_iter().map(|n| n.title).collect()
    };
    assert_eq!(find("елка"), ["Ёлка", "Покупки"]); // совпадение в заголовке выше
    assert_eq!(find("шары ёлка"), ["Ёлка"]);
    assert_eq!(find("гирлянд"), ["Покупки", "Ёлка"]);
    assert_eq!(find("\"гирлянду и\""), ["Ёлка"]);
    assert_eq!(find("гирлянд -шары"), ["Покупки"]);
    assert!(find("100%").is_empty() && find("  ").is_empty() && find("-").is_empty());
}

#[test]
fn category_moves_to_another_project_with_its_contents() {
    let (_dir, store) = open();
    let home = store.create_project("Дом").unwrap();
    let away = store.create_project("Дача").unwrap();
    let outer = store.create_category(home, None, "Кухня").unwrap();
    let inner = store.create_category(home, Some(outer), "Техника").unwrap();
    let note = store.create_note(home, Some(inner)).unwrap();
    let first = store.create_category(away, None, "Грядки").unwrap();
    let second = store.create_category(away, Some(first), "Теплица").unwrap();

    // Чужой родитель, глубже трёх уровней, проекта нет.
    assert!(matches!(store.move_category(outer, away, Some(inner)), Err(Error::NotFound)));
    assert!(matches!(store.move_category(outer, away, Some(second)), Err(Error::TooDeep)));
    assert!(matches!(store.move_category(outer, Id::new_v4(), None), Err(Error::NotFound)));
    assert_eq!(store.categories(home).unwrap().len(), 2);

    store.move_category(outer, away, None).unwrap();
    assert!(store.categories(home).unwrap().is_empty());
    let top: Vec<_> =
        store.categories(away).unwrap().into_iter().filter(|c| c.parent.is_none()).collect();
    assert_eq!(top.last().unwrap().id, outer);
    let info = store.note(note).unwrap().unwrap().info;
    assert_eq!((info.project, info.category), (away, Some(inner)));
    store.move_category(outer, away, Some(first)).unwrap();
    let moved = store.categories(away).unwrap().into_iter().find(|c| c.id == outer).unwrap();
    assert_eq!(moved.parent, Some(first));
}

#[test]
fn latest_notes_are_from_all_projects() {
    let (_dir, store) = open();
    let (a, b) = (store.create_project("a").unwrap(), store.create_project("b").unwrap());
    let mut ids = Vec::new();
    for (i, project) in [a, b, a, b].into_iter().enumerate() {
        let id = store.create_note(project, None).unwrap();
        store.save_note(id, &i.to_string(), &"я".repeat(3000)).unwrap();
        ids.push(id);
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    // Закрепление на порядок не влияет.
    store.pin_note(ids[0], true).unwrap();
    store.delete_note(ids[3]).unwrap();
    let latest = store.latest(2).unwrap();
    assert_eq!(latest.iter().map(|n| n.info.id).collect::<Vec<_>>(), [ids[2], ids[1]]);
    assert_eq!(latest[0].text, "я".repeat(2000));
    assert_eq!(store.note_count().unwrap(), 3);
}
