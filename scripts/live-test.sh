#!/usr/bin/env bash
# Проверяет синхронизацию с настоящим сервером, поднятым на время теста.
# Использование: scripts/live-test.sh ПУТЬ_К_РЕПОЗИТОРИЮ_СЕРВЕРА
# Образ сервера должен быть уже собран. Другие контейнеры не затрагиваются.
set -euo pipefail
server=$(realpath "${1:?укажите путь к private-notes-server}")
cd "$(dirname "$0")/.."
project=pn-client-test
port=${PN_TEST_PORT:-18080}

if [ -n "$(docker ps -aq --filter "label=com.docker.compose.project=$project")" ]; then
  echo "Проект $project уже запущен, сначала остановите его" >&2
  exit 1
fi
cargo test -p private-notes-core --test live --no-run

copy=$(mktemp -d)
cleanup() {
  (cd "$copy/server" 2>/dev/null && docker compose -p "$project" down -v) || true
  rm -rf "$copy"
}
trap cleanup EXIT
git clone --quiet "$server" "$copy/server"
"$copy/server/scripts/init-env.sh" "$copy/server/.env"
sed -i "s/^HTTP_PORT=.*/HTTP_PORT=$port/; s/^HTTP_BIND=.*/HTTP_BIND=127.0.0.1/" "$copy/server/.env"
(cd "$copy/server" && docker compose -p "$project" up -d --no-build --wait)
PN_TEST_URL="http://127.0.0.1:$port" cargo test -p private-notes-core --test live -- --ignored
