# The license broker as a container (ADR 0177). Built from the repository
# root, because the broker is a workspace member:
#
#     docker build -f services/broker/Dockerfile -t lumepeer-broker .
#
# deploy/docker-compose.yml builds it this way; nobody needs to run this by
# hand.

FROM rust:1-bookworm AS build
WORKDIR /src
COPY . .
# rust-toolchain.toml pins the compiler; rustup in the image installs it on
# first use. Only the broker and what it links are compiled. No `--locked`:
# the committed Cargo.lock trails the workspace's own version number by a
# release (the release job bumps the manifests, not the lock), and cargo only
# rewrites those lines; every third-party version stays as locked.
RUN cargo build --release -p lumepeer-broker \
 && cp target/release/lumepeer-broker /usr/local/bin/lumepeer-broker

FROM debian:bookworm-slim
RUN apt-get update \
 && apt-get install -y --no-install-recommends ca-certificates \
 && rm -rf /var/lib/apt/lists/* \
 && useradd --system --home /data --shell /usr/sbin/nologin broker \
 && mkdir -p /data && chown broker /data
COPY --from=build /usr/local/bin/lumepeer-broker /usr/local/bin/lumepeer-broker
USER broker
WORKDIR /data
ENV LUMEPEER_BROKER_BIND=0.0.0.0:8080 \
    LUMEPEER_BROKER_DB=sqlite:///data/broker.db
EXPOSE 8080
ENTRYPOINT ["lumepeer-broker"]
