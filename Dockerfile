# Each image is named by what is in it, so nobody can put another one in its place.
FROM rust:1.100.0-slim-trixie@sha256:24516ae4487ab804e3db145c93f7240e58e225587ab9b7c62ea31a218727bf67 AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
RUN cargo build --release --locked --package tradinx

FROM debian:trixie-20261218-slim@sha256:faa19aad47c2bab02ff384beff2e98af8a452d6a089015a639b502e123d48979
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/
COPY --from=build /src/target/release/tradinx /usr/local/bin/
# Only TradinX can enter them. A volume takes this over when it is new.
RUN install --directory --owner=10001 --group=10001 --mode=0700 /run/tradinx /recordings
USER 10001:10001
ENV TRADINX_LISTEN=0.0.0.0:8080 TRADINX_CONTROL_SOCKET=/run/tradinx/control.sock
EXPOSE 8080
CMD ["tradinx", "serve"]
