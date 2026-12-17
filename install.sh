#!/bin/sh
# Install a prebuilt Voice Type release as the current user.
set -eu

fail() { echo "voicetype: $*" >&2; exit 1; }

install_voice_type() {
  repo=sapountzis/voicetype
  root=$HOME/.local/lib/voicetype
  portable=false
  tag=
  local_dir=
  unattended=false
  app_only=false
  yes=false
  json=false
  backend=
  while [ "$#" -gt 0 ]; do
    case "$1" in
      --portable) root=${2:?provide a folder}; portable=true; shift ;;
      --version) tag=${2:?provide a release tag}; shift ;;
      --from) local_dir=${2:?provide a local release directory}; shift ;;
      --backend) backend=${2:?provide auto, vulkan or cpu}; shift ;;
      --app-only) app_only=true ;;
      --non-interactive) unattended=true ;;
      --yes) yes=true ;;
      --json) json=true; unattended=true ;;
      -h|--help)
        echo "Usage: sh install.sh [--version vX.Y.Z | --from DIR] [--portable DIR] [--backend MODE] [--app-only] [--non-interactive] [--yes] [--json]"
        return ;;
      *) fail "Unknown option $1" ;;
    esac
    shift
  done
  case "$backend" in ''|auto|cpu|vulkan) ;; *) fail "Choose auto, cpu or vulkan" ;; esac
  case "$tag" in ''|v[0-9]*) ;; *) fail "Expected a release tag such as v0.1.0" ;; esac
  case "$tag" in *[!a-zA-Z0-9._-]*) fail "Invalid release tag" ;; esac
  [ -z "$tag" ] || [ -z "$local_dir" ] || fail "Choose --version or --from"
  if "$unattended" && ! "$yes" && ! "$app_only"; then fail "Pass --yes to allow the application and speech downloads"; fi
  case "$(uname -s)-$(uname -m)" in
    Linux-x86_64) arch=amd64 ;;
    Linux-aarch64) arch=arm64 ;;
    *) fail "Voice Type requires Linux on x86-64 or arm64" ;;
  esac
  [ -n "$root" ] && [ "$root" != / ] || fail "Choose a dedicated installation directory"
  case "$root" in /*) ;; *) root=$PWD/$root ;; esac
  if [ -e "$root" ]; then
    [ -d "$root" ] || fail "$root is not a directory"
    if [ ! -f "$root/.voicetype-install" ] && [ -n "$(ls -A "$root")" ]; then
      fail "Choose an empty directory or an existing Voice Type installation. Use ./setup for a source checkout."
    fi
  fi
  if ! "$portable"; then
    case "$root" in *[!a-zA-Z0-9_./" "-]*) fail "Unsupported desktop entry path. Choose --portable DIR." ;; esac
    link=$HOME/.local/bin/voicetype
    desktop=${XDG_DATA_HOME:-$HOME/.local/share}/applications/voicetype.desktop
    if [ -e "$link" ] || [ -L "$link" ]; then
      [ "$(readlink "$link")" = "$root/app/voicetype" ] || fail "$link already exists. Choose --portable DIR."
    fi
    if [ -e "$desktop" ]; then
      grep -Fxq "Exec=\"$root/app/voicetype\"" "$desktop" || fail "$desktop already exists"
    fi
  fi
  archive=voicetype-linux-$arch.tar.gz
  sums=SHA256SUMS-$arch
  tmp=$(mktemp -d)
  trap 'rm -rf "$tmp"' EXIT
  if [ -n "$local_dir" ]; then
    cp "$local_dir/$archive" "$local_dir/$sums" "$tmp/"
  elif command -v gh >/dev/null && gh auth status --hostname github.com >/dev/null 2>&1; then
    if [ -z "$tag" ]; then tag=$(gh release view -R "$repo" --json tagName --jq .tagName); fi
    gh release download "$tag" -R "$repo" -p "$archive" -p "$sums" -D "$tmp"
    immutable=$(gh api "repos/$repo/releases/tags/$tag" --jq .immutable)
    if [ "$immutable" = true ]; then
      gh release verify-asset "$tag" "$tmp/$archive" -R "$repo" >&2
    fi
  else
    base=https://github.com/$repo/releases/latest/download
    if [ -n "$tag" ]; then base=https://github.com/$repo/releases/download/$tag; fi
    for name in "$archive" "$sums"; do
      curl -q -fsSL --proto '=https' --retry 3 "$base/$name" -o "$tmp/$name" || fail "Release unavailable. Private downloads require authenticated gh."
    done
  fi
  digest=$(awk -v file="$archive" '$2 == file { print $1 }' "$tmp/$sums")
  case "$digest" in *[!0-9a-f]*|'') fail "Invalid checksum" ;; esac
  [ "${#digest}" -eq 64 ] || fail "Invalid checksum"
  (cd "$tmp" && printf '%s  %s\n' "$digest" "$archive" | sha256sum --check --status) || fail "Archive checksum mismatch"
  mkdir -p "$root"
  exec 9>"$root/.voicetype-install"
  flock -n 9 || fail "Another installer is running"
  stage=$(mktemp -d "$root/.update-XXXXXX")
  trap 'rm -rf "$tmp" "$stage"' EXIT
  tar -xzf "$tmp/$archive" -C "$stage"
  "$stage/app/voicetype" --version >&2 || fail "Missing shared libraries. Install the .deb package for dependency resolution."
  (cd "$stage/app" && sha256sum --check --quiet runtime.sha256)
  [ -x "$stage/app/voicetyped" ] || fail "Incomplete Voice Type archive"
  if [ -x "$root/app/voicetyped" ]; then
    exec 8<"$root/app"
    flock -n 8 || fail "Quit Voice Type from the tray before updating."
    if "$portable"; then "$root/run.sh" --drain; else "$root/app/voicetype" --drain; fi
  fi
  previous=$(readlink "$root/app" || true)
  release=$(mktemp -d "$root/release-XXXXXXXX")
  mv -T "$stage/app" "$release"
  ln -s "${release##*/}" "$stage/current"
  mv -Tf "$stage/current" "$root/app"
  if "$portable"; then
    mv -f "$stage/run.sh" "$root/run.sh"
    launcher=$root/run.sh
  else
    mkdir -p "$(dirname "$link")" "$(dirname "$desktop")"
    if [ ! -L "$link" ]; then ln -s "$root/app/voicetype" "$link"; fi
    cat >"$desktop" <<EOF
[Desktop Entry]
Type=Application
Name=Voice Type
Exec="$root/app/voicetype"
Icon=$root/app/logo.svg
Terminal=false
Categories=AudioVideo;Audio;Accessibility;
EOF
    launcher=$link
  fi
  case "$previous" in
    release-????????) case "$previous" in *[!a-zA-Z0-9-]*) ;; *) rm -rf "$root/$previous" ;; esac ;;
  esac
  echo "Installed $launcher" >&2
  if "$app_only"; then
    "$launcher" --refresh
    return 0
  fi
  set -- setup
  if [ -n "$backend" ]; then set -- "$@" --backend "$backend"; fi
  if "$unattended"; then set -- "$@" --non-interactive; fi
  if "$yes"; then set -- "$@" --yes; fi
  if "$json"; then set -- "$@" --json; fi
  if "$yes" || [ -t 0 ]; then
    "$launcher" "$@"
  elif ( : </dev/tty ) 2>/dev/null; then
    "$launcher" "$@" </dev/tty
  else
    echo "Launch Voice Type to finish setup." >&2
  fi
}

install_voice_type "$@"
