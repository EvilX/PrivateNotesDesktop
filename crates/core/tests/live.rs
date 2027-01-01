//! Проверка с настоящим сервером. Запускается через scripts/live-test.sh.

use private_notes_core::http::{Credentials, HttpRemote, LoginError, TokenStore, Tokens, login};
use private_notes_core::remote::Remote;
use private_notes_core::store::{Id, NoteFilter, Store};
use private_notes_core::sync::sync_once;
use std::collections::BTreeMap;
use std::sync::{Arc, Mutex};

const EMAIL: &str = "live@example.com";
const PASSWORD: &str = "Korrekt-Horse-42";
const SUFFIX: &str = "(конфликт)";

#[derive(Default)]
struct Memory(Mutex<Option<Tokens>>);

impl TokenStore for Memory {
    fn load(&self) -> Option<Tokens> {
        self.0.lock().unwrap().clone()
    }
    fn save(&self, tokens: &Tokens) {
        *self.0.lock().unwrap() = Some(tokens.clone());
    }
    fn clear(&self) {
        *self.0.lock().unwrap() = None;
    }
}

fn user(password: &str) -> Credentials {
    Credentials { email: EMAIL.into(), password: password.into(), ..Credentials::default() }
}

struct Device {
    store: Store,
    remote: HttpRemote,
    tokens: Arc<Memory>,
    _dir: tempfile::TempDir,
}

impl Device {
    fn new(server: &str) -> Self {
        let (base, session) = login(server, &user(PASSWORD), "ru").unwrap();
        let tokens = Arc::new(Memory::default());
        tokens.save(&session.tokens);
        let dir = tempfile::tempdir().unwrap();
        Device {
            store: Store::open(dir.path()).unwrap(),
            remote: HttpRemote::new(base, tokens.clone(), "ru".into()),
            tokens,
            _dir: dir,
        }
    }

    fn sync(&self) {
        sync_once(&self.store, &self.remote, SUFFIX, &|| ()).unwrap();
        let pending = self.store.pending().unwrap();
        assert_eq!((pending.count, pending.errors), (0, 0));
    }

    fn project(&self) -> Id {
        self.store.projects().unwrap()[0].id
    }

    /// Заметки по заголовкам: путь категории и текст.
    fn contents(&self) -> BTreeMap<String, (Option<String>, String)> {
        let project = self.project();
        let categories = self.store.categories(project).unwrap();
        let notes = self.store.notes(project, NoteFilter::All).unwrap();
        notes
            .into_iter()
            .map(|info| {
                let category = categories.iter().find(|c| Some(c.id) == info.category);
                let text = self.store.note(info.id).unwrap().unwrap().text;
                (info.title, (category.map(|c| c.name.clone()), text))
            })
            .collect()
    }

    fn find(&self, title: &str) -> Id {
        let notes = self.store.notes(self.project(), NoteFilter::All).unwrap();
        notes.into_iter().find(|n| n.title == title).unwrap().id
    }
}

fn png() -> Vec<u8> {
    // Прозрачная точка 1×1.
    let hex = "89504e470d0a1a0a0000000d49484452000000010000000108060000001f15c489\
               0000000d49444154789c6360000002000001e221bc330000000049454e44ae426082";
    let hex: String = hex.split_whitespace().collect();
    (0..hex.len()).step_by(2).map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap()).collect()
}

