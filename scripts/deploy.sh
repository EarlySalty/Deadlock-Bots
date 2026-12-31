#!/usr/bin/env bash
set -euo pipefail

BASE=/opt/deadlock/bots
GATEWAY_CONFIG=$HOME/.config/deadlock-bots/dl-ai-gateway.toml
MIGRATIONS=rust/crates/dl-central-db/migrations
DEFAULT=(dl-bot dl-web dl-ai-gateway)
WEB_ASSET=assets/visual-brain.json
stage=''
self=$(realpath "$0")
root=$(git -C "$(dirname "$self")" rev-parse --show-toplevel)
cd "$root"

fail() {
  echo "deploy: $*" >&2
  exit 1
}

usage() {
  echo 'usage: scripts/deploy.sh [--migrations-applied] [binary...]' >&2
  exit 2
}

require_clean() {
  [ -z "$(git status --porcelain)" ] || fail "working tree $root is not clean"
}

binary_commit() {
  python3 - "$1" "$2" <<'PY'
import pathlib, sys, tomllib

release, binary = pathlib.Path(sys.argv[1]), sys.argv[2]
manifest, commit = release / "BUILD-PROVENANCE.toml", None
while manifest.is_file():
    data = tomllib.loads(manifest.read_text())
    commit = data.get("source_sha", commit)
    if binary in data.get("rebuilt_binaries", []):
        break
    base = data.get("retained_provenance")
    if not base:
        break
    manifest = release / base
if commit is None:
    sys.exit(1)
print(commit)
PY
}

outdated_binaries() {
  local sha=$1 release=$2 binary live
  shift 2
  for binary in "$@"; do
    live=$(binary_commit "$release" "$binary") || fail "no provenance for $binary in $release"
    git cat-file -e "$live^{commit}" 2>/dev/null || fail "live commit $live of $binary is unknown here"
    if git merge-base --is-ancestor "$sha" "$live" && [ "$sha" != "$live" ]; then
      continue
    fi
    git merge-base --is-ancestor "$live" "$sha" || fail "live $binary comes from $live, which is not part of $sha"
    printf '%s\n' "$binary"
  done
}

require_migrations() {
  local sha=$1 release=$2 base
  base=$(sed -n 's/^source_sha = "\([0-9a-f]\{40\}\)"$/\1/p' "$release/BUILD-PROVENANCE.toml")
  [ -n "$base" ] || fail "no source_sha in $release"
  git diff --quiet "$base" "$sha" -- "$MIGRATIONS" && return 0
  [ "$migrations_applied" -eq 1 ] && return 0
  git diff --name-only "$base" "$sha" -- "$MIGRATIONS" >&2
  fail "new central migrations since $base; apply them with dl-central-migrate, then rerun with --migrations-applied"
}

restart_names() {
  local binary
  for binary in "$@"; do
    case "$binary" in
      dl-bot | dl-web | dl-ai-gateway) echo "$binary" ;;
      dl-infisical-env) printf '%s\n' dl-bot dl-web dl-ai-gateway ;;
    esac
  done | sort -u
}

service_healthy() {
  local binary=$1 since=$2 log
  case "$binary" in
    dl-bot)
      systemctl is-active --quiet deadlock-bot-rust.service || return 1
      log=$(sudo -n journalctl -u deadlock-bot-rust.service --since "@$since" -o cat --no-pager)
      [[ $log == *"Gateway READY"* ]]
      ;;
    dl-web)
      systemctl --user is-active --quiet deadlock-web-rust.service &&
        curl -fsS -o /dev/null --max-time 3 http://127.0.0.1:8768/ 2>/dev/null &&
        curl -sS -o /dev/null --max-time 3 http://127.0.0.1:8766/ 2>/dev/null
      ;;
    dl-ai-gateway)
      systemctl --user is-active --quiet dl-ai-gateway.service &&
        curl -sS -o /dev/null --max-time 3 http://127.0.0.1:18790/ 2>/dev/null
      ;;
  esac
}

restart_and_check() {
  local since binary pending
  [ "$#" -gt 0 ] || return 0
  since=$(date +%s)
  local -a units=()
  for binary in "$@"; do
    units+=("${binary/#dl-web/web}")
  done
  /usr/local/bin/bot-restart "${units[@]}" || return 1
  sleep 20
  for _ in $(seq 1 60); do
    pending=0
    for binary in "$@"; do
      service_healthy "$binary" "$since" || pending=1
    done
    [ "$pending" -eq 1 ] || return 0
    sleep 2
  done
  return 1
}

switch_current() {
  sudo -n ln -sfnT "releases/$1" "$BASE/current.new"
  sudo -n mv -Tf "$BASE/current.new" "$BASE/current"
}

free_release_name() {
  local name=$1 number=2
  while [ -e "$BASE/releases/$name" ]; do
    name=$1-$number
    number=$((number + 1))
  done
  echo "$name"
}

refresh_tree() {
  local tree=$1 stage=$2
  sudo -n rm -rf "$stage/$tree"
  sudo -n mkdir -p "$(dirname "$stage/$tree")"
  sudo -n cp -R --no-preserve=all "$root/$tree" "$stage/$tree"
  sudo -n chmod -R u=rwX,go=rX "$stage/$tree"
}

web_files() {
  local previous=$1 stage=$2 source=$1
  shift 2
  [[ " $* " != *" dl-web "* ]] || source=$root
  [ -f "$source/$WEB_ASSET" ] || [ "$source" = "$root" ] || return 0
  sudo -n install -D -o root -g root -m 0644 "$source/$WEB_ASSET" "$stage/$WEB_ASSET"
}

