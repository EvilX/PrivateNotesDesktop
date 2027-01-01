use private_notes_core::store::{Error, NoteFilter, Store};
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
    assert!(matches!(
        store.save_note(id, "a", "b"),
        Err(Error::NotFound)
    ));
}

#[test]
fn fourth_level_category_is_rejected() {
    let (_dir, store) = open();
    let project = store.create_project("Дом").unwrap();
    let mut parent = None;
    for name in ["1", "2", "3"] {
        parent = Some(store.create_category(project, parent, name).unwrap());
    }
    assert!(matches!(
        store.create_category(project, parent, "4"),
        Err(Error::TooDeep)
    ));
}

#[test]
fn delete_category_hides_nested_notes() {
    let (_dir, store) = open();
    let project = store.create_project("Дом").unwrap();
    let outer = store.create_category(project, None, "Кухня").unwrap();
    let inner = store
        .create_category(project, Some(outer), "Техника")
        .unwrap();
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
    let inner = store
        .create_category(project, Some(outer), "Техника")
        .unwrap();
    let free = store.create_note(project, None).unwrap();
    let in_outer = store.create_note(project, Some(outer)).unwrap();
    store.create_note(project, Some(inner)).unwrap();

    let ids = |filter| -> Vec<_> {
        store
            .notes(project, filter)
            .unwrap()
            .into_iter()
            .map(|n| n.id)
            .collect()
    };
    assert_eq!(ids(NoteFilter::All).len(), 3);
    assert_eq!(ids(NoteFilter::Uncategorized), [free]);
    assert_eq!(ids(NoteFilter::Category(outer)), [in_outer]);

    store.move_note(free, Some(outer)).unwrap();
    assert!(ids(NoteFilter::Uncategorized).is_empty());
    assert_eq!(ids(NoteFilter::Category(outer)).len(), 2);
}

#[test]
fn projects_are_sorted_by_name_ignoring_case() {
    let (_dir, store) = open();
    for name in ["ёлка", "Яма", "дом", "Ель"] {
        store.create_project(name).unwrap();
    }
    let names: Vec<_> = store
        .projects()
        .unwrap()
        .into_iter()
        .map(|p| p.name)
        .collect();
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
    let mode = |path: &str| {
        std::fs::metadata(dir.path().join(path))
            .unwrap()
            .permissions()
            .mode()
            & 0o777
    };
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
    store
        .add_image(note, "a.png", b"\x89PNG\r\n\x1a\n")
        .unwrap();

    store.wipe().unwrap();

    assert_eq!(store.meta("email").unwrap(), None);
    assert!(store.projects().unwrap().is_empty());
    assert_eq!(store.pending().unwrap().count, 0);
    assert_eq!(
        std::fs::read_dir(dir.path().join("data/files"))
            .unwrap()
            .count(),
        0
    );
}
