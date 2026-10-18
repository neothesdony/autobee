# Build the Rust dashboard into a Caddy image. Context is the repo root;
# deploy/web.Dockerfile.dockerignore limits it to the dashboard + Caddyfile.
FROM node:22-bookworm-slim AS build
WORKDIR /app
RUN npm i -g pnpm@10.34.5
COPY dashboard/package.json dashboard/pnpm-lock.yaml ./
RUN pnpm install --frozen-lockfile
COPY dashboard/ ./
RUN pnpm build

FROM caddy:2-alpine
# Caddy ships cap_net_bind_service; under cap_drop ALL the kernel refuses to exec it.
RUN apk add --no-cache libcap && setcap -r /usr/bin/caddy && apk del libcap \
 && mkdir -p /data /config && chown -R 1000:1000 /data /config
COPY Caddyfile /etc/caddy/Caddyfile
COPY --from=build /app/dist /srv/dashboard
