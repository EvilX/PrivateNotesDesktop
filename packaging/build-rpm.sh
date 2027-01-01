#!/usr/bin/env bash
# Собирает RPM: исходники из git вместе с незафиксированными правками известных
# ему файлов и зависимости Cargo. Результат: target/rpmbuild/RPMS.
set -euo pipefail
cd "$(dirname "$0")/.."

NAME=private-notes
SPEC=packaging/$NAME.spec
VERSION=$(rpmspec -q --srpm --qf '%{version}' "$SPEC")
TOP=$PWD/target/rpmbuild
SOURCE=$TOP/SOURCES/$NAME-$VERSION.tar.gz
mkdir -p "$TOP"/{SOURCES,SPECS}

REV=$(git stash create || true)
git archive --format=tar.gz --prefix="$NAME-$VERSION/" -o "$SOURCE" "${REV:-HEAD}"

VENDOR_TMP=$(mktemp -d)
trap 'rm -rf "$VENDOR_TMP"' EXIT
cargo vendor --locked --versioned-dirs "$VENDOR_TMP/vendor" > /dev/null
tar -C "$VENDOR_TMP" -cJf "$TOP/SOURCES/$NAME-$VERSION-vendor.tar.xz" vendor

# О Rust, поставленном через rustup, rpm не знает: тогда проверка пропускается.
NODEPS=()
if ! rpm -q cargo rust > /dev/null 2>&1 && command -v cargo > /dev/null; then
    echo "cargo и rust не из dnf (rustup?): rpmbuild --nodeps"
    NODEPS=(--nodeps)
fi
rpmbuild -bb "${NODEPS[@]}" --define "_topdir $TOP" "$SPEC"
find "$TOP/RPMS" -name "$NAME-$VERSION-*.rpm"
