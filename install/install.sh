#!/bin/sh
# Install the `dense` CLI, then hand off to its first-run setup.
#
# Usage:
#   curl -fsSL https://cli.condense.chat/unix | sh
#
# Honours CONDENSE_URL (override the proxy/api base the install targets).
#
# POSIX sh only — `sh` is dash/ash on many distros (no pipefail, no $'…').

set -eu

# Environment endpoints — the serving cli host rewrites these three
# assignments (and only these) for non-prod zones.
API_URL="https://api.condense.chat"
RELEASE_URL="https://github.com/condense-chat/dense"
AUTH_REQUIRED="1"

# Colours, only when stderr is a terminal.
if [ -t 2 ]; then
  esc="$(printf '\033')"
  B="${esc}[1m"; DIM="${esc}[2m"; CYAN="${esc}[1;36m"; GREEN="${esc}[32m"; R="${esc}[0m"
else
  B=; DIM=; CYAN=; GREEN=; R=
fi
arrow="${GREEN}>>>${R}"

printf '%s\n\n' "${CYAN}Welcome to condense.chat${R}" >&2
printf '%s\n'   "${DIM}Your coding agent through the condense proxy — install once, no key swap.${R}" >&2
printf '\n' >&2

case "$(uname -s)" in
  Linux)  os=linux ;;
  Darwin) os=macos ;;
  *) echo "unsupported OS: $(uname -s)" >&2; exit 1 ;;
esac

case "$(uname -m)" in
  x86_64|amd64)  arch=x86_64 ;;
  aarch64|arm64) arch=aarch64 ;;
  *)
    echo "dense ships ${os} binaries for x86_64 and aarch64; detected $(uname -m)." >&2
    echo "build from source: ${RELEASE_URL}" >&2
    exit 1
    ;;
esac
platform="${os}-${arch}"

bindir="${XDG_BIN_HOME:-$HOME/.local/bin}"
mkdir -p "$bindir"

# Version we'd install (from the manifest), and what's already installed.
target_version=""
if manifest="$(curl -fsSL "${RELEASE_URL}/releases/latest/download/manifest-${platform}.json" 2>/dev/null)"; then
  target_version="$(printf '%s' "$manifest" | sed -n 's/.*"version":"\([^"]*\)".*/\1/p')"
fi

updating=
existing="$(command -v dense 2>/dev/null || true)"
if [ -n "$existing" ]; then
  installed_version="$("$existing" --version 2>/dev/null | awk '{print $NF}')"
  # "dev" builds carry no orderable version — always offer the refresh.
  if [ -n "$target_version" ] && [ "$target_version" != "dev" ] \
    && [ "$installed_version" = "$target_version" ]; then
    printf '%s %s\n' "$arrow" "${GREEN}dense ${target_version} is already installed.${R} Run ${B}dense -h${R} for more info." >&2
    exit 0
  fi
  avail=""
  [ -n "$target_version" ] && avail="; ${target_version} available"
  printf '%s %s\n' "$arrow" "dense ${installed_version} is installed${avail}." >&2
  ans=y
  if (exec < /dev/tty) 2>/dev/null; then
    printf 'update? [Y/n] ' >&2
    read -r ans < /dev/tty || ans=y
  fi
  case "${ans:-y}" in
    [Nn]*) printf '%s\n' "keeping dense ${installed_version}." >&2; exit 0 ;;
  esac
  updating=1
fi

url="${RELEASE_URL}/releases/latest/download/dense-${platform}"
tmp="$(mktemp)"
trap 'rm -f "$tmp"' EXIT
want_sha="$(printf '%s' "${manifest:-}" | sed -n 's/.*"sha256": *"\([0-9a-f]\{64\}\)".*/\1/p')"
if [ -z "$want_sha" ]; then
  echo "could not get the checksum for dense-${platform}; nothing was installed. Try again in a moment." >&2
  exit 1
fi
printf '%s %s\n' "$arrow" "downloading dense from ${DIM}${url}${R}" >&2
curl -fsSL "$url" -o "$tmp"
if command -v sha256sum >/dev/null 2>&1; then
  got_sha="$(sha256sum < "$tmp")"
else
  got_sha="$(shasum -a 256 < "$tmp")"
fi
if [ "${got_sha%% *}" != "$want_sha" ]; then
  echo "the download does not match its published checksum; nothing was installed. Try again in a moment." >&2
  exit 1
fi
chmod +x "$tmp"
dest="${existing:-${bindir}/dense}"
mv "$tmp" "$dest"
printf '%s %s\n\n' "$arrow" "installed dense to ${B}${dest}${R}" >&2

# An update only swaps the binary — the existing PATH + shims stay as they are.
if [ -n "$updating" ]; then
  printf '%s %s\n' "$arrow" "updated dense to ${B}${target_version:-latest}${R}. Run ${B}dense -h${R} for more info." >&2
  exit 0
fi

export PATH="${bindir}:${PATH}"
export CONDENSE_URL="${CONDENSE_URL:-$API_URL}"
export CONDENSE_RELEASE_URL="${CONDENSE_RELEASE_URL:-$RELEASE_URL}"
export CONDENSE_AUTH_REQUIRED="$AUTH_REQUIRED"

# `curl … | sh` leaves stdin attached to the pipe, not the terminal, so the
# setup wizard can't prompt. Reconnect stdin to the controlling tty when we
# have one (this is what rustup does); without a tty, setup uses defaults.
# Probe with a real open — `[ -r /dev/tty ]` is true even with no
# controlling terminal (CI, containers), where the redirect would fail.
if (exec < /dev/tty) 2>/dev/null; then
  exec "${bindir}/dense" setup < /dev/tty
else
  exec "${bindir}/dense" setup
fi
