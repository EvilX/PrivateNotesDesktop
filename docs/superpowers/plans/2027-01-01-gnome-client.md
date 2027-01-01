# GNOME Client Implementation Plan

> **For agentic workers:** REQUIRED SUB-SKILL: Use superpowers:subagent-driven-development or superpowers:executing-plans to implement this plan task-by-task. Steps use checkbox (`- [ ]`) syntax for tracking.

**Goal:** Родной клиент GNOME для private-notes-server с rich-редактором и полноценной работой офлайн.

**Architecture:** Workspace из двух крейтов. `core` не знает о GTK: SQLite, HTTP, синхронизация, модель markdown. `app` — интерфейс: читает и пишет только через `core::Store`; поток синхронизации со своим соединением SQLite сообщает об изменениях через канал.

**Tech Stack:** Rust 2024, gtk4 0.11, libadwaita 0.9, rusqlite 0.44 (`bundled`), ureq 3, pulldown-cmark 0.13, oo7 0.7, serde, uuid, async-channel; в тестах tiny_http, tempfile, proptest.

**Spec:** docs/superpowers/specs/2027-01-01-gnome-client-design.md

## Global Constraints

- Сервер не меняем. Контракт: `docs/api.md` в репозитории EvilX/private-notes-server. Префикс `/api/v1`, без завершающего `/`.
- App ID `io.github.evilx.PrivateNotes`, бинарник `private-notes`. Данные: `$XDG_DATA_HOME/private-notes/` с правами 0700, база `notes.db` 0600, картинки в `files/`.
- Пароль не сохраняется и не попадает в логи; токены только в Secret Service.
- Открытие заметки ничего не пишет. Незатронутые блоки сохраняются байт в байт.
- Лимиты: текст 1 000 000 символов, заголовок 500, имя 200, категории до 3 уровней, страница до 200.
- Сеть никогда не вызывается из потока GTK.
- Все тексты интерфейса на русском и английском, через `i18n`.
- Перед каждым коммитом: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test`.
- Контейнеры, тома и образы `private-notes-*` и `private-notes-dev-*` принадлежат владельцу: не останавливать и не пересобирать.
- Для сборки `app` нужны `gtk4-devel libadwaita-devel`. Если их нет в системе, собирать в контейнере podman на `fedora:45`.

## Review Focus

1. Портал Wi-Fi отвечает HTML со статусом 200: это offline, локальные заметки не удаляются (Task 4, 5).
2. Открытая заметка изменилась на сервере: без своих правок редактор обновляется, с правками набранное не затирается (Task 9).
3. В тексте набраны `*`, `_`, `#`, `1.`, `[`: после повторного открытия текст тот же, а не форматирование (Task 2).
4. Адрес сервера введён без схемы, с `/` на конце или с `/config/`: вход работает (Task 4).
5. Текст длиннее 1 000 000 символов: остаётся локально, ошибка видна, остальные заметки синхронизируются (Task 5).

## File Structure

```
Cargo.toml                      workspace
crates/core/src/lib.rs
crates/core/src/markdown.rs     Block, parse, render, reconcile
crates/core/src/history.rs      отмена и повтор
crates/core/src/store.rs        схема и операции SQLite
crates/core/src/remote.rs       типы API, trait Remote, RemoteError
crates/core/src/http.rs         HttpRemote: ureq, обновление токенов
crates/core/src/sync.rs         один цикл: push, pull, конфликты
crates/core/src/worker.rs       поток, расписание, события
crates/core/tests/common/mod.rs FakeRemote
crates/app/src/main.rs          запуск, выбор окна
crates/app/src/i18n.rs          язык и тексты
crates/app/src/secrets.rs       токены в Secret Service
crates/app/src/login.rs         окно входа
crates/app/src/window.rs        главное окно, вкладки, статус
crates/app/src/categories.rs    дерево категорий
crates/app/src/notes.rs         список заметок
crates/app/src/dialogs.rs       имя, подтверждение, перенос
crates/app/src/editor/mod.rs    виджет, панель, автосохранение
crates/app/src/editor/buffer.rs Block <-> GtkTextBuffer
data/                           .desktop, иконка, metainfo
README.md
```

