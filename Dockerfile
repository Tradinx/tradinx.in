# Each image is named by what is in it, so nobody can put another one in its place.
FROM rust:1.100.0-slim-trixie@sha256:24516ae4487ab804e3db145c93f7240e58e225587ab9b7c62ea31a218727bf67 AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
RUN cargo build --release --locked --package tradinx

FROM node:26.15.1-trixie-slim@sha256:a74d637856659a6f5bb7e8e815a0c9c0be1901711ae0d0279c1e8a53e8d0c27e AS site
WORKDIR /site
COPY site/package.json site/package-lock.json ./
COPY site/tools tools
RUN npm ci --ignore-scripts --no-audit --no-fund
COPY site .
# Empty: the site asks the service that it comes from.
ARG VITE_API_URL=
ARG VITE_SITE_URL=
RUN VITE_API_URL="$VITE_API_URL" VITE_SITE_URL="$VITE_SITE_URL" npm run build

# For a site that another host serves.
FROM scratch AS site-files
COPY --from=site /site/dist /dist
COPY --from=site /site/tools/worker.ts /worker.ts

FROM debian:trixie-20261218-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979 AS service
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/
COPY --from=build /src/target/release/tradinx /usr/local/bin/
COPY --from=site /site/dist /usr/local/share/tradinx/site
# Only TradinX can enter them. A volume takes this over when it is new.
RUN install --directory --owner=10001 --group=10001 --mode=0700 /run/tradinx /recordings
USER 10001:10001
ENV TRADINX_LISTEN=0.0.0.0:8080 TRADINX_CONTROL_SOCKET=/run/tradinx/control.sock TRADINX_SITE_DIR=/usr/local/share/tradinx/site
EXPOSE 8080
CMD ["tradinx", "serve"]
