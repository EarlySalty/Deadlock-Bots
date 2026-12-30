#!/usr/bin/env bash
set -Eeuo pipefail
PATH=/usr/local/bin:/usr/sbin:/usr/bin:/sbin:/bin
export PATH
[[ $EUID == 0 && $# == 3 ]]
phase=$1
sha=$2
expected_previous_sha=$3
[[ $phase == stage || $phase == activate ]]
[[ $sha =~ ^[0-9a-f]{40}$ && $expected_previous_sha =~ ^[0-9a-f]{40}$ ]]
source=/home/nathanael/.t3/worktrees/Deadlock-Bots/fix-home-guild-guard-7d838005d264d215
artifacts=$source/rust/target/release
root=/opt/deadlock/bots
candidate=$root/releases/$sha
previous=$root/releases/$expected_previous_sha
binaries=(dl-bot dl-web dl-ai-gateway dl-central-migrate)
as_owner() { runuser -u nathanael -- "$@"; }
check_source() {
  [[ $(as_owner git -C "$source" rev-parse HEAD) == "$sha" ]]
  [[ -z $(as_owner git -C "$source" status --porcelain) ]]
  local remote
  remote=$(as_owner git -C "$source" ls-remote origin refs/heads/main)
  [[ ${remote%%[[:space:]]*} == "$sha" ]]
}
exec 9<>"$root/.deploy.lock"
flock -w 900 9
[[ $(readlink -e "$root/current") == "$previous" ]]
if [[ $phase == stage ]]; then
  check_source
  [[ ! -e $candidate && ! -L $candidate ]]
  stage=$(mktemp -d "$root/releases/.stage-homeguard-$sha-XXXXXXXX")
  cleanup() {
    local result=$?
    trap - EXIT
    if [[ -d $stage && $stage == "$root/releases/.stage-homeguard-$sha-"* ]]; then
      find "$stage" -xdev -depth -delete
    fi
    exit "$result"
  }
  trap cleanup EXIT
  cp -a "$previous/." "$stage/"
  cp "$stage/BUILD-PROVENANCE.toml" "$stage/BASE-BUILD-PROVENANCE-$expected_previous_sha.toml"
  hashes=""
  for binary in "${binaries[@]}"; do
    install -o root -g root -m 0755 "$artifacts/$binary" "$stage/$binary"
    cmp -s "$artifacts/$binary" "$stage/$binary"
    read -r hash _ < <(sha256sum "$stage/$binary")
    hashes+="${binary//-/_}_sha256 = \"$hash\""$'\n'
  done
  printf 'source_sha = "%s"\nsource_branch = "main"\nrebuilt_binaries = ["dl-bot", "dl-web", "dl-ai-gateway", "dl-central-migrate"]\n%sretained_from_release = "%s"\nretained_provenance = "BASE-BUILD-PROVENANCE-%s.toml"\nrelease_scope = "origin/main after gate ALLOW: act only on the home guild; also contains bff20df6 (harmless button review decision, DM delivery outcomes, dev access link state, privacy read failures); migration 20261229180000; all other files retained byte-for-byte"\n' \
    "$sha" "$hashes" "$expected_previous_sha" "$expected_previous_sha" >"$stage/BUILD-PROVENANCE.toml"
  chmod 0755 "$stage"
  chmod 0644 "$stage/BUILD-PROVENANCE.toml" "$stage/BASE-BUILD-PROVENANCE-$expected_previous_sha.toml"
  check_source
  mv "$stage" "$candidate"
  trap - EXIT
  printf 'Staged %s\n' "$sha"
else
  [[ -d $candidate ]]
  switch=$(mktemp -d "$root/.switch-homeguard-XXXXXXXX")
  ln -s "releases/$sha" "$switch/current"
  mv -Tf "$switch/current" "$root/current"
  rmdir "$switch"
  printf 'Activated %s (previous %s)\n' "$sha" "$expected_previous_sha"
fi
