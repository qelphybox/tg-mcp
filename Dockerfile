# syntax=docker/dockerfile:1
#
# Static musl binary on distroless/static, for linux/amd64 and linux/arm64 (#101).
# No emulation: the build stage runs on the builder's own platform and
# cross-compiles for the target one, with zig (through cargo-zigbuild) as the C
# compiler (bundled SQLite, mimalloc) and the linker for both targets.
#
# The `-stt` image (#59, ADR-0006) is this file with
# `--build-arg CARGO_FEATURES=stt`: whisper.cpp and libopus compiled in (cmake,
# zig's C++ for both targets), the same distroless/static final stage. The
# default build leaves CARGO_FEATURES empty and its stages as they were.

FROM --platform=$BUILDPLATFORM rust:1-slim-bookworm AS build
ARG TARGETARCH
# cargo-zigbuild 0.25.1 drops `-mfix-cortex-a53-843419`, which newer rustc passes when
# linking aarch64 and zig's clang rejects ("Unknown Clang option"); 0.24.0 broke arm64.
RUN apt-get update \
    && apt-get install -y --no-install-recommends python3-pip \
    && rm -rf /var/lib/apt/lists/* \
    && pip3 install --no-cache-dir --break-system-packages ziglang==0.15.2 cargo-zigbuild==0.25.1
RUN set -eu; \
    case "$TARGETARCH" in \
      amd64) triple=x86_64-unknown-linux-musl ;; \
      arm64) triple=aarch64-unknown-linux-musl ;; \
      *) echo "unsupported TARGETARCH: $TARGETARCH" >&2; exit 1 ;; \
    esac; \
    echo "$triple" > /triple; \
    rustup target add "$triple"
ARG CARGO_FEATURES=
# Only the -stt build compiles C++ with cmake (whisper.cpp, libopus). Their
# Rust bindings come pregenerated (no libclang): both targets are LP64 Linux.
RUN if [ -n "$CARGO_FEATURES" ]; then \
      apt-get update \
      && apt-get install -y --no-install-recommends cmake make \
      && rm -rf /var/lib/apt/lists/*; \
    fi
ENV WHISPER_DONT_GENERATE_BINDINGS=1
WORKDIR /src
COPY . .
# The Built-in app (ADR-0007) comes only as BuildKit secrets, never as ARGs
# (those show in `docker history` and provenance):
#   --secret id=tg_builtin_api_id,env=... --secret id=tg_builtin_api_hash,env=...
# Without them the binary has no Built-in app, as with `cargo build`.
# Pass TG_MCP_BUILTIN_APP=required with them (release builds do): it fails the
# build without them, and keeps layers cached with and without the secrets
# apart (secrets are not part of the cache key).
ARG TG_MCP_BUILTIN_APP=optional
# One cache per target architecture: a multi-platform build runs both of these
# steps at once on the builder's platform, and two cargos unpacking into one
# shared registry cache race ("failed to unpack package ... File exists").
RUN --mount=type=cache,id=cargo-registry-$TARGETARCH,target=/usr/local/cargo/registry \
    --mount=type=cache,id=cargo-target-$TARGETARCH,target=/src/target \
    --mount=type=secret,id=tg_builtin_api_id,env=TG_MCP_BUILTIN_API_ID \
    --mount=type=secret,id=tg_builtin_api_hash,env=TG_MCP_BUILTIN_API_HASH \
    set -eu; triple="$(cat /triple)"; \
    # ggml (whisper.cpp, -stt only) for a CPU family, never the builder's own:
    # amd64 at x86-64-v3 (AVX2, FMA, F16C: about 6× faster than its SSE2
    # default; the server refuses to start STT on a CPU without them), arm64
    # at its NEON baseline. whisper-rs-sys passes GGML_* to cmake; nothing
    # else reads them, so the default build is unchanged.
    export GGML_NATIVE=OFF; \
    if [ "$TARGETARCH" = amd64 ]; then \
      export GGML_AVX=ON GGML_AVX2=ON GGML_FMA=ON GGML_F16C=ON GGML_BMI2=ON; \
    fi; \
    if [ "$TG_MCP_BUILTIN_APP" = required ] \
       && { [ -z "${TG_MCP_BUILTIN_API_ID:-}" ] || [ -z "${TG_MCP_BUILTIN_API_HASH:-}" ]; }; then \
      echo "TG_MCP_BUILTIN_APP=required, but the tg_builtin_api_id / tg_builtin_api_hash secrets are missing" >&2; \
      exit 1; \
    fi; \
    cargo zigbuild --release --locked --target "$triple" \
      ${CARGO_FEATURES:+--features "$CARGO_FEATURES"} \
    && cp "target/$triple/release/tg-mcp" /tg-mcp \
    && mkdir /data-empty

FROM gcr.io/distroless/static-debian12:nonroot
COPY --from=build /tg-mcp /usr/local/bin/tg-mcp
# A fresh named volume copies this dir's ownership, so SQLite can write as nonroot.
# No VOLUME instruction: some hosting platforms reject images that declare one.
COPY --from=build --chown=65532:65532 /data-empty /data
# mimalloc commits its arenas eagerly by default: about 11 MB RSS at idle
# instead of 2. Committing on demand keeps it at glibc's level (#101).
# No TG_MCP_BIND: the server listens on the platform's PORT, else 8080 (#102).
ENV TG_MCP_DB_PATH=/data/tg-mcp.db \
    MIMALLOC_ARENA_EAGER_COMMIT=0
EXPOSE 8080
USER nonroot
ENTRYPOINT ["/usr/local/bin/tg-mcp"]
