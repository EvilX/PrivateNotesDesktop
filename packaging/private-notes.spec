# Сборка Rust без отладочных данных: пакет debuginfo был бы пустым.
%global debug_package %{nil}
%global app_id io.github.evilx.PrivateNotes

Name:           private-notes
Version:        1.3.0
Release:        1%{?dist}
Summary:        Notes on your own server, available offline
License:        Apache-2.0
URL:            https://github.com/EvilX/PrivateNotesDesktop
Source0:        %{name}-%{version}.tar.gz
# Зависимости Cargo (cargo vendor), чтобы собирать без сети.
Source1:        %{name}-%{version}-vendor.tar.xz

BuildRequires:  cargo
BuildRequires:  rust >= 1.95
BuildRequires:  gcc
BuildRequires:  glib2-devel
BuildRequires:  pkgconfig(gtk4) >= 4.14
BuildRequires:  pkgconfig(x11)
BuildRequires:  pkgconfig(libadwaita-1) >= 1.5
BuildRequires:  desktop-file-utils
BuildRequires:  appstream
Requires:       hicolor-icon-theme
Requires:       adwaita-icon-theme
# Хранилище ключей: без него вход придётся повторять при каждом запуске.
Recommends:     gnome-keyring

%description
A native GNOME client for a self-hosted private-notes-server. Notes are kept on
this computer, can be read and edited offline, and are synchronized when the
server is reachable.

%prep
%autosetup -n %{name}-%{version} -a 1
cat >> .cargo/config.toml <<'CFG'

[source.crates-io]
replace-with = "vendored-sources"

[source.vendored-sources]
directory = "vendor"
CFG

%build
cargo build --release --offline --locked -p private-notes

%install
packaging/install-files.sh %{buildroot}

%check
# Тестам окна нужен дисплей, их запускает CI.
cargo test --release --offline --locked -p private-notes-core

%files
%license LICENSE
%doc README.md
%{_bindir}/private-notes
%{_datadir}/applications/%{app_id}.desktop
%{_metainfodir}/%{app_id}.metainfo.xml
%{_datadir}/icons/hicolor/scalable/apps/%{app_id}.svg
%{_datadir}/icons/hicolor/symbolic/apps/%{app_id}-symbolic.svg

%changelog
* Sat Jan 02 2027 Leonid Nasedkin <leonidnasedkin@gmail.com> - 1.3.0-1
- Text, highlight and cell colors
- Links and files open from the line below the text
- Attachments can be renamed

* Sat Jan 02 2027 Leonid Nasedkin <leonidnasedkin@gmail.com> - 1.2.0-1
- Overview: the first tab with the account, note count, space used and the ten latest notes
- Long titles are wrapped in the note and take up to three lines in the list
- The window no longer starts small before it is maximized, and the column widths are kept

* Sat Jan 02 2027 Leonid Nasedkin <leonidnasedkin@gmail.com> - 1.1.0-1
- Tables: a panel in the editor inserts a table, edits its rows and columns and aligns them
- The window opens where it was closed, with the same size
- Create New Note in the app icon menu; private-notes --new-note

* Sat Jan 02 2027 Leonid Nasedkin <leonidnasedkin@gmail.com> - 1.0.0-1
- Quick notes: private-notes --quick opens a small window in a corner or the center
- Drag attachments into the text or onto another note
- Files are downloaded only when opened; the cache can be cleared in settings
- How often to check the server, and whether to sync at start
- Last sync time in the status bar, larger line height in the editor

* Sat Jan 02 2027 Leonid Nasedkin <leonidnasedkin@gmail.com> - 0.7.0-1
- Image sizes: small, medium, full width or any width in Markdown
- Move a category with its notes to another project (needs an updated server)
- Public links of all notes in the account (needs an updated server)
- Projects open where you left them, move dialogs remember the last place
- New icon

* Fri Jan 01 2027 Leonid Nasedkin <leonidnasedkin@gmail.com> - 0.5.0-1
- Trash for deleted notes and files (needs an updated server)
- Attachments panel: insert, save and move files between notes
- Used space in the account, headings 4 and 5, Markdown mode
- Configurable keyboard shortcuts, Alt+1…9 for projects

* Fri Jan 01 2027 Leonid Nasedkin <leonidnasedkin@gmail.com> - 0.2.0-1
- Two-factor login, sessions and password change
- Search, public links, files and moving notes between projects
- Project colors, a menu on note cards, 12- and 24-hour time

* Fri Jan 01 2027 Leonid Nasedkin <leonidnasedkin@gmail.com> - 0.1.0-1
- First release
