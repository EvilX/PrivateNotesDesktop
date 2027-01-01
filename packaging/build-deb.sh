#!/usr/bin/env bash
# Собирает deb для той Ubuntu, где запущен. Результат: target/deb. Зависимости от
# библиотек находит dpkg-shlibdeps.
# Нужны: cargo 1.95+, build-essential, pkg-config, libgtk-4-dev,
# libadwaita-1-dev, libglib2.0-dev-bin, dpkg-dev, desktop-file-utils, appstream.
set -euo pipefail
cd "$(dirname "$0")/.."

NAME=private-notes
VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
# Выпуск Ubuntu входит в версию, чтобы обновление системы заменило пакет собранным
# для нового выпуска. В подоболочке: у os-release есть своя переменная NAME.
DISTRO=$(. /etc/os-release && echo "$ID$VERSION_ID")
DEB_VERSION="$VERSION-1~$DISTRO"
ARCH=$(dpkg --print-architecture)
OUT=$PWD/target/deb
ROOT=$OUT/root

# Пакеты прежних версий не нужны.
rm -rf "$ROOT" "$OUT"/*.deb
mkdir -p "$ROOT/DEBIAN"

cargo build --release --locked -p private-notes
# Тестам окна нужен дисплей, их запускает CI.
cargo test --release --locked -p private-notes-core

packaging/install-files.sh "$ROOT"
DOC=$ROOT/usr/share/doc/$NAME
install -Dm0644 -t "$DOC" README.md
printf 'Copyright 2027 EvilX. All rights reserved.\n%s\n' \
    "https://github.com/EvilX/PrivateNotesDesktop" > "$DOC/copyright"
chmod 0644 "$DOC/copyright"

# dpkg-shlibdeps требует debian/control в текущем каталоге.
SHLIBS_TMP=$(mktemp -d)
trap 'rm -rf "$SHLIBS_TMP"' EXIT
mkdir -p "$SHLIBS_TMP/debian"
printf 'Source: %s\n\nPackage: %s\nArchitecture: any\n' "$NAME" "$NAME" > "$SHLIBS_TMP/debian/control"
DEPENDS=$(cd "$SHLIBS_TMP" && dpkg-shlibdeps -O "$ROOT/usr/bin/private-notes" \
    | sed -n 's/^shlibs:Depends=//p')

SIZE=$(du -sk --exclude=DEBIAN "$ROOT" | cut -f1)
cat > "$ROOT/DEBIAN/control" <<END
Package: $NAME
Version: $DEB_VERSION
Architecture: $ARCH
Maintainer: EvilX <EvilX@users.noreply.github.com>
Installed-Size: $SIZE
Depends: $DEPENDS, hicolor-icon-theme, adwaita-icon-theme
Recommends: gnome-keyring
Section: gnome
Priority: optional
Homepage: https://github.com/EvilX/PrivateNotesDesktop
Description: Notes on your own server, available offline
 A native GNOME client for a self-hosted private-notes-server. Notes are kept on
 this computer, can be read and edited offline, and are synchronized when the
 server is reachable.
END

DEB=$OUT/${NAME}_${DEB_VERSION}_${ARCH}.deb
dpkg-deb --build --root-owner-group "$ROOT" "$DEB" > /dev/null
dpkg-deb --info "$DEB" | sed -n '/Package:/,$p'
echo "$DEB"