---

### Task 1: Локальная база

**Files:** Create `Cargo.toml`, `crates/core/{Cargo.toml,src/lib.rs,src/store.rs}`; тесты в `crates/core/tests/store.rs`.

**Interfaces — Produces:**

```rust
pub type Id = uuid::Uuid;                       // всегда локальный
pub struct Project  { pub id: Id, pub name: String, pub color: String, pub icon: String, pub description: String }
pub struct Category { pub id: Id, pub project: Id, pub parent: Option<Id>, pub name: String, pub color: String, pub icon: String }
pub struct NoteInfo { pub id: Id, pub project: Id, pub category: Option<Id>, pub title: String, pub updated_at: String, pub unsent: bool, pub error: Option<String> }
pub struct Note     { pub info: NoteInfo, pub text: String }
pub struct Attachment { pub id: Id, pub note: Id, pub filename: String, pub content_type: String, pub path: PathBuf }
pub enum NoteFilter { All, Uncategorized, Category(Id) }   // Category не включает вложенные
pub struct Pending { pub count: u32, pub errors: u32 }

impl Store {
  pub fn open(dir: &Path) -> Result<Store>;
  pub fn projects(&self) -> Result<Vec<Project>>;          // по имени
  pub fn create_project(&self, name: &str) -> Result<Id>;
  pub fn rename_project(&self, id: Id, name: &str) -> Result<()>;
  pub fn delete_project(&self, id: Id) -> Result<()>;      // вместе с содержимым
  pub fn categories(&self, project: Id) -> Result<Vec<Category>>;
  pub fn create_category(&self, project: Id, parent: Option<Id>, name: &str) -> Result<Id>;  // Error::TooDeep
  pub fn rename_category(&self, id: Id, name: &str) -> Result<()>;
  pub fn delete_category(&self, id: Id) -> Result<()>;
  pub fn notes(&self, project: Id, filter: NoteFilter) -> Result<Vec<NoteInfo>>; // sort, затем updated_at по убыванию
  pub fn note(&self, id: Id) -> Result<Option<Note>>;
  pub fn create_note(&self, project: Id, category: Option<Id>) -> Result<Id>;
  pub fn save_note(&self, id: Id, title: &str, text: &str) -> Result<()>;        // без изменений не помечает
  pub fn move_note(&self, id: Id, category: Option<Id>) -> Result<()>;
  pub fn delete_note(&self, id: Id) -> Result<()>;
  pub fn add_image(&self, note: Id, filename: &str, bytes: &[u8]) -> Result<Id>;
  pub fn attachment(&self, id: Id) -> Result<Option<Attachment>>;  // по локальному или серверному id
  pub fn pending(&self) -> Result<Pending>;
  pub fn meta(&self, key: &str) -> Result<Option<String>>;
  pub fn set_meta(&self, key: &str, value: Option<&str>) -> Result<()>;
  pub fn wipe(&self) -> Result<()>;                        // данные, meta и files/
}
```

**Решения:**
- Таблицы `project`, `category`, `note`, `attachment`, `meta`. У первых трёх: `id`, `server_id UNIQUE NULL`, `dirty`, `rev`, `deleted`, `error`. У заметки ещё `version`, `base_title`, `base_text`, `base_category` (последнее состояние сервера).
- Каждая правка увеличивает `rev` и ставит `dirty`. Удаление всегда оставляет строку с `deleted=1`, даже без `server_id`: окончательно её убирает только поток синхронизации, поэтому удаление во время создания на сервере не теряется.
- WAL, `foreign_keys=ON`, `busy_timeout=5000`, версия схемы в `PRAGMA user_version`. База новее приложения — `Error::NewerSchema`, файл не трогаем.

- [ ] **Step 1: Тесты** в `store.rs`:
  - `reopen_keeps_note`: создать, сохранить, открыть базу заново, текст тот же.
  - `save_without_changes_is_not_pending`: `save_note` с прежними значениями не меняет `pending().count`.
  - `fourth_level_category_is_rejected`: `Err(Error::TooDeep)`.
  - `delete_category_hides_nested_notes`: заметки вложенных категорий исчезли из `NoteFilter::All`.
  - `note_filters`: три фильтра дают разные наборы, `Category` без вложенных.
  - `files_are_private`: права каталога 0700, базы 0600.
  - `newer_schema_is_refused`; `wipe_removes_everything`: пусто, в `files/` нет файлов.
