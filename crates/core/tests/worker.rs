mod common;

use async_channel::Receiver;
use common::FakeRemote;
use private_notes_core::remote::RemoteError;
use private_notes_core::store::Store;
use private_notes_core::worker::{Event, Schedule, Worker};
use std::time::{Duration, Instant};

const SCHEDULE: Schedule = Schedule {
    interval: Some(Duration::from_secs(60)),
    at_start: true,
    delay: Duration::from_millis(50),
    retry: Duration::from_secs(60),
};

fn start(remote: &FakeRemote) -> (tempfile::TempDir, Worker, Receiver<Event>) {
    let dir = tempfile::tempdir().unwrap();
    Store::open(dir.path()).unwrap();
    let (worker, events) =
        Worker::spawn(dir.path().into(), Box::new(remote.clone()), "(конфликт)".into(), SCHEDULE);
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
    let (dir, worker, events) = start(&remote);
    wait(&events, |e| matches!(e, Event::Status { online: false, .. }));
    let store = Store::open(dir.path()).unwrap();
    assert_eq!(store.synced().unwrap(), None);
    worker.kick();
    wait(&events, online);
    assert!(store.synced().unwrap().unwrap().ends_with('Z'));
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
    let (worker, _events) =
        Worker::spawn(dir.path().into(), Box::new(remote.clone()), "(конфликт)".into(), SCHEDULE);
    std::thread::sleep(Duration::from_millis(200));
    worker.stop();
    assert_eq!(*remote.calls().last().unwrap(), "create_note");
    private_notes_core::sync::sync_once(&store, &remote, "", &|| ()).unwrap();
    assert_eq!(remote.all_notes().len(), 1);
}

fn start_with(
    remote: &FakeRemote,
    schedule: Schedule,
    fill: impl Fn(&Store),
) -> (tempfile::TempDir, Worker, Receiver<Event>) {
    let dir = tempfile::tempdir().unwrap();
    fill(&Store::open(dir.path()).unwrap());
    let (worker, events) =
        Worker::spawn(dir.path().into(), Box::new(remote.clone()), String::new(), schedule);
    (dir, worker, events)
}

/// Без проверки при старте поток молчит, пока его не позовут или не подойдёт время.
#[test]
fn start_can_be_silent() {
    let remote = FakeRemote::new();
    let manual = Schedule { interval: None, at_start: false, ..SCHEDULE };
    let (_dir, worker, events) = start_with(&remote, manual, |_| ());
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(cycles(&remote), 0);
    worker.kick();
    wait(&events, online);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(cycles(&remote), 1);

    let remote = FakeRemote::new();
    let soon = Schedule { interval: Some(Duration::from_millis(100)), ..manual };
    let (_dir, _worker, events) = start_with(&remote, soon, |_| ());
    wait(&events, online);
    wait(&events, online);
}

/// Правки уходят при любом расписании: и оставшиеся с прошлого раза, и после сбоя сети.
#[test]
fn edits_are_sent_without_schedule() {
    let remote = FakeRemote::new();
    remote.fail_next("create_project", RemoteError::Offline);
    let manual =
        Schedule { interval: None, at_start: false, retry: Duration::from_millis(100), ..SCHEDULE };
    let (_dir, _worker, events) = start_with(&remote, manual, |store| {
        store.create_project("Дом").unwrap();
    });
    wait(&events, |e| matches!(e, Event::Status { online: false, .. }));
    wait(&events, |e| matches!(e, Event::Status { online: true, pending } if pending.count == 0));
    let sent = cycles(&remote);
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(cycles(&remote), sent);
}

/// Новый период действует сразу, без перезапуска.
#[test]
fn interval_changes_on_the_fly() {
    let remote = FakeRemote::new();
    let (_dir, worker, events) = start(&remote);
    wait(&events, online);
    worker.set_interval(Some(Duration::from_millis(50)));
    wait(&events, online);
    wait(&events, online);
    worker.set_interval(None);
    std::thread::sleep(Duration::from_millis(150));
    let before = cycles(&remote);
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(cycles(&remote), before);
}

/// Два процесса с одной базой синхронизируются по очереди.
#[test]
fn two_workers_create_a_note_once() {
    let remote = FakeRemote::new();
    let dir = tempfile::tempdir().unwrap();
    let store = Store::open(dir.path()).unwrap();
    let project = store.create_project("Дом").unwrap();
    store.create_note(project, None).unwrap();
    remote.on_next("create_note", |_| std::thread::sleep(Duration::from_millis(300)));
    let spawn =
        || Worker::spawn(dir.path().into(), Box::new(remote.clone()), String::new(), SCHEDULE);
    let ((_a, first), (_b, second)) = (spawn(), spawn());
    wait(&first, online);
    wait(&second, online);
    assert_eq!(remote.all_notes().len(), 1);
}
