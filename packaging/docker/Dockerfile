# FairDB with Fauxton, built from this source tree:
#
#   docker build -t fairdb -f packaging/docker/Dockerfile .
#   docker run -d -p 127.0.0.1:5984:5984 -v fairdb:/var/lib/fairdb \
#       -e COUCHDB_USER=admin -e COUCHDB_PASSWORD=change-me fairdb
#
# See the README's "Docker".

# Fauxton, as scripts/build-fauxton.sh builds it (keep the version the same)
FROM node:20-bookworm AS fauxton
ARG FAUXTON_VERSION=v1.3.9
RUN git clone --quiet --depth 1 --branch "$FAUXTON_VERSION" https://github.com/apache/couchdb-fauxton /src
WORKDIR /src
RUN npm install --no-audit --no-fund && ./node_modules/grunt-cli/bin/grunt release

FROM rust:1.91-bookworm AS server
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY crates crates
RUN cargo build --release --locked -p fairdb && strip -o /fairdb target/release/fairdb

FROM debian:bookworm-slim
LABEL org.opencontainers.image.title="FairDB" \
      org.opencontainers.image.description="CouchDB-compatible document database storing BJData" \
      org.opencontainers.image.source="https://github.com/NeuroJSON/fairdb" \
      org.opencontainers.image.licenses="Apache-2.0"
# curl: for the health check
RUN apt-get update -qq \
    && apt-get install -y -qq --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --gid 5984 fairdb \
    && useradd --uid 5984 --gid fairdb --home-dir /var/lib/fairdb --no-create-home --shell /usr/sbin/nologin fairdb \
    && install -d -o fairdb -g fairdb -m 750 /var/lib/fairdb \
    && install -d /etc/fairdb/local.d
COPY --from=server /fairdb /usr/bin/fairdb
COPY --from=fauxton /src/dist/release /usr/share/fairdb/www
COPY packaging/docker/fairdb.ini /etc/fairdb/fairdb.ini
COPY --chmod=755 packaging/docker/entrypoint.sh /usr/local/bin/fairdb-entrypoint
COPY LICENSE NOTICE /usr/share/doc/fairdb/

USER fairdb
VOLUME /var/lib/fairdb
EXPOSE 5984 6984
# any answer will do: /_up needs a login under require_valid_user
HEALTHCHECK --interval=30s --timeout=5s --start-period=10s CMD curl -s -o /dev/null http://127.0.0.1:5984/_up
ENTRYPOINT ["fairdb-entrypoint"]