- [ ] **Step 2:** `cargo test -p private-notes-core` — не компилируется, `Store` не определён.
- [ ] **Step 3:** Реализовать `store.rs`.
- [ ] **Step 4:** `cargo test -p private-notes-core` — PASS.
- [ ] **Step 5:** Commit `feat: local store`.

### Task 2: Модель markdown

**Files:** Create `crates/core/src/markdown.rs`, `crates/core/src/history.rs`; тесты `crates/core/tests/markdown.rs`.

**Interfaces — Produces:**

```rust
pub struct Style { pub bold: bool, pub italic: bool, pub strike: bool, pub code: bool, pub link: Option<String> }
pub enum Span { Text { text: String, style: Style }, Image { alt: String, target: String } }
pub enum Kind {
  Paragraph, Heading(u8), Quote, Code { lang: String },
  Item { level: u8, number: Option<u64>, checked: Option<bool> },
  Raw,                                  // исходный markdown одним Text без стиля
}
pub struct Block { pub kind: Kind, pub spans: Vec<Span>, pub source: Option<String> }  // PartialEq без source
pub fn parse(text: &str) -> Vec<Block>;
pub fn render(blocks: &[Block]) -> String;                 // source, если есть, иначе новый markdown
pub fn reconcile(original: &[Block], edited: Vec<Block>) -> Vec<Block>;  // вернуть source неизменённым блокам
pub fn replace_target(text: &str, from: &str, to: &str) -> String;       // только адреса картинок

pub struct History<T> { .. }            // new(limit), push(T), undo(current: T) -> Option<T>, redo(current: T) -> Option<T>
```

**Решения:**
- `parse` режет текст на куски по границам строк: склейка всех `source` равна исходному тексту, пустые строки относятся к предыдущему блоку. Непробельный остаток между блоками (например, определения ссылок) — `Raw`.
- Блок становится `Raw` целиком, если в нём есть то, чего модель не выражает: таблица, HTML, сноска, ссылка по метке или с title, линия, пункт с несколькими абзацами, вложенные в цитату списки.
- Мягкий перенос — пробел, жёсткий — `U+2028`.
- `reconcile`: общий префикс и суффикс, середина через LCS по равенству блоков.
- `render` между кусками добавляет недостающие переводы строк: пустая строка между блоками, один перевод между соседними пунктами. Пустые абзацы пропускаются. Спецсимволы экранируются.

- [ ] **Step 1: Тесты:**
  - `untouched_is_identical`: для набора (CRLF, таблица, HTML, сноска, `* ` и `- ` списки, setext-заголовок, без перевода в конце, пустая строка) `render(&parse(s)) == s`.
  - `property_roundtrip`: proptest на произвольных строках, то же равенство.
  - `edit_changes_only_its_block`: в `"Title\n===\n\n* a\n* b\n\n|x|\n|-|\n"` изменить `a` на `c`; setext-заголовок, `* b` и таблица в результате дословно прежние.
  - `typed_specials_stay_text`: абзацы `*a*`, `_b_`, `# c`, `1. d`, `- e`, `[f](g)`, `<h>`, `` `i` ``, `&amp;`, `> j` без `source`: `parse(render(x)) == x`.
  - `property_model_roundtrip`: proptest на блоках с непустым текстом и стилями; `parse(render(x)) == x`.
  - `styles`: вложенные жирный и курсив, зачёркнутый, код с обратной кавычкой внутри, ссылка, картинка, чекбоксы, вложенный список с номерами.
  - `replace_target_skips_code`: адрес внутри блока кода не меняется.
  - `history_undo_redo`: новый `push` после `undo` очищает повтор; старше `limit` отбрасывается.
