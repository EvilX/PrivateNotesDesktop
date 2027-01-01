# Private Notes для GNOME

Настольный клиент для [Private Notes](https://github.com/EvilX/PrivateNotes) на GTK 4 и Rust.

- Проекты во вкладках, дерево категорий, список заметок и редактор с форматированием.
- Поиск по всем заметкам (Ctrl+F), в том числе без сети.
- Заметки переносятся в другую категорию мышью, в другой проект — из меню карточки, закрепляются и сортируются по дате или названию.
- Порядок проектов и категорий меняется перетаскиванием или из контекстного меню.
- Системная, светлая или тёмная тема и масштаб заметки в меню (Ctrl++, Ctrl+−, Ctrl+0).
- Горячие клавиши: новая заметка (Ctrl+N), обновление (Ctrl+R), проекты по порядку вкладок (Alt+1…Alt+9). Меняются в настройках, на странице «Клавиши».
- 11 цветовых палитр в настройках, каждая для светлой и тёмной темы.
- Работает без сети: заметки лежат в локальной базе SQLite, правки отправляются, когда сервер снова доступен.
- Если заметку изменили в двух местах, сохраняются обе версии: ваша попадает в копию с пометкой «(конфликт)».
- На сервере хранится Markdown. То, что редактор не умеет показать (например, таблицы), остаётся в тексте без изменений.
- Размер картинки меняют в её контекстном меню; в Markdown это `![План|300](адрес)`, как в Obsidian.
- Картинки вставляются из буфера обмена, любые файлы — кнопкой в место курсора. Вложения открываются, сохраняются и переносятся в другую заметку на панели справа от текста (нужна сеть).
- Удалённые заметки и файлы лежат в корзине, пока их не восстановят или не сотрут (нужна сеть и сервер с корзиной).
- Вместо оформленного текста можно править исходник в Markdown: кнопка «M↓» на панели редактора.
- Публичные ссылки на заметку, с паролем или без (нужна сеть).
- Вход с кодом 2FA. В окне «Аккаунт»: включение 2FA по QR-коду, резервные коды, занятое место, список сессий, смена пароля, публичные ссылки всех заметок.
- Время показывается как в системе; 12 или 24 часа можно выбрать в настройках.

## Установка

Fedora 45:

```sh
sudo dnf config-manager addrepo --from-repofile=https://evilx.github.io/PrivateNotesDesktop/private-notes.repo
sudo dnf install private-notes
```

Ubuntu 26.04:

```sh
sudo install -d /etc/apt/keyrings
curl -fsSL https://evilx.github.io/PrivateNotesDesktop/key.gpg | sudo tee /etc/apt/keyrings/private-notes.gpg > /dev/null
echo "deb [signed-by=/etc/apt/keyrings/private-notes.gpg] https://evilx.github.io/PrivateNotesDesktop/deb $(. /etc/os-release && echo $VERSION_CODENAME) main" \
  | sudo tee /etc/apt/sources.list.d/private-notes.list
sudo apt update && sudo apt install private-notes
```

### Из исходников

Нужны Rust 1.95 или новее, GTK 4.14+ и libadwaita 1.5+. В Fedora:

```sh
sudo dnf install cargo gcc gtk4-devel libadwaita-devel
./scripts/install.sh            # в ~/.local
./scripts/install.sh --remove   # удалить, заметки останутся
```

Пакеты собираются на той системе, для которой нужны:

```sh
./packaging/build-rpm.sh   # RPM в target/rpmbuild/RPMS
./packaging/build-deb.sh   # deb в target/deb
```

Для RPM нужны ещё `rpm-build desktop-file-utils appstream`, для deb — `build-essential pkg-config dpkg-dev libglib2.0-dev-bin desktop-file-utils appstream`.

Запуск без установки: `cargo run --release -p private-notes`.

Интерфейс на английском. Русский включается в меню ≡ → Settings → Language, в окне входа — кнопкой с шестерёнкой.

## Где лежат данные

- Заметки и картинки: `~/.local/share/private-notes`. Они не зашифрованы, доступ есть только у вашего пользователя.
- Сессия: в системном хранилище ключей. Пароль не сохраняется.

При выходе из аккаунта заметки с компьютера удаляются, на сервере они остаются.

## Разработка

```sh
cargo test -p private-notes-core
GTK_IM_MODULE=gtk-im-context-simple GDK_BACKEND=x11 xvfb-run -a -s '-screen 0 1280x1024x24' cargo test -p private-notes
./scripts/live-test.sh ../private-notes   # с настоящим сервером в Docker
```

`crates/core` — база, синхронизация и Markdown, без GTK. `crates/app` — интерфейс.

### Выпуск

Новая версия пишется в `Cargo.toml`, `packaging/private-notes.spec` (вместе с `%changelog`) и `data/io.github.evilx.PrivateNotes.metainfo.xml`. Метка `v*` собирает пакеты для Fedora 45 и Ubuntu 26.04, прикладывает их к выпуску GitHub и обновляет репозитории dnf и apt в ветке `gh-pages`. Для подписи нужен секрет `GPG_PRIVATE_KEY` — закрытый ключ без пароля.

В `.cargo/config.toml` указан системный `/usr/bin/pkg-config`, потому что версия из Homebrew не находит GTK. Если у вас он в другом месте, задайте переменную `PKG_CONFIG`.

## Лицензия

Copyright 2027 Leonid Nasedkin. [Apache 2.0](LICENSE).
