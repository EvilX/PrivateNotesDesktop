mod common;

use async_channel::Receiver;
use common::FakeRemote;
use private_notes_core::remote::RemoteError;
use private_notes_core::store::Store;
use private_notes_core::worker::{Event, Worker};
use std::time::{Duration, Instant};

fn start(remote: &FakeRemote) -> (tempfile::TempDir, Worker, Receiver<Event>) {
    let dir = tempfile::tempdir().unwrap();
    Store::open(dir.path()).unwrap();
    let (worker, events) = Worker::spawn(
        dir.path().into(),
        Box::new(remote.clone()),
        "(конфликт)".into(),
        Duration::from_secs(60),
        Duration::from_millis(50),
    );
    (dir, worker, events)
}

/// Ждёт событие, для которого `f` вернёт `true`.
fn wait(events: &Receiver<Event>, f: impl Fn(&Event) -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while Instant::now() < end {
        match events.try_recv() {
            Ok(event) if f(&event) => return,
            Ok(_) => {}
            Err(_) => std::thread::sleep(Duration::from_millis(5)),
        }
    }
    panic!("событие не пришло");
}

fn online(event: &Event) -> bool {
    matches!(event, Event::Status { online: true, .. })
}

fn cycles(remote: &FakeRemote) -> usize {
    remote.calls().iter().filter(|c| **c == "projects").count()
}

#[test]
fn first_sync_reports_changes() {
    let remote = FakeRemote::new();
    remote.add_project("Дом");
    let (_dir, _worker, events) = start(&remote);
    wait(&events, |e| matches!(e, Event::Changed));
    wait(&events, online);
}

#[test]
fn kicks_are_coalesced() {
    let remote = FakeRemote::new();
    let (_dir, worker, events) = start(&remote);
    wait(&events, online);
    for _ in 0..10 {
        worker.kick();
    }
    wait(&events, online);
    std::thread::sleep(Duration::from_millis(200));
    assert!((2..=3).contains(&cycles(&remote)), "{}", cycles(&remote));
}

#[test]
fn goes_offline_and_back() {
    let remote = FakeRemote::new();
    remote.fail_next("projects", RemoteError::Offline);
    let (_dir, worker, events) = start(&remote);
    wait(&events, |e| matches!(e, Event::Status { online: false, .. }));
    worker.kick();
    wait(&events, online);
}

#[test]
fn retry_after_is_respected() {
    let remote = FakeRemote::new();
    remote.fail_next("projects", RemoteError::RetryAfter(Duration::from_millis(600)));
    let (_dir, worker, events) = start(&remote);
    std::thread::sleep(Duration::from_millis(150));
    worker.kick();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(cycles(&remote), 1);
    while events.try_recv().is_ok() {}
    wait(&events, online);
    assert!(cycles(&remote) >= 2);
}

#[test]
fn expired_session_stops() {
    let remote = FakeRemote::new();
    remote.fail_next("projects", RemoteError::SessionExpired);
    let (_dir, worker, events) = start(&remote);
    wait(&events, |e| matches!(e, Event::SessionExpired));
    worker.kick();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(cycles(&remote), 1);
}

#[test]
fn stop_returns() {
    let remote = FakeRemote::new();
    let (_dir, worker, events) = start(&remote);
    wait(&events, online);
    let begin = Instant::now();
    worker.stop();
    assert!(begin.elapsed() < Duration::from_secs(1));
}

/// После выхода из аккаунта поток не должен дописать данные в стёртую базу.
#[test]
fn nothing_is_applied_after_stop() {
    let remote = FakeRemote::new();
    remote.add_project("Дом");
    remote.on_next("projects", |_| std::thread::sleep(Duration::from_millis(300)));
    let (dir, worker, _events) = start(&remote);
    std::thread::sleep(Duration::from_millis(100));
    worker.stop_within(Duration::from_millis(50));
    std::thread::sleep(Duration::from_millis(400));
    assert_eq!(remote.calls(), ["projects"]);
    assert!(Store::open(dir.path()).unwrap().projects().unwrap().is_empty());
}

/// Окно закрыли, пока сервер создавал заметку: ответ нужно запомнить, иначе
/// в следующий раз она создастся ещё раз.
#[test]
fn answer_is_kept_when_stopped_during_create() {
    let remote = FakeRemote::new();
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let project = store.create_project("Дом").unwrap();
    let note = store.create_note(project, None).unwrap();
    store.save_note(note, "t", "x").unwrap();
    remote.on_next("create_note", |_| std::thread::sleep(Duration::from_millis(400)));
    let (worker, _events) = Worker::spawn(
        dir.path().into(),
        Box::new(remote.clone()),
        "(конфликт)".into(),
        Duration::from_secs(60),
        Duration::from_millis(50),
    );
    std::thread::sleep(Duration::from_millis(200));
    worker.stop();
    assert_eq!(*remote.calls().last().unwrap(), "create_note");
    private_notes_core::sync::sync_once(&store, &remote, "", &|| ()).unwrap();
    assert_eq!(remote.all_notes().len(), 1);
}
