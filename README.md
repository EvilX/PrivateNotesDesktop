# Private Notes для GNOME

Настольный клиент для [private-notes-server](https://github.com/EvilX/private-notes-server) на GTK 4 и Rust.

- Проекты во вкладках, дерево категорий, список заметок и редактор с форматированием.
- Работает без сети: заметки лежат в локальной базе SQLite, правки отправляются, когда сервер снова доступен.
- Если заметку изменили в двух местах, сохраняются обе версии: ваша попадает в копию с пометкой «(конфликт)».
- На сервере хранится Markdown. То, что редактор не умеет показать (например, таблицы), остаётся в тексте без изменений.
- Картинки вставляются кнопкой или из буфера обмена.

## Установка

Нужны Rust 1.95 или новее, GTK 4.14+ и libadwaita 1.5+. В Fedora:

```sh
sudo dnf install cargo gcc gtk4-devel libadwaita-devel
./scripts/install.sh            # в ~/.local
./scripts/install.sh --remove   # удалить, заметки останутся
```

Запуск без установки: `cargo run --release -p private-notes`.

Язык интерфейса берётся из системы: русский или английский. Включить русский для одного запуска: `LANGUAGE=ru private-notes`.

## Где лежат данные

- Заметки и картинки: `~/.local/share/private-notes`. Они не зашифрованы, доступ есть только у вашего пользователя.
- Сессия: в системном хранилище ключей. Пароль не сохраняется.

При выходе из аккаунта заметки с компьютера удаляются, на сервере они остаются.

## Разработка

```sh
cargo test -p private-notes-core
xvfb-run -a cargo test -p private-notes
./scripts/live-test.sh ../private-notes-server   # с настоящим сервером в Docker
```

`crates/core` — база, синхронизация и Markdown, без GTK. `crates/app` — интерфейс.

В `.cargo/config.toml` указан системный `/usr/bin/pkg-config`, потому что версия из Homebrew не находит GTK. Если у вас он в другом месте, задайте переменную `PKG_CONFIG`.
