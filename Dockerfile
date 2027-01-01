FROM nixos/nix:2.35.6 as devenv

ENV NIX_CONFIG="experimental-features = nix-command flakes"
# v2.4.0 is the version devenv.yaml requires; its build is on devenv.cachix.org (key from devenv's flake.nix)
RUN nix profile add \
    --extra-substituters https://devenv.cachix.org \
    --extra-trusted-public-keys devenv.cachix.org-1:w1cLUi8dv3hnoSPGAuibQv+f9TZLr6cv/Hm9XgU50cw= \
    github:cachix/devenv/v2.4.0

FROM devenv as base
WORKDIR /app
COPY devenv.nix devenv.yaml devenv.lock ./
COPY dev/nix dev/nix
COPY .common-rust.justfile .common-rust.justfile
COPY .justfile .justfile
COPY web/.justfile web/.justfile
COPY api/.justfile api/.justfile
COPY doc/.justfile doc/.justfile
COPY docker/.justfile docker/.justfile
RUN devenv --profile release shell --no-tui -- echo "Installed Packages."

FROM base as planner
COPY web/.cargo web/.cargo
COPY Cargo.toml Cargo.lock ./
COPY api/Cargo.toml api/Cargo.toml
COPY web/Cargo.toml web/Cargo.toml
COPY crates/core/Cargo.toml crates/core/Cargo.toml
RUN devenv --profile release shell --no-tui -- cargo chef prepare --recipe-path recipe.json

FROM rust:1.99.1-bookworm as tools
RUN cargo install sqlx-cli --version 0.9.1

FROM base as dep-web-builder
COPY .common-rust.justfile .common-rust.justfile
COPY web/.justfile web/.justfile
# Create fake index.html for Trunk build to succeed without the real index.html
COPY web/index-empty.html web/index.html
COPY web/.cargo web/.cargo
COPY web/package.json web/package.json
COPY web/package-lock.json web/package-lock.json
RUN devenv --profile release shell --no-tui -- just web install
COPY --from=planner /app/recipe.json recipe.json
# Only dependencies will be compiled as cargo chef has modfied main.rs and lib.rs to be empty
RUN devenv --profile release shell --no-tui -- \
  cargo chef cook \
  --release \
  -p universal-inbox-web \
  --recipe-path recipe.json \
  --target wasm32-unknown-unknown \
  --no-build \
  && devenv --profile release shell --no-tui -- just web build-release

FROM base as dep-api-builder
COPY .common-rust.justfile .common-rust.justfile
COPY api/.justfile api/.justfile
COPY --from=planner /app/recipe.json recipe.json
# Only dependencies will be compiled as cargo chef has modfied main.rs and lib.rs to be empty
RUN devenv --profile release shell --no-tui -- \
  cargo chef cook \
  --release \
  -p universal-inbox-api \
  --recipe-path recipe.json \
  --no-build \
  && devenv --profile release shell --no-tui -- just api build-release

FROM dep-web-builder as release-web-builder
ARG VERSION
ENV VERSION=${VERSION}
COPY Cargo.toml Cargo.lock ./
COPY web/Cargo.toml web/Cargo.toml
COPY src src
COPY web web
RUN devenv --profile release shell --no-tui -- just web build-assets \
  && devenv --profile release shell --no-tui -- just web build-release \
  && devenv --profile release shell --no-tui -- just web compress

FROM dep-api-builder as release-api-builder
ARG VERSION
ENV VERSION=${VERSION}
COPY Cargo.toml Cargo.lock ./
COPY api/Cargo.toml api/Cargo.toml
COPY src src
COPY crates crates
COPY api api
RUN devenv --profile release shell --no-tui -- just api build-release

FROM debian:trixie-slim as runtime
ARG VERSION
ENV VERSION=${VERSION}
WORKDIR /app
RUN mkdir /data
COPY docker/universal-inbox-entrypoint universal-inbox-entrypoint
COPY --from=release-api-builder /app/target/release/universal-inbox-api universal-inbox
# The binary is linked against the Nix glibc and libraries: point it at the system
# loader, and fail the build here when it needs a newer glibc than Debian's.
# hadolint ignore=DL3008
RUN apt-get update \
  && apt-get upgrade -y \
  && apt-get install -y --no-install-recommends ca-certificates patchelf curl \
  && patchelf --set-interpreter /usr/bin/ld.so universal-inbox \
  && apt-get purge -y patchelf \
  && rm -rf /var/lib/apt/lists/* \
  && ./universal-inbox --help > /dev/null
COPY --from=release-api-builder /app/api/config/default.toml config/default.toml
COPY --from=release-api-builder /app/api/config/prod.toml config/prod.toml
COPY --from=release-api-builder /app/api/migrations migrations
COPY --from=tools /usr/local/cargo/bin/sqlx /usr/local/bin/sqlx
COPY --from=release-web-builder /app/web/public/ statics
ENV CONFIG_FILE /app/config/prod.toml
ENV UNIVERSAL_INBOX__APPLICATION__VERSION=${VERSION}
# Create non-root user owning /app (writable by the entrypoint, which rewrites
# /app/config/prod.toml at startup) and /data (intended writable volume mount).
RUN groupadd -r -g 10001 ui \
  && useradd -r -u 10001 -g ui -d /app -s /usr/sbin/nologin ui \
  && chown -R ui:ui /app /data
USER 10001:10001
ENTRYPOINT ["/app/universal-inbox-entrypoint"]
CMD ["serve"]
