#!/usr/bin/env bash
# Собирает приложение и ставит его в ~/.local. Удаление: scripts/install.sh --remove
set -euo pipefail
cd "$(dirname "$0")/.."
id=io.github.evilx.PrivateNotes
prefix=${PREFIX:-$HOME/.local}
share=$prefix/share
files=(
  "$prefix/bin/private-notes"
  "$share/applications/$id.desktop"
  "$share/metainfo/$id.metainfo.xml"
  "$share/icons/hicolor/scalable/apps/$id.svg"
  "$share/icons/hicolor/symbolic/apps/$id-symbolic.svg"
)
if [ "${1:-}" = --remove ]; then
  rm -f "${files[@]}"
  echo "Приложение удалено. Заметки остались в ${XDG_DATA_HOME:-$HOME/.local/share}/private-notes"
else
  cargo build --release --locked -p private-notes
  install -Dm755 target/release/private-notes "${files[0]}"
  install -Dm644 "data/$id.desktop" "${files[1]}"
  # Полный путь: ~/.local/bin не всегда есть в PATH графической сессии.
  sed -i "s|^Exec=private-notes|Exec=\"$prefix/bin/private-notes\"|" "${files[1]}"
  install -Dm644 "data/$id.metainfo.xml" "${files[2]}"
  install -Dm644 "data/$id.svg" "${files[3]}"
  install -Dm644 "data/$id-symbolic.svg" "${files[4]}"
  echo "Установлено: ${files[0]}"
fi
update-desktop-database -q "$share/applications" 2>/dev/null || true
gtk-update-icon-cache -qtf "$share/icons/hicolor" 2>/dev/null || true
