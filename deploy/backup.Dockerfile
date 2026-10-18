# Nightly consistent SQLite backup sidecar. .backup is safe on a live WAL database.
FROM alpine:3.22
RUN apk add --no-cache sqlite su-exec
COPY backup-entrypoint.sh /usr/local/bin/backup-entrypoint.sh
RUN chmod +x /usr/local/bin/backup-entrypoint.sh
ENTRYPOINT ["/usr/local/bin/backup-entrypoint.sh"]
CMD ["/bin/sh", "-c", "while true; do for db in /data/autobees*.sqlite; do [ -f \"$db\" ] || continue; n=$(basename \"$db\" .sqlite); sqlite3 \"$db\" \".backup /data/backups/$n-$(date -u +%F).sqlite\"; done; find /data/backups -name '*.sqlite' -mtime +7 -delete; sleep 86400; done"]
