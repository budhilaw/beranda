# syntax=docker/dockerfile:1
# Pinned so a rebuild can't silently pick up a different toolchain. To move forward:
#   docker buildx imagetools inspect rust:1-alpine
FROM rust:1-alpine@sha256:18f976945a72e7862f00f6aa3b3c96e4abb0db4316dbb098498b0eb1b936c915 AS build
RUN apk add --no-cache musl-dev
WORKDIR /src

# Dependencies first, so editing the site's own code doesn't rebuild them.
COPY Cargo.toml Cargo.lock ./
RUN mkdir src && echo 'fn main() {}' > src/main.rs && cargo build --release --locked && rm -rf src

COPY . .
RUN touch src/main.rs src/lib.rs && cargo build --release --locked \
    && mkdir -p /out/data && cp target/release/beranda /out/beranda

# Nothing but the binary: no shell, no package manager, no libc.
FROM scratch
COPY --from=build /out/beranda /beranda
COPY --from=build --chown=65532:65532 /out/data /data
USER 65532:65532
ENV BERANDA_ADDR=0.0.0.0:8080 \
    BERANDA_DATA=/data
VOLUME /data
EXPOSE 8080
HEALTHCHECK --interval=30s --timeout=4s --start-period=3s CMD ["/beranda", "healthcheck"]
ENTRYPOINT ["/beranda"]
