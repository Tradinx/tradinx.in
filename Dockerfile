FROM rust:1.100.0-slim-trixie AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
RUN cargo build --release --locked --package tradinx

FROM debian:trixie-20261218-slim
COPY --from=build /etc/ssl/certs/ca-certificates.crt /etc/ssl/certs/
COPY --from=build /src/target/release/tradinx /usr/local/bin/
# Only TradinX can enter them. A volume takes this over when it is new.
RUN install --directory --owner=10001 --group=10001 --mode=0700 /run/tradinx /recordings
USER 10001:10001
ENV TRADINX_LISTEN=0.0.0.0:8080 TRADINX_CONTROL_SOCKET=/run/tradinx/control.sock
EXPOSE 8080
CMD ["tradinx", "serve"]