- [ ] **Step 2:** `cargo test -p private-notes-core --test markdown` — FAIL.
- [ ] **Step 3:** Реализовать. Если proptest находит сочетание стилей, невыразимое в CommonMark (пробел на краю жирного), `render` выносит пробелы за маркеры, а генератор сравнивает нормализованную форму.
- [ ] **Step 4:** Та же команда — PASS.
- [ ] **Step 5:** Commit `feat: lossless markdown model`.

### Task 3: Контракт сервера и поддельный сервер

**Files:** Create `crates/core/src/remote.rs`, `crates/core/tests/common/mod.rs`, `crates/core/tests/fake.rs`.

**Interfaces — Produces:**

```rust
pub type ServerId = uuid::Uuid;
pub struct RProject { pub id: ServerId, pub name: String, pub color: String, pub icon: String, pub description: String }
pub struct RCategory { pub id: ServerId, pub project: ServerId, pub parent: Option<ServerId>, pub name: String, pub color: String, pub icon: String }
pub struct RNoteInfo { pub id: ServerId, pub project: ServerId, pub category: Option<ServerId>, pub title: String, pub sort: i64, pub version: u32, pub updated_at: String }
pub struct RAttachment { pub id: ServerId, pub filename: String, pub content_type: String, pub size: u64, pub is_image: bool, pub url: String }
pub struct RNote { pub info: RNoteInfo, pub text: String, pub attachments: Vec<RAttachment> }
pub struct NoteFields { pub project: ServerId, pub category: Option<ServerId>, pub title: String, pub text: String }
pub enum RemoteError { Offline, RetryAfter(Duration), SessionExpired, NotFound, VersionConflict, Rejected { code: String, detail: String } }

pub trait Remote {
  fn projects(&self) -> Result<Vec<RProject>, RemoteError>;
  fn create_project(&self, p: &Project) -> Result<RProject, RemoteError>;
  fn update_project(&self, id: ServerId, p: &Project) -> Result<(), RemoteError>;
  fn delete_project(&self, id: ServerId) -> Result<(), RemoteError>;             // cascade=true
  fn project_exists(&self, id: ServerId) -> Result<bool, RemoteError>;
  fn categories(&self, project: ServerId) -> Result<Vec<RCategory>, RemoteError>; // дерево развёрнуто, родители раньше
  fn create_category(&self, project: ServerId, parent: Option<ServerId>, c: &Category) -> Result<RCategory, RemoteError>;
  fn update_category(&self, id: ServerId, parent: Option<ServerId>, c: &Category) -> Result<(), RemoteError>;
  fn delete_category(&self, id: ServerId) -> Result<(), RemoteError>;            // cascade=true
  fn notes(&self) -> Result<Vec<RNoteInfo>, RemoteError>;
  fn note(&self, id: ServerId) -> Result<RNote, RemoteError>;
  fn create_note(&self, f: &NoteFields) -> Result<RNote, RemoteError>;
  fn update_note(&self, id: ServerId, version: u32, f: &NoteFields) -> Result<RNote, RemoteError>;
  fn delete_note(&self, id: ServerId) -> Result<(), RemoteError>;
  fn upload(&self, note: ServerId, filename: &str, bytes: &[u8]) -> Result<RAttachment, RemoteError>;
  fn download(&self, url: &str) -> Result<Vec<u8>, RemoteError>;
}
```

`FakeRemote` хранит данные в памяти, соблюдает версии, глубину и каскад; `fail_next(method, RemoteError)` и `on_next(method, FnOnce)` дают сбой или правку посреди запроса; `calls()` — журнал вызовов.

