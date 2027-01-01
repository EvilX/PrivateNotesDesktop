//! Поток синхронизации.

use crate::remote::Remote;
use crate::store::{Error, Pending, Store};
use crate::sync::{ABANDON, FINISH, RUN, SyncError, sync_until};
use async_channel::Receiver;
use std::cell::Cell;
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
    Stop,
}

pub struct Worker {
    commands: Sender<Command>,
    done: mpsc::Receiver<()>,
    stop: Arc<AtomicU8>,
}

/// Чаще перечитывать список при первой загрузке незачем.
const CHANGED_INTERVAL: Duration = Duration::from_millis(300);

impl Worker {
    /// `interval` — период синхронизации, `delay` — пауза после `kick`, за которую
    /// набираются следующие правки.
    pub fn spawn(
        dir: PathBuf,
        remote: Box<dyn Remote + Send>,
        conflict_suffix: String,
        interval: Duration,
        delay: Duration,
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
            if let Err(e) =
                run(&dir, &*remote, &conflict_suffix, interval, delay, &inbox, &send, &stopped)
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

#[allow(clippy::too_many_arguments)]
fn run(
    dir: &Path,
    remote: &dyn Remote,
    suffix: &str,
    interval: Duration,
    delay: Duration,
    inbox: &mpsc::Receiver<Command>,
    send: &dyn Fn(Event),
    stop: &AtomicU8,
) -> Result<(), Error> {
    let store = Store::open(dir)?;
    store.clear_errors()?;
    store.sweep_files()?;
    loop {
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
        let result = sync_until(&store, remote, suffix, &on_change, stop);
        if skipped.get() {
            send(Event::Changed);
        }
        let mut pause = interval;
        let mut not_before = Instant::now();
        let online = match result {
            Ok(()) => true,
            Err(SyncError::Offline) => false,
            Err(SyncError::RetryAfter(wait)) => {
                not_before += wait;
                pause = wait;
                true
            }
            Err(SyncError::SessionExpired) => {
                send(Event::SessionExpired);
                return Ok(());
            }
            Err(SyncError::Store(e)) => {
                send(Event::Failed(e.to_string()));
                true
            }
        };
        send(Event::Status { online, pending: store.pending()? });

        let mut wake = Instant::now() + pause;
        loop {
            match inbox.recv_timeout(wake.saturating_duration_since(Instant::now())) {
                // Первая правка назначает время, следующие его не отодвигают.
                Ok(Command::Kick) => wake = wake.min((Instant::now() + delay).max(not_before)),
                Ok(Command::Stop) | Err(RecvTimeoutError::Disconnected) => return Ok(()),
                Err(RecvTimeoutError::Timeout) => break,
            }
        }
    }
}
