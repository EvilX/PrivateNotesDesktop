//! Поток синхронизации.

use crate::remote::Remote;
use crate::store::{Error, Pending, Store};
use crate::sync::{ABANDON, FINISH, RUN, SyncError, sync_until};
use async_channel::Receiver;
use std::cell::Cell;
use std::fs::{File, TryLockError};
use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError, Sender};
use std::time::{Duration, Instant};

#[derive(Debug)]
pub enum Event {
    Status {
        online: bool,
        pending: Pending,
    },
    /// Данные в базе изменились.
    Changed,
    /// Нужно войти снова. Поток остановлен.
    SessionExpired,
    /// Сбой локальной базы.
    Failed(String),
}

enum Command {
    Kick,
    Interval(Option<Duration>),
    Stop,
}

pub struct Worker {
    commands: Sender<Command>,
    done: mpsc::Receiver<()>,
    stop: Arc<AtomicU8>,
}

/// Чаще перечитывать список при первой загрузке незачем.
const CHANGED_INTERVAL: Duration = Duration::from_millis(300);

/// Когда синхронизироваться.
#[derive(Debug, Clone, Copy)]
pub struct Schedule {
    /// Как часто проверять, нет ли на сервере нового. `None` — только по `kick`.
    pub interval: Option<Duration>,
    /// Проверить сразу. Неотправленные правки уходят при запуске в любом случае.
    pub at_start: bool,
    /// Пауза после `kick`, за которую набираются следующие правки.
    pub delay: Duration,
    /// Через сколько повторить, если правки не удалось отправить.
    pub retry: Duration,
}

impl Worker {
    pub fn spawn(
        dir: PathBuf,
        remote: Box<dyn Remote + Send>,
        conflict_suffix: String,
        schedule: Schedule,
    ) -> (Worker, Receiver<Event>) {
        let (commands, inbox) = mpsc::channel();
        let (finished, done) = mpsc::channel();
        let (events, receiver) = async_channel::unbounded();
        let stop = Arc::new(AtomicU8::new(RUN));
        let stopped = stop.clone();
        std::thread::spawn(move || {
            let send = |event| {
                let _ = events.send_blocking(event);
            };
            if let Err(e) = run(&dir, &*remote, &conflict_suffix, schedule, &inbox, &send, &stopped)
            {
                send(Event::Failed(e.to_string()));
            }
            let _ = finished.send(());
        });
        (Worker { commands, done, stop }, receiver)
    }

    /// Синхронизировать скоро: после правки или появления сети.
    pub fn kick(&self) {
        let _ = self.commands.send(Command::Kick);
    }

    /// Меняет период проверки. Отсчёт идёт от последней синхронизации.
    pub fn set_interval(&self, interval: Option<Duration>) {
        let _ = self.commands.send(Command::Interval(interval));
    }

    /// Ждёт ответа на текущий запрос, но не дольше 5 секунд.
    pub fn stop(self) {
        self.stop_within(Duration::from_secs(5));
    }

    /// Ответ, пришедший позже `limit`, уже не применяется.
    pub fn stop_within(self, limit: Duration) {
        self.stop.store(FINISH, Ordering::Relaxed);
        let _ = self.commands.send(Command::Stop);
        let _ = self.done.recv_timeout(limit);
        self.stop.store(ABANDON, Ordering::Relaxed);
    }
}

/// Одна база — одна синхронизация: быстрая заметка отправляется из отдельного процесса,
/// и вдвоём они создали бы её на сервере дважды. `None` — пора остановиться.
fn lock(dir: &Path, stop: &AtomicU8) -> Result<Option<File>, Error> {
    let file = File::create(dir.join("sync.lock"))?;
    loop {
        match file.try_lock() {
            Ok(()) => return Ok(Some(file)),
            Err(TryLockError::WouldBlock) if stop.load(Ordering::Relaxed) != RUN => {
                return Ok(None);
            }
            Err(TryLockError::WouldBlock) => std::thread::sleep(Duration::from_millis(100)),
            // Файловая система без блокировок: работаем как раньше.
            Err(TryLockError::Error(e)) if e.kind() == ErrorKind::Unsupported => {
                return Ok(Some(file));
            }
            Err(TryLockError::Error(e)) => return Err(e.into()),
        }
    }
}

fn run(
    dir: &Path,
    remote: &dyn Remote,
    suffix: &str,
    schedule: Schedule,
    inbox: &mpsc::Receiver<Command>,
    send: &dyn Fn(Event),
    stop: &AtomicU8,
) -> Result<(), Error> {
    let store = Store::open(dir)?;
    store.clear_errors()?;
    store.sweep_files()?;
    let Schedule { mut interval, at_start, delay, retry } = schedule;
    let mut sync = at_start || store.pending()?.count > 0;
    loop {
        let mut not_before = Instant::now();
        let mut again = None;
        if sync {
            let last = Cell::new(None::<Instant>);
            let skipped = Cell::new(false);
            let on_change = || {
                if last.get().is_none_or(|at| at.elapsed() >= CHANGED_INTERVAL) {
                    last.set(Some(Instant::now()));
                    skipped.set(false);
                    send(Event::Changed);
                } else {
                    skipped.set(true);
                }
            };
            let Some(lock) = lock(dir, stop)? else { return Ok(()) };
            let result = sync_until(&store, remote, suffix, &on_change, stop);
            drop(lock);
            if skipped.get() {
                send(Event::Changed);
            }
            let (online, failed) = match result {
                Ok(()) => {
                    store.mark_synced()?;
                    (true, false)
                }
                Err(SyncError::Offline) => (false, true),
                Err(SyncError::RetryAfter(wait)) => {
                    not_before = Instant::now() + wait;
                    again = Some(not_before);
                    (true, false)
                }
                Err(SyncError::SessionExpired) => {
                    send(Event::SessionExpired);
                    return Ok(());
                }
                Err(SyncError::Store(e)) => {
                    send(Event::Failed(e.to_string()));
                    (true, true)
                }
            };
            let pending = store.pending()?;
            if failed && (interval.is_some() || pending.count > pending.errors) {
                again = Some(Instant::now() + retry);
            }
            send(Event::Status { online, pending });
        }
        sync = true;

        let checked = Instant::now();
        loop {
            let next = interval.map(|interval| checked + interval);
            let wake = [next, again].into_iter().flatten().min().map(|at| at.max(not_before));
            let command = match wake {
                Some(at) => inbox.recv_timeout(at.saturating_duration_since(Instant::now())),
                None => inbox.recv().map_err(|_| RecvTimeoutError::Disconnected),
            };
            match command {
                // Первая правка назначает время, следующие его не отодвигают.
                Ok(Command::Kick) => {
                    let soon = Instant::now() + delay;
                    again = Some(again.map_or(soon, |at| at.min(soon)));
                }
                Ok(Command::Interval(new)) => interval = new,
                Ok(Command::Stop) | Err(RecvTimeoutError::Disconnected) => return Ok(()),
                Err(RecvTimeoutError::Timeout) => break,
            }
        }
    }
}