- [ ] **Step 1: Тесты поддельного сервера:** `stale_version_conflicts`, `cascade_removes_notes`, `move_to_other_project_clears_category`.
- [ ] **Step 2:** `cargo test -p private-notes-core --test fake` — FAIL.
- [ ] **Step 3:** Реализовать типы, trait и `FakeRemote`.
- [ ] **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat: server contract`.

### Task 4: HTTP-клиент

**Files:** Create `crates/core/src/http.rs`; тесты `crates/core/tests/http.rs` на `tiny_http`.

**Interfaces — Consumes:** `Remote`, `RemoteError`. **Produces:**

```rust
pub struct Tokens { pub access: String, pub refresh: String }       // Debug скрывает значения
pub trait TokenStore: Send + Sync { fn load(&self) -> Option<Tokens>; fn save(&self, t: &Tokens); fn clear(&self); }
pub struct Session { pub user_id: Uuid, pub email: String, pub tokens: Tokens }
pub enum LoginError { BadAddress, NotAServer, Offline, Rejected { code: String, detail: String } }
pub fn server_urls(input: &str) -> Result<Vec<String>, LoginError>; // адреса для проверки по порядку
pub fn is_insecure(url: &str) -> bool;                              // http и не loopback, частный адрес или .local
pub fn login(input: &str, email: &str, password: &str, lang: &str) -> Result<(String, Session), LoginError>;
impl HttpRemote { pub fn new(base: String, tokens: Arc<dyn TokenStore>, lang: String) -> Self; pub fn logout(&self); }
impl Remote for HttpRemote { .. }
```

**Решения:**
- Отбрасываются пробелы, `/` в конце и хвосты `/config…`, `/api…`. Без схемы сначала `https://`, затем `http://`. Переход на `http` для нелокального адреса `login` не делает сам: пользователь вводит `http://` явно. Сервер опознаётся по `setup_complete` в `GET /status`.
- Таймауты: соединение 10 с, запрос 60 с. Перенаправления не переносят `Authorization` на другой хост.
- 401 `token_not_valid`: одно обновление под мьютексом, `save` до повтора запроса, один повтор. Отказ обновления с 401 — `SessionExpired`; сбой сети при обновлении — `Offline`, токены остаются.
- Ответ 2xx не JSON или без ожидаемых полей — `Offline`. 5xx — `Offline`; 429 — `RetryAfter`, без заголовка 60 с.
- Списки: `page_size=200`, заметки с `ordering=created_at`; число уникальных id должно равняться `count`, иначе список читается заново, после трёх попыток `Offline`.

- [ ] **Step 1: Тесты:**
  - `address_variants`: `notes.example.com` → `[https…, ]` без `http`; `localhost:8000` → `https`, затем `http`; `https://a.b/`, `https://a.b/config/` → `https://a.b`; `ftp://x` и пустая строка → `BadAddress`.
  - `insecure_detection`: `http://notes.example.com` — да; `http://192.168.1.5:8000`, `http://localhost`, `https://…` — нет.
  - `captive_portal_is_offline`: 200 с `text/html` → `Offline`.
  - `refresh_saves_before_retry`: порядок — `save` новой пары, затем повтор с новым access.
  - `parallel_requests_refresh_once`: два потока, один запрос к `/auth/refresh`.
  - `refresh_rejected_is_expired`, `refresh_network_failure_keeps_tokens`.
  - `short_page_is_not_a_full_list`: `count` 3, пришло 2 → `Offline`.
  - `errors_map`: 404, 409 `version_conflict`, 400 с `fields`, 429 с `Retry-After: 7`, 503.
  - `debug_hides_tokens`.
