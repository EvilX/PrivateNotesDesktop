use private_notes::i18n::pick;
use private_notes::login::login_message;
use private_notes_core::http::LoginError;

#[test]
fn language_follows_the_system() {
    assert_eq!(pick(["ru_RU.UTF-8"]), "ru");
    assert_eq!(pick(["ru"]), "ru");
    assert_eq!(pick(["de_DE.UTF-8"]), "en");
    assert_eq!(pick(["C"]), "en");
    assert_eq!(pick([""; 0]), "en");
    // Первая непустая переменная важнее остальных, LANGUAGE — список.
    assert_eq!(pick(["", "ru:en", "en_US.UTF-8"]), "ru");
    assert_eq!(pick(["en_US.UTF-8", "ru_RU.UTF-8"]), "en");
}

#[test]
fn login_errors_have_different_messages() {
    let rejected =
        LoginError::Rejected { code: "x".into(), detail: "Неверный пароль".into() };
    assert_eq!(login_message(&rejected), "Неверный пароль");
    let messages = [LoginError::BadAddress, LoginError::NotAServer, LoginError::Offline]
        .map(|e| login_message(&e));
    assert!(messages.iter().all(|m| !m.is_empty()));
    assert_ne!(messages[0], messages[1]);
    assert_ne!(messages[1], messages[2]);
    let throttled = LoginError::Rejected { code: "throttled".into(), detail: "42".into() };
    assert!(login_message(&throttled).contains("42"));
}

#[test]
fn status_shows_only_what_matters() {
    use private_notes::window::status_text;
    use private_notes_core::store::Pending;
    let none = Pending::default();
    assert_eq!(status_text(Some(true), none), "● Online");
    assert_eq!(status_text(Some(false), none), "○ Offline");
    let text = status_text(Some(false), Pending { count: 2, errors: 1 });
    assert!(text.contains(": 2") && text.contains(": 1") && text.ends_with("○ Offline"), "{text}");
}

#[test]
fn selection_moves_to_a_neighbour() {
    use private_notes::notes::restore_selection;
    use private_notes_core::store::Id;
    let ids: Vec<Id> = (0..4).map(|_| Id::new_v4()).collect();
    let without = |i: usize| {
        let mut list = ids.clone();
        list.remove(i);
        list
    };
    assert_eq!(restore_selection(&ids, Some(ids[1]), &ids), Some(ids[1]));
    assert_eq!(restore_selection(&ids, Some(ids[1]), &without(1)), Some(ids[2]));
    assert_eq!(restore_selection(&ids, Some(ids[3]), &without(3)), Some(ids[2]));
    assert_eq!(restore_selection(&ids, Some(ids[0]), &[]), None);
    assert_eq!(restore_selection(&ids, None, &ids), None);
}

#[test]
fn category_paths_follow_the_tree() {
    use private_notes::dialogs::category_paths;
    use private_notes_core::store::Store;
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let project = store.create_project("Дом").unwrap();
    store.create_category(project, None, "Сад").unwrap();
    let kitchen = store.create_category(project, None, "Кухня").unwrap();
    store.create_category(project, Some(kitchen), "Техника").unwrap();
    let paths = category_paths(&store.categories(project).unwrap());
    let names: Vec<_> = paths.into_iter().map(|(_, name)| name).collect();
    assert_eq!(names, ["Кухня", "Кухня / Техника", "Сад"]);
}
