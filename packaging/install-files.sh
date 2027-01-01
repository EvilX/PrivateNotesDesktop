#!/usr/bin/env bash
# Раскладывает собранную программу по дереву пакета: install-files.sh <корень>.
# Общий для RPM и deb.
set -euo pipefail
cd "$(dirname "$0")/.."

ROOT=$1
APP=io.github.evilx.PrivateNotes
SHARE=$ROOT/usr/share

install -Dm0755 -t "$ROOT/usr/bin" target/release/private-notes
install -Dm0644 -t "$SHARE/applications" "data/$APP.desktop"
install -Dm0644 -t "$SHARE/metainfo" "data/$APP.metainfo.xml"
install -Dm0644 -t "$SHARE/icons/hicolor/scalable/apps" "data/$APP.svg"
install -Dm0644 -t "$SHARE/icons/hicolor/symbolic/apps" "data/$APP-symbolic.svg"

desktop-file-validate "$SHARE/applications/$APP.desktop"
appstreamcli validate --no-net "$SHARE/metainfo/$APP.metainfo.xml"
