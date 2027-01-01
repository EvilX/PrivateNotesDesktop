use private_notes::login::login_message;
use private_notes_core::http::LoginError;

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
fn sizes_are_short() {
    use private_notes::size::format_size;
    const KB: u64 = 1024;
    for (bytes, text) in [
        (0, "0KB"),
        (3, "0.01KB"),
        (300, "0.29KB"),
        (KB, "1KB"),
        (100 * KB, "100KB"),
        (511 * KB, "511KB"),
        (KB * KB, "1MB"),
        (3_000_000, "2.86MB"),
        (512 * KB * KB, "0.5GB"),
        (5000 * KB * KB * KB, "5000GB"),
    ] {
        assert_eq!(format_size(bytes), text, "{bytes}");
    }
}

#[test]
fn status_shows_only_what_matters() {
    use private_notes::window::pending_text;
    use private_notes_core::store::Pending;
    assert_eq!(pending_text(Pending::default()), "");
    let text = pending_text(Pending { count: 2, errors: 1 });
    assert!(text.contains("Errors: 1") && text.contains("Not sent: 2"), "{text}");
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

#[test]
fn tab_shows_at_most_32_characters() {
    use private_notes::tabs::short_name;
    let fits = "я".repeat(32);
    assert_eq!(short_name(&fits), fits);
    assert_eq!(short_name(&"я".repeat(33)), format!("{}…", "я".repeat(31)));
}

#[test]
fn drop_zones() {
    use private_notes::dragging::{Zone, Zones};
    let beside = Zones { before: true, inside: false, after: true };
    assert_eq!(beside.pick(0.4), Some(Zone::Before));
    assert_eq!(beside.pick(0.6), Some(Zone::After));
    let all = Zones { inside: true, ..beside };
    assert_eq!(all.pick(0.1), Some(Zone::Before));
    assert_eq!(all.pick(0.5), Some(Zone::Inside));
    assert_eq!(all.pick(0.9), Some(Zone::After));
    assert_eq!(Zones { inside: true, ..Zones::default() }.pick(0.0), Some(Zone::Inside));
    assert_eq!(Zones::default().pick(0.5), None);
}

/// Время и порядок дня и месяца берутся из образцов даты в локали системы.
#[test]
fn dates_follow_the_locale() {
    use private_notes::dates::{TimeFormat, month_first, twelve_hours};
    let auto = |gnome, sample| twelve_hours(TimeFormat::Auto, gnome, sample);
    assert!(auto(None, "01:05:00 PM") && auto(None, "1:05:00 PM") && auto(None, "下午1:05"));
    assert!(!auto(None, "13:05:00") && !auto(None, "13.05.00") && !auto(None, ""));
    // Переключатель GNOME важнее локали.
    assert!(!auto(Some("24h"), "01:05:00 PM") && auto(Some("12h"), "13:05:00"));
    assert!(twelve_hours(TimeFormat::H12, Some("24h"), "13:05:00"));
    assert!(!twelve_hours(TimeFormat::H24, Some("12h"), "01:05:00 PM"));
    assert!(month_first("11/25/2033") && month_first("2033年11月25日"));
    assert!(!month_first("25/11/33") && !month_first("25.11.2033"));
}

#[test]
fn window_returns_to_a_visible_place() {
    use private_notes::placement::on_screen;
    let screens = [(0, 30, 1920, 1050), (1920, 0, 1280, 1024)];
    let size = (1000, 700);
    for (saved, place) in [
        ((100, 200), Some((100, 200))),
        ((2000, 100), Some((2000, 100))),
        // Часть окна за краем.
        ((-300, 600), Some((0, 380))),
        ((2900, -50), Some((2200, 0))),
        // Этот экран отключили.
        ((4000, 100), None),
    ] {
        assert_eq!(on_screen(saved, size, &screens), place, "{saved:?}");
    }
    assert_eq!(on_screen((50, 40), (3000, 2000), &screens[..1]), Some((0, 30)));
    assert_eq!(on_screen((0, 0), size, &[]), None);
}
