# syntax=docker/dockerfile:1
# Ephemeral Debian runtime image for Recodeing remote agents (`fly`, `ssh_docker`, `hosted_fleet`).
# Build: docker build -t recode-orb:latest -f packaging/orb/Dockerfile .

FROM rust:1.92-bookworm AS builder
WORKDIR /src
COPY . .
RUN cargo build --release -p recode --bin recode

FROM debian:bookworm-slim
RUN apt-get update && apt-get install -y --no-install-recommends \
    ca-certificates \
    curl \
    git \
    jq \
    python3 \
    ripgrep \
  && rm -rf /var/lib/apt/lists/* \
  && useradd -m -u 1000 -s /bin/bash orb

COPY --from=builder /src/target/release/recode /usr/local/bin/recode
USER orb
WORKDIR /home/orb/workspace
ENV GIT_TERMINAL_PROMPT=0
# No entrypoint: a remote agent starts a script here (crates/recode-server/src/orb_ssh_command.rs).
CMD ["recode", "--doctor"]
