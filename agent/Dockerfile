# The agent image: strace, curl for raw calls, python3 for workloads and their checks, and
# ck-agent built from this directory.
# Built by commonkernel's launcher with this directory as the context; the image tag is a hash
# of these files, so editing the agent rebuilds it.
FROM rust:1.97-alpine AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
RUN cargo build --release --locked

FROM alpine:3.20
# node and Claude Code for the shell tool (`claude -p`): it calls the model through the proxy
# like ck-agent does (ANTHROPIC_BASE_URL), so every turn is recorded and priced. git for it
# to work in; ripgrep from apk because the bundled one isn't built for musl.
RUN apk add --no-cache strace curl ca-certificates python3 jq git nodejs npm ripgrep \
    && npm install -g @anthropic-ai/claude-code@2.1.305 \
    && npm cache clean --force
ENV USE_BUILTIN_RIPGREP=0
COPY --from=build /src/target/release/ck-agent /usr/local/bin/ck-agent
WORKDIR /work