#[test]
#[ignore = "нужен сервер: scripts/live-test.sh"]
fn two_devices_agree() {
    let server = std::env::var("PN_TEST_URL").expect("PN_TEST_URL");
    let body =
        format!(r#"{{"email":"{EMAIL}","password":"{PASSWORD}","password_confirm":"{PASSWORD}"}}"#);
    ureq::post(format!("{server}/api/v1/auth/register"))
        .header("Content-Type", "application/json")
        .send(body)
        .expect("регистрация первого пользователя");
    let wrong = login(&server, &user("wrong"), "ru");
    assert!(matches!(wrong, Err(LoginError::Rejected { .. })), "{wrong:?}");

    let a = Device::new(&server);
    let b = Device::new(&server);

    // Создание: вложенные категории, заметка с картинкой.
    let project = a.store.create_project("Дом").unwrap();
    let kitchen = a.store.create_category(project, None, "Кухня").unwrap();
    let devices = a.store.create_category(project, Some(kitchen), "Техника").unwrap();
    let note = a.store.create_note(project, Some(devices)).unwrap();
    let image = a.store.add_image(note, "точка.png", &png()).unwrap();
    a.store.save_note(note, "Плита", &format!("# Плита\n\n![т](attachment:{image})\n")).unwrap();
    a.sync();
    b.sync();
    assert_eq!(b.contents(), a.contents());
    assert_eq!(b.contents()["Плита"].0.as_deref(), Some("Техника"));
    let text = &b.contents()["Плита"].1;
    let id = text.split("attachment:").nth(1).unwrap().split(')').next().unwrap();
    let file = b.store.attachment(id.parse().unwrap()).unwrap().expect("картинка скачана");
    assert_eq!(file.filename, "точка.png");

    // Порядок проектов, перенос и порядок категорий.
    let second = a.store.create_project("Работа").unwrap();
    let garden = a.store.create_category(project, None, "Сад").unwrap();
    a.sync();
    a.store.place_project(second, 0).unwrap();
    a.store.place_category(garden, None, Some(0)).unwrap();
    a.store.place_category(devices, Some(garden), None).unwrap();
    a.sync();
    b.sync();
    let order = |d: &Device| {
        let projects = d.store.projects().unwrap();
        let home = projects.iter().find(|p| p.name == "Дом").unwrap().id;
        let categories = d.store.categories(home).unwrap();
        let parent = |id| categories.iter().find(|c| Some(c.id) == id).map(|c| c.name.clone());
        (
            projects.iter().map(|p| p.name.clone()).collect::<Vec<_>>(),
            categories.iter().map(|c| (parent(c.parent), c.name.clone())).collect::<Vec<_>>(),
        )
    };
    assert_eq!(order(&a), order(&b));
    assert_eq!(order(&b).0, ["Работа", "Дом"]);
    let top: Vec<_> = order(&b).1.into_iter().filter(|c| c.0.is_none()).map(|c| c.1).collect();
    assert_eq!(top, ["Сад", "Кухня"]);
    assert!(order(&b).1.contains(&(Some("Сад".into()), "Техника".into())));

    // Категория уходит в другой проект вместе с вложенной и её заметкой, потом обратно.
    a.store.move_category(garden, second, None).unwrap();
    a.sync();
    b.sync();
    let named =
        |name: &str| b.store.projects().unwrap().into_iter().find(|p| p.name == name).unwrap().id;
    let (home, work) = (named("Дом"), named("Работа"));
    assert_eq!(b.store.notes(work, NoteFilter::All).unwrap()[0].title, "Плита");
    assert!(b.store.notes(home, NoteFilter::All).unwrap().is_empty());
    let moved = b.store.categories(work).unwrap();
    assert_eq!(moved.len(), 2);
    let top = moved.iter().find(|c| c.parent.is_none()).unwrap().id;
    b.store.move_category(top, home, None).unwrap();
    b.sync();
    a.sync();
    assert_eq!(a.store.categories(project).unwrap().len(), 3);
    let back = a.store.note(note).unwrap().unwrap().info;
    assert_eq!((back.project, back.category), (project, Some(devices)));

    a.store.place_category(devices, Some(kitchen), None).unwrap();
    a.store.delete_category(garden).unwrap();
    a.store.delete_project(second).unwrap();
    a.sync();
    b.sync();

    // Правка и перенос.
    let on_b = b.find("Плита");
    b.store.save_note(on_b, "Плита", "новый текст\n").unwrap();
    b.store.move_note(on_b, b.project(), None).unwrap();
    b.sync();
    a.sync();
    assert_eq!(a.contents()["Плита"], (None, "новый текст\n".into()));

    // Закрепление не меняет дату.
    let info = |d: &Device| d.store.note(d.find("Плита")).unwrap().unwrap().info;
    let before = info(&a).updated_at;
    a.store.pin_note(note, true).unwrap();
    a.sync();
    b.sync();
    assert!(info(&b).pinned);
    assert_eq!((info(&a).updated_at, info(&b).updated_at), (before.clone(), before));
    assert_eq!(info(&a).created_at, info(&b).created_at);

    // Перенос в другой проект и обратно, цвет проекта.
    let other = a.store.add_project("Архив", "#E62D42").unwrap();
    let shelf = a.store.create_category(other, None, "Полка").unwrap();
    a.store.move_note(note, other, Some(shelf)).unwrap();
    a.sync();
    b.sync();
    let projects = b.store.projects().unwrap();
    let archive = projects.iter().find(|p| p.name == "Архив").unwrap();
    assert_eq!(archive.color, "#E62D42");
    let moved = b.store.note(on_b).unwrap().unwrap().info;
    assert_eq!(moved.project, archive.id);
    assert!(moved.category.is_some());
    a.store.move_note(note, project, None).unwrap();
    a.sync();
    a.store.delete_project(other).unwrap();
    a.sync();
    b.sync();

    // Публичные ссылки, файлы и сессии идут на сервер напрямую.
    let on_server = a.store.server_note(note).unwrap().unwrap();
    let share = a.remote.create_share(on_server, "секрет").unwrap();
    assert!(share.has_password && a.remote.shares(on_server).unwrap() == [share.clone()]);
    a.remote.delete_share(share.id).unwrap();
    let before = a.remote.storage().unwrap();
    assert!(before.attachments > 0 && before.text > 0 && before.notes_count > 0);
    let file = a.remote.upload(on_server, "список.txt", b"1\n2\n").unwrap();
    assert!(!file.is_image);
    let after = a.remote.storage().unwrap();
    assert_eq!(after.attachments, before.attachments + 4);
    assert_eq!(after.attachments_count, before.attachments_count + 1);
    let fresh = b.remote.attachment(file.id).unwrap();
    assert_eq!(b.remote.download(&fresh.url).unwrap(), b"1\n2\n");
    a.remote.delete_attachment(file.id).unwrap();
    assert!(a.remote.note(on_server).unwrap().attachments.iter().all(|f| f.id != file.id));
    let sessions = a.remote.sessions().unwrap();
    assert_eq!(sessions.len(), 2);
    assert!(sessions.iter().all(|s| s.client == private_notes_core::http::CLIENT));
    assert!(!a.remote.me().unwrap().two_factor_enabled);
    assert_eq!(a.remote.setup_two_factor().unwrap().otpauth_url.split(':').next(), Some("otpauth"));

    // Конфликт: обе версии остаются на обоих устройствах.
    a.store.save_note(note, "Плита", "с первого\n").unwrap();
    b.store.save_note(on_b, "Плита", "со второго\n").unwrap();
    a.sync();
    b.sync();
    a.sync();
    let all = a.contents();
    assert_eq!(all, b.contents());
    assert_eq!(all["Плита"].1, "с первого\n");
    assert_eq!(all["Плита (конфликт)"].1, "со второго\n");

    // Удаление.
    a.store.delete_note(note).unwrap();
    a.store.delete_category(kitchen).unwrap();
    a.sync();
    b.sync();
    assert_eq!(b.contents().into_keys().collect::<Vec<_>>(), ["Плита (конфликт)"]);
    assert!(b.store.categories(b.project()).unwrap().is_empty());

    // Корзина: последняя правка без сети, восстановление, перенос файла.
    let trashed = a.remote.trashed_notes().unwrap();
    let lost = trashed.iter().find(|n| n.title == "Плита").unwrap();
    assert_eq!(lost.place, "Дом");
    let last = a.find("Плита (конфликт)");
    a.store.save_note(last, "Последняя", "перед удалением\n").unwrap();
    a.store.delete_note(last).unwrap();
    a.sync();
    b.sync();
    assert!(b.contents().is_empty());
    let trashed = a.remote.trashed_notes().unwrap();
    let last = trashed.iter().find(|n| n.title == "Последняя").unwrap();
    assert!(last.place_exists);
    assert_eq!(a.remote.restore_note(last.id, None).unwrap().text, "перед удалением\n");
    a.remote.restore_note(lost.id, None).unwrap();
    a.sync();
    b.sync();
    assert_eq!(b.contents().into_keys().collect::<Vec<_>>(), ["Плита", "Последняя"]);
    assert_eq!(a.contents(), b.contents());
    let file = a.remote.upload(lost.id, "a.txt", b"1").unwrap();
    assert_eq!(a.remote.move_attachment(file.id, last.id).unwrap().note, Some(last.id));
    a.remote.delete_attachment(file.id).unwrap();
    a.store.delete_note(a.find("Последняя")).unwrap();
    a.sync();
    assert!(!a.remote.trashed_files().unwrap().iter().any(|f| f.id == file.id && f.place_exists));
    assert!(a.remote.restore_file(file.id, None).is_err());
    assert_eq!(a.remote.restore_file(file.id, Some(lost.id)).unwrap().note, Some(lost.id));
    assert!(a.remote.storage().unwrap().trash.unwrap() > 0);
    a.remote.erase_note(None).unwrap();
    a.remote.erase_file(None).unwrap();
    assert_eq!(a.remote.storage().unwrap().trash, Some(0));

    // Выход отзывает сессию на сервере.
    let refresh = a.tokens.load().unwrap().refresh;
    a.remote.logout();
    assert!(a.tokens.load().is_none());
    let reused = ureq::post(format!("{server}/api/v1/auth/refresh"))
        .header("Content-Type", "application/json")
        .send(format!(r#"{{"refresh":"{refresh}"}}"#));
    assert!(reused.is_err(), "старая сессия всё ещё работает");
}