write_provenance() {
  local sha=$1 previous=$2 stage=$3 binary list='' hashes='' digest
  shift 3
  for binary in "$@"; do
    digest=$(sha256sum "$stage/$binary" | cut -d' ' -f1)
    list+="${list:+, }\"$binary\""
    hashes+="${binary//-/_}_sha256 = \"$digest\""$'\n'
  done
  printf 'source_sha = "%s"\nsource_branch = "main"\nrebuilt_binaries = [%s]\n%sretained_from_release = "%s"\nretained_provenance = "BASE-BUILD-PROVENANCE-%s.toml"\n' \
    "$sha" "$list" "$hashes" "$previous" "$previous" |
    sudo -n tee "$stage/BUILD-PROVENANCE.toml" >/dev/null
  sudo -n chmod 0644 "$stage/BUILD-PROVENANCE.toml"
}

install_release() {
  local sha=$1 previous previous_name name target binary saved='' restarts
  shift
  require_clean
  [ "$(git rev-parse HEAD)" = "$sha" ] || fail "HEAD moved away from $sha"
  exec 8<"$BASE/.deploy.lock"
  flock -w 900 8 || fail "another release switch of $BASE is still running"
  previous=$(readlink -e "$BASE/current")
  previous_name=$(basename "$previous")

  local outdated
  outdated=$(outdated_binaries "$sha" "$previous" "$@")
  if [ -z "$outdated" ]; then
    echo "deploy: the live release already contains $sha for $*; nothing installed" >&2
    exit 81
  fi
  local -a todo
  mapfile -t todo <<<"$outdated"
  require_migrations "$sha" "$previous"

  target=$(cd rust && cargo-slot metadata --no-deps --format-version 1 | jq -er .target_directory)
  stage=$(sudo -n mktemp -d "$BASE/releases/.stage-XXXXXXXX")
  trap 'sudo -n rm -rf "$stage"' EXIT
  sudo -n cp -a "$previous/." "$stage/"
  sudo -n cp "$stage/BUILD-PROVENANCE.toml" "$stage/BASE-BUILD-PROVENANCE-$previous_name.toml"
  sudo -n chmod 0644 "$stage/BASE-BUILD-PROVENANCE-$previous_name.toml"
  for binary in "${todo[@]}"; do
    sudo -n install -o root -g root -m 0755 "$target/release/$binary" "$stage/$binary"
    case "$binary" in
      dl-bot) refresh_tree assets "$stage" ;;
      dl-web) refresh_tree service/static "$stage" ;;
    esac
  done
  web_files "$previous" "$stage" "${todo[@]}"
  write_provenance "$sha" "$previous_name" "$stage" "${todo[@]}"
  sudo -n chmod 0755 "$stage"

  if [[ " ${todo[*]} " == *" dl-ai-gateway "* ]]; then
    "$stage/dl-ai-gateway" --check-config --config "$root/config/dl-ai-gateway.toml" ||
      fail "the new gateway rejects config/dl-ai-gateway.toml"
    saved=$(mktemp)
    cp "$GATEWAY_CONFIG" "$saved"
  fi

  name=$(free_release_name "$sha")
  sudo -n mv -T "$stage" "$BASE/releases/$name"
  trap - EXIT
  restarts=$(restart_names "${todo[@]}")
  local -a units=()
  [ -z "$restarts" ] || mapfile -t units <<<"$restarts"

  [ -z "$saved" ] || install -m 0600 "$root/config/dl-ai-gateway.toml" "$GATEWAY_CONFIG"
  switch_current "$name"
  if ! restart_and_check "${units[@]}"; then
    echo "deploy: restoring release $previous_name" >&2
    if [ -n "$saved" ]; then
      install -m 0600 "$saved" "$GATEWAY_CONFIG"
      rm -f "$saved"
    fi
    switch_current "$previous_name"
    restart_and_check "${units[@]}" || echo "deploy: the previous release is not healthy either" >&2
    fail "release $name is not healthy"
  fi
  [ -z "$saved" ] || rm -f "$saved"
  echo "deploy: bots $sha is live in releases/$name: ${todo[*]}"
}

if [ "${1:-}" = --install-built ]; then
  sha=$2
  migrations_applied=$3
  shift 3
  install_release "$sha" "$@"
  exit 0
fi

migrations_applied=0
binaries=()
for argument in "$@"; do
  case "$argument" in
    --migrations-applied) migrations_applied=1 ;;
    -*) usage ;;
    *) binaries+=("$argument") ;;
  esac
done
[ "${#binaries[@]}" -gt 0 ] || binaries=("${DEFAULT[@]}")

git fetch --quiet origin main
sha=$(git rev-parse HEAD)
[ "$sha" = "$(git rev-parse origin/main)" ] || fail "HEAD $sha is not origin/main"
require_clean
for binary in "${binaries[@]}"; do
  [ -x "$BASE/current/$binary" ] || fail "$binary is not part of the live release"
done
require_migrations "$sha" "$(readlink -e "$BASE/current")"

build=()
for binary in "${binaries[@]}"; do
  build+=(--bin "$binary")
done
cd rust
exec deploy-release bots build --release --locked "${build[@]}" \
  --install "$self" --install-built "$sha" "$migrations_applied" "${binaries[@]}"
