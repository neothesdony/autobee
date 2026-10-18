#!/bin/sh
# Runs as root only long enough to make the bind-mounted ./data writable by
# the host user (PUID:PGID), then drops privileges for the engine.
set -eu

PUID="${PUID:-1000}"
PGID="${PGID:-1000}"

mkdir -p /data/logs /data/backups
chown -R "${PUID}:${PGID}" /data

exec gosu "${PUID}:${PGID}" "$@"
