#!/bin/sh
# Backup sidecar: fix ownership as root, then run sqlite as the host user.
set -eu

PUID="${PUID:-1000}"
PGID="${PGID:-1000}"

mkdir -p /data/backups
chown -R "${PUID}:${PGID}" /data/backups

exec su-exec "${PUID}:${PGID}" "$@"
