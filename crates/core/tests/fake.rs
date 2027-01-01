mod common;

use common::FakeRemote;
use private_notes_core::remote::{NoteFields, NotePatch, Remote, RemoteError};

fn fields(project: uuid::Uuid, text: &str) -> NoteFields {
    NoteFields { project, category: None, title: "t".into(), text: text.into(), pinned: false }
}

fn edit(text: &str) -> NotePatch {
    NotePatch { text: Some(text.into()), ..NotePatch::default() }
}

#[test]
fn stale_version_conflicts() {
    let remote = FakeRemote::new();
    let project = remote.add_project("Дом");
    let note = remote.create_note(&fields(project, "a")).unwrap();
    let updated = remote.update_note(note.info.id, 1, &edit("b")).unwrap();
    assert_eq!(updated.info.version, 2);
    let stale = remote.update_note(note.info.id, 1, &edit("c"));
    assert_eq!(stale.unwrap_err(), RemoteError::VersionConflict);
    assert_eq!(remote.note(note.info.id).unwrap().text, "b");
}

#[test]
fn cascade_removes_notes() {
    let remote = FakeRemote::new();
    let project = remote.add_project("Дом");
    let outer = remote.add_category(project, None, "Кухня");
    let inner = remote.add_category(project, Some(outer), "Техника");
    let note = remote.add_note(project, Some(inner), "t", "x");
    remote.delete_category(outer).unwrap();
    assert!(remote.categories(project).unwrap().is_empty());
    assert_eq!(remote.note(note).unwrap_err(), RemoteError::NotFound);
}

#[test]
fn hooks_fire_once() {
    let remote = FakeRemote::new();
    remote.fail_next("projects", RemoteError::Offline);
    assert_eq!(remote.projects().unwrap_err(), RemoteError::Offline);
    remote.on_next("projects", |r| {
        r.add_project("Дом");
    });
    assert_eq!(remote.projects().unwrap().len(), 1);
    assert_eq!(remote.calls(), ["projects", "projects"]);
}
