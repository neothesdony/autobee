# Nightly consistent SQLite backup sidecar. .backup is safe on a live WAL database.
FROM alpine:3.22
RUN apk add --no-cache sqlite && mkdir -p /data && chown 10001:10001 /data
USER 10001:10001
CMD ["/bin/sh", "-c", "mkdir -p /data/backups; while true; do for db in /data/autobees*.sqlite; do [ -f \"$db\" ] || continue; n=$(basename \"$db\" .sqlite); sqlite3 \"$db\" \".backup /data/backups/$n-$(date -u +%F).sqlite\"; done; find /data/backups -name '*.sqlite' -mtime +7 -delete; sleep 86400; done"]