- [ ] **Step 2:** `cargo test -p private-notes-core --test http` — FAIL.
- [ ] **Step 3:** Реализовать `http.rs`.
- [ ] **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat: HTTP client with token refresh`.

### Task 5: Синхронизация

**Files:** Create `crates/core/src/sync.rs`; Modify `store.rs` (методы `pub(crate)` для очереди и применения); тесты `crates/core/tests/sync.rs`.

**Interfaces — Consumes:** `Store`, `Remote`, `markdown::replace_target`. **Produces:**

```rust
pub struct Outcome { pub changed: bool }        // интерфейсу пора перечитать данные
pub fn sync_once(store: &Store, remote: &dyn Remote, conflict_suffix: &str) -> Result<Outcome, SyncError>;
pub enum SyncError { Offline, RetryAfter(Duration), SessionExpired, Store(store::Error) }
```

**Решения:**
- Push: проекты, категории от корня, заметки, удаления; затем pull. `Rejected` пишется в `error` объекта, остальные продолжаются. Такой объект повторяется только после новой правки или нового запуска.
- После ответа в одной транзакции: `server_id`, `version`, `base_*`; `dirty` снимается, только если `rev` не изменился с начала отправки.
- Картинки загружаются после того, как у заметки есть `server_id`: новая заметка создаётся, картинки загружаются, адреса в локальном тексте меняются, текст отправляется. Правка во время загрузки не затирается: замена делается по текущему тексту в транзакции.
- Конфликт версии: `GET` заметки и сравнение с `base_*`. Текст и заголовок здесь не менялись — принять серверные и отправить перенос с новой версией. Содержимое совпало — принять. Иначе серверная версия в исходную строку, своя в новую заметку с заголовком `<title> (конфликт)`, обрезанным до 500 символов; картинки копии загружаются заново из локальных файлов.
- Удаление заметки: сначала `GET`. Версия новее известной — снять `deleted` и принять серверную. 404 — убрать строку. Если проект или категория тоже помечены удалёнными, отправляется только удаление верхнего объекта.
- Pull: отсутствие объекта в списке подтверждается запросом с ответом 404. Неизменённый убирается. Изменённая заметка теряет `server_id` и создаётся заново, вместе с исчезнувшими проектом и категориями.
- Текст заметки загружается, когда версия новее локальной. Картинки — если файла ещё нет; сбой одной картинки не прерывает цикл.

- [ ] **Step 1: Тесты:**
  - `offline_work_reaches_server`: проект, дерево из трёх уровней и заметка созданы локально, затем появились на сервере со связями; `pending().count == 0`.
  - `second_sync_sends_nothing`: в `calls()` нет изменяющих вызовов.
  - `edit_during_push_survives`: правка через `on_next("update_note")`; текст локально новый, `dirty` остался, следующий цикл его отправил.
  - `delete_during_create_reaches_server`: заметки нет ни там, ни здесь.
  - По тесту на строку таблицы конфликтов: `conflict_keeps_both`, `same_content_no_copy`, `move_and_remote_text_merge`, `edited_here_deleted_there_recreated` (и с удалённым проектом), `deleted_here_edited_there_returns`.
  - `interrupted_list_deletes_nothing`: `Offline` посреди pull, все заметки на месте.
  - `missing_from_list_but_exists_is_kept`.
  - `oversized_note_does_not_block_others`: `Rejected` для заметки в 1 000 001 символ, вторая отправлена, `pending().errors == 1`, текст цел.
  - `offline_image_is_uploaded`: на сервере текст с `attachment:<server id>`, локальный файл открывается по новому id.
  - `conflict_copy_keeps_images`.
- [ ] **Step 2:** `cargo test -p private-notes-core --test sync` — FAIL.
- [ ] **Step 3:** Реализовать `sync.rs`.
- [ ] **Step 4:** PASS.
- [ ] **Step 5:** Commit `feat: offline sync`.

### Task 6: Поток синхронизации

**Files:** Create `crates/core/src/worker.rs`; тесты `crates/core/tests/worker.rs`.

**Interfaces — Consumes:** `sync_once`. **Produces:**

```rust
pub enum Event { Status { online: bool, pending: Pending }, Changed, SessionExpired, Failed(String) }
impl Worker {
  pub fn spawn(dir: PathBuf, remote: Box<dyn Remote + Send>, suffix: String, interval: Duration) -> (Worker, async_channel::Receiver<Event>);
  pub fn kick(&self);                 // после правки или появления сети
  pub fn stop(self);                  // ждёт конца текущего запроса не дольше 5 с
}
```

**Решения:** цикл при запуске, затем раз в 60 с. `kick` ждёт 2 с, объединяя правки, но не отменяет `RetryAfter`. После `SessionExpired` поток останавливается.

- [ ] **Step 1: Тесты:** `kicks_are_coalesced` (10 вызовов, не больше 2 циклов), `goes_offline_and_back`, `retry_after_is_respected`, `expired_session_stops`, `stop_returns`.
- [ ] **Step 2:** `cargo test -p private-notes-core --test worker` — FAIL.
- [ ] **Step 3:** Реализовать. **Step 4:** PASS. **Step 5:** Commit `feat: sync worker`.

### Task 7: Приложение и вход

**Files:** Create `crates/app/{Cargo.toml,src/main.rs,src/i18n.rs,src/secrets.rs,src/login.rs}`.

**Interfaces — Produces:**

```rust
pub fn i18n::lang() -> &'static str;             // "ru", если язык системы русский, иначе "en"
macro_rules! tr { ($en:literal, $ru:literal) => { .. } }
impl TokenStore for secrets::Keyring             // атрибуты: app id, адрес, email; без Secret Service токены только в памяти
pub fn login::show(app: &adw::Application, expired: Option<(String, String)>, done: impl Fn() + 'static);
```

**Решения:** meta `server`, `email`, `user_id`. Есть `user_id` — сразу главное окно, даже без токенов. При повторном входе адрес и email заполнены и неизменяемы; другой `user_id` в ответе отклоняется. Если keyring недоступен, одно уведомление, что вход не запомнится.

- [ ] **Step 1: Тесты** `i18n` (`ru_RU.UTF-8` → ru, `de_DE`, `C` → en) и `login_message(&LoginError) -> String` (у `Rejected` показан `detail`, у остальных свой текст). FAIL, реализация, PASS.
- [ ] **Step 2:** Окно: адрес, email, пароль, «Войти»; Enter отправляет форму; во время запроса поля неактивны и крутится индикатор; предупреждение при `is_insecure`.
- [ ] **Step 3: Проверка:** запуск с временным `XDG_DATA_HOME`; неверный адрес и неверный пароль дают разные сообщения, снимки экрана просмотрены.
- [ ] **Step 4:** Commit `feat: login window`.

### Task 8: Главное окно

**Files:** Create `crates/app/src/{window,categories,notes,dialogs}.rs`.

**Interfaces — Consumes:** `Store`, `Worker`, `Event`. **Produces:** `window::Window::new(app, store: Rc<Store>, worker: Worker, events)`, `Window::reload()` сохраняет выбранные проект, категорию и заметку.

**Решения:**
- Вкладки — связанные `ToggleButton` в прокручиваемой полосе заголовка, «+» сразу справа. Переименование и удаление в контекстном меню, оно же по Shift+F10.
- Две вложенные `GtkPaned`; ширина, размер окна, проект и категория в meta.
- Дерево: «Все заметки», «Без категории», затем категории через `TreeListModel`. Меню: создать вложенную (на третьем уровне неактивно), переименовать, удалить.
- Список: заголовок или «Без названия», дата, отметка ошибки с подсказкой. Меню: «Переместить в…», «Удалить».
- Новая заметка в «Все заметки» и «Без категории» создаётся без категории.
- Пустые состояния: нет проектов, нет заметок, заметка не выбрана.
- Статус справа: `● Online` или `○ Offline`, перед ним «Не отправлено: N» и «Ошибок: M», если больше нуля.
- Меню ≡: «Синхронизировать», «О приложении», «Выйти».
- `SessionExpired`: баннер «Войдите снова», работа с локальными данными продолжается.

- [ ] **Step 1: Тесты** чистых функций: `status_text(online, pending)`, `restore_selection(old, &list)` (исчезнувший элемент → ближайший сосед). FAIL, реализация, PASS.
- [ ] **Step 2:** Реализовать окно и диалоги.
- [ ] **Step 3: Проверка без сети:** создать проект, три уровня категорий и заметку, переименовать, перенести, удалить; после перезапуска всё на месте; снимки просмотрены.
- [ ] **Step 4:** Commit `feat: main window`.

### Task 9: Rich-редактор

**Files:** Create `crates/app/src/editor/{mod,buffer}.rs`; Modify `window.rs`; тесты `crates/app/tests/editor.rs` (в Xvfb или headless-композиторе).

**Interfaces — Consumes:** `markdown::*`, `History`, `Store::{note, save_note, add_image, attachment}`. **Produces:**

```rust
pub fn buffer::load(buf: &gtk::TextBuffer, blocks: &[Block], image: &dyn Fn(&str) -> Option<gdk::Paintable>);
pub fn buffer::read(buf: &gtk::TextBuffer) -> Vec<Block>;    // source всегда None
impl Editor { pub fn open(&self, id: Option<Id>); pub fn flush(&self); pub fn refresh(&self); }
```

**Решения:**
- Блок — абзац буфера с тегом вида; `Code` и `Raw` могут занимать несколько строк. Маркеры списков и чекбоксы рисуются виджетами-якорями и в текст не входят. Картинка — paintable с тегом, хранящим `alt` и адрес; без файла видна заглушка с `alt`.
- Встроенная отмена GtkTextBuffer не знает о тегах и отключена: снимки `Vec<Block>` и курсора в `History`, подряд набранные символы — один шаг, лимит 200.
- Enter продолжает список, на пустом пункте завершает его; Tab и Shift+Tab меняют уровень; Backspace в начале снимает вид блока; Shift+Enter — `U+2028`.
- Клавиши: Ctrl+B, I, K (ссылка), Z, Shift+Z, N (новая заметка). Ctrl+щелчок открывает ссылку; только `http`, `https`, `mailto`.
- Вставка из буфера обмена: текст без стилей, изображение — как картинка PNG.
- Сохранение: через 1 с после ввода, при смене заметки, закрытии окна и выходе: `render(reconcile(original, read(buf)))`, затем `worker.kick()`.
- `refresh`: без несохранённых правок загрузить новое с сохранением курсора; с правками оставить набранное, сохранить, конфликт решит синхронизация.
- Заметка удалена при синхронизации, пока в ней есть несохранённый ввод: создать новую с этим текстом.
- Длина больше лимита: сохраняется локально, под редактором предупреждение.

- [ ] **Step 1: Тесты:**
  - `buffer_roundtrip`: для всех видов блоков и стилей `read(load(x)) == x`.
  - `open_does_not_write`: открыть и закрыть, `pending().count == 0`.
  - `typing_keeps_other_blocks`: слово в абзаце изменено, таблица и `* ` список в базе дословно прежние.
  - `bold_toggle_and_undo`: применить, отменить, повторить.
  - `enter_in_list`: новый пункт; на пустом — абзац.
  - `remote_update_refreshes_clean_note` и `remote_update_keeps_typed_text`.
  - `close_saves_immediately`: ввод и `flush` до истечения секунды.
- [ ] **Step 2:** `xvfb-run -a cargo test -p private-notes --test editor` — FAIL.
- [ ] **Step 3:** Реализовать `buffer.rs`, затем `mod.rs` с панелью кнопок.
- [ ] **Step 4:** PASS; снимок заметки со всеми видами блоков просмотрен в светлой и тёмной теме.
- [ ] **Step 5:** Commit `feat: rich editor`.

### Task 10: Проверка с настоящим сервером и установка

**Files:** Create `data/io.github.evilx.PrivateNotes.{desktop,metainfo.xml,svg}`, `crates/core/tests/live.rs`, `scripts/live-test.sh`, `scripts/install.sh`, `README.md`.

**Решения:** временный сервер: `docker compose -p pn-client-test up -d --no-build --wait` из отдельной копии репозитория сервера, свой `.env`, `HTTP_BIND=127.0.0.1`, порт 18080, образ `private-notes-server:0.1.0` уже собран. В конце `docker compose -p pn-client-test down -v`, только этот проект. `install.sh` ставит в `~/.local`.

- [ ] **Step 1:** `live.rs` с `#[ignore]`, адрес из `PN_TEST_URL`: регистрация, вход, два клиента с разными каталогами; создание, правка, картинка, конфликт с копией, удаление; данные обоих клиентов совпадают.
- [ ] **Step 2:** `scripts/live-test.sh` — PASS, после него `docker ps` показывает прежние контейнеры владельца.
- [ ] **Step 3:** В приложении с этим сервером: вход; остановить `web`, статус offline, правка и перезапуск приложения; запустить `web`, статус online, правка на сервере.
- [ ] **Step 4:** README: возможности, зависимости, сборка, установка, где лежат данные. `desktop-file-validate` и `appstreamcli validate --no-net` без ошибок.
- [ ] **Step 5:** Commit `feat: desktop files, live test and README`.
