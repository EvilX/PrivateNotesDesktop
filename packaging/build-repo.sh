#!/usr/bin/env bash
# Репозитории dnf (Fedora) и apt (Ubuntu) в виде файлов для GitHub Pages.
#   ./packaging/build-repo.sh <папка с новыми .rpm и .deb> <папка сайта>
# Новые пакеты добавляются к тем, что уже на сайте (ветка gh-pages). Для каждого
# выпуска системы и архитектуры остаются последние KEEP версий. Новые RPM и списки
# пакетов подписывает GPG_KEY_ID: ключ уже в gpg и без пароля.
# Нужны: createrepo_c (в Ubuntu createrepo-c), apt-ftparchive (apt-utils),
# rpmsign (rpm), gpg.
#
# Сайт:
#   rpm/fedora/<выпуск>/<архитектура>/*.rpm + repodata/   выпуск из .fc45 в имени
#   deb/pool/<имя>/*.deb, deb/dists/<имя>/                выпуск из ~ubuntu26.04
#   private-notes.repo, key.asc, key.gpg, index.html, icon.svg
set -euo pipefail

IN=$(realpath "$1")
SITE=$(realpath "$2")
KEEP=${KEEP:-3}
URL=${REPO_URL:-https://evilx.github.io/PrivateNotesDesktop}
NAME=private-notes
: "${GPG_KEY_ID:?укажите ключ для подписи репозиториев}"

GPG=(gpg --batch --yes --local-user "$GPG_KEY_ID")

# Имена выпусков Ubuntu для строки `deb … <имя> main`.
codename() {
    case "$1" in
        26.04) echo resolute ;;
        *) echo "Неизвестный выпуск Ubuntu $1: добавьте его имя в build-repo.sh" >&2; exit 1 ;;
    esac
}

# Оставляет KEEP самых новых файлов, по одному на версию.
prune() {
    local dir=$1 pattern=$2
    find "$dir" -maxdepth 1 -name "$pattern" -printf '%f\n' | sort -V | head -n -"$KEEP" \
        | while read -r f; do rm -v "$dir/$f"; done
}

# --- RPM ---
shopt -s nullglob
for rpm in "$IN"/*.rpm; do
    f=$(basename "$rpm")
    [[ $f == *.src.rpm ]] && continue
    # private-notes-0.1.0-1.fc45.x86_64.rpm
    [[ $f =~ \.fc([0-9]+)\.([a-z0-9_]+)\.rpm$ ]] || { echo "Непонятное имя $f" >&2; exit 1; }
    dir=$SITE/rpm/fedora/${BASH_REMATCH[1]}/${BASH_REMATCH[2]}
    mkdir -p "$dir"
    cp "$rpm" "$dir/"
    # Подпись самого пакета (gpgcheck), прежние уже подписаны. Путь к gpg указан
    # явно: в Ubuntu rpm ищет его не там.
    rpmsign --addsign --define "_gpg_name $GPG_KEY_ID" --define "__gpg $(command -v gpg)" \
        "$dir/$f" > /dev/null
done
for dir in "$SITE"/rpm/fedora/*/*/; do
    prune "$dir" "*.rpm"
    createrepo_c --quiet --update --no-database "$dir"
    # Подпись списка (repo_gpgcheck), иначе прошёл бы поддельный список версий.
    "${GPG[@]}" --armor --detach-sign --output "$dir/repodata/repomd.xml.asc" "$dir/repodata/repomd.xml"
done

# --- DEB ---
for deb in "$IN"/*.deb; do
    f=$(basename "$deb")
    # private-notes_0.1.0-1~ubuntu26.04_amd64.deb
    [[ $f =~ ~ubuntu([0-9]+\.[0-9]+)_ ]] || { echo "Непонятное имя $f" >&2; exit 1; }
    dir=$SITE/deb/pool/$(codename "${BASH_REMATCH[1]}")
    mkdir -p "$dir"
    cp "$deb" "$dir/"
done
if [ -d "$SITE/deb/pool" ]; then
    cd "$SITE/deb"
    for pool in pool/*/; do
        suite=$(basename "$pool")
        archs=$(find "$pool" -name '*.deb' -printf '%f\n' | sed 's/.*_\(.*\)\.deb$/\1/' | sort -u)
        for arch in $archs; do
            prune "$pool" "*_$arch.deb"
        done
        archs=$(find "$pool" -name '*.deb' -printf '%f\n' | sed 's/.*_\(.*\)\.deb$/\1/' | sort -u)
        rm -rf "dists/$suite"
        for arch in $archs; do
            out=dists/$suite/main/binary-$arch
            mkdir -p "$out"
            # Пути в Packages считаются от корня репозитория (deb/), как ждёт apt.
            apt-ftparchive --arch "$arch" packages "$pool" > "$out/Packages"
            gzip -9kn "$out/Packages"
        done
        apt-ftparchive \
            -o APT::FTPArchive::Release::Origin="$NAME" \
            -o APT::FTPArchive::Release::Label="$NAME" \
            -o APT::FTPArchive::Release::Suite="$suite" \
            -o APT::FTPArchive::Release::Codename="$suite" \
            -o APT::FTPArchive::Release::Components=main \
            -o APT::FTPArchive::Release::Architectures="${archs//$'\n'/ }" \
            release "dists/$suite" > "dists/$suite/Release"
        "${GPG[@]}" --clearsign --output "dists/$suite/InRelease" "dists/$suite/Release"
        "${GPG[@]}" --armor --detach-sign --output "dists/$suite/Release.gpg" "dists/$suite/Release"
    done
    cd - > /dev/null
fi

# --- Ключ, файл репозитория dnf, страница ---
gpg --batch --yes --armor --export "$GPG_KEY_ID" > "$SITE/key.asc"
gpg --batch --yes --export "$GPG_KEY_ID" > "$SITE/key.gpg"
cat > "$SITE/$NAME.repo" <<EOF
[$NAME]
name=Private Notes
baseurl=$URL/rpm/fedora/\$releasever/\$basearch/
enabled=1
repo_gpgcheck=1
gpgcheck=1
gpgkey=$URL/key.asc
EOF
# Без .nojekyll GitHub Pages пропускает имена, которые начинаются с «_».
touch "$SITE/.nojekyll"
SRC=$(dirname "$(realpath "$0")")/..
sed "s|@URL@|$URL|g" "$SRC/packaging/site/index.html" > "$SITE/index.html"
cp "$SRC/data/io.github.evilx.PrivateNotes.svg" "$SITE/icon.svg"
find "$SITE" -name '*.rpm' -o -name '*.deb' | sed "s|$SITE/||" | sort
