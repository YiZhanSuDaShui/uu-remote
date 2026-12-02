# syntax=docker/dockerfile:1
# Headless NAS host: file transfer, terminal and port mapping; no remote desktop.
FROM ubuntu:24.04
ARG VERSION
LABEL org.opencontainers.image.description="Unofficial UU Remote Linux host, headless (file transfer, terminal, port mapping)" \
      org.opencontainers.image.licenses="GPL-3.0"
RUN --mount=type=bind,target=/packages,readonly \
    set -eu; \
    : "${VERSION:?Pass the release tag as VERSION}"; \
    package="uu-remote-linux-${VERSION}-x86_64-linux"; \
    cd /packages; \
    sha256sum -c "$package.tar.gz.sha256"; \
    tar -xzf "$package.tar.gz" -C /tmp; \
    apt-get update; \
    DEBIAN_FRONTEND=noninteractive apt-get install -y --no-install-recommends \
      ca-certificates curl bash libx11-6 libxext6 libxtst6 libxfixes3 libgtk-3-0; \
    install -m755 "/tmp/$package/uuremote-server" /usr/local/bin/uuremote-server; \
    rm -rf "/tmp/$package" /var/lib/apt/lists/*
# Credentials live in /config (keep it private); /data is what file transfer and the terminal see as home.
ENV UU_CONFIG=/config/config.json UU_DESKTOP_BACKEND=none UU_LOGIN_WINDOW=0 UU_AUDIO=0 RUST_LOG=info HOME=/data
VOLUME ["/config", "/data"]
WORKDIR /data
ENTRYPOINT ["uuremote-server"]
