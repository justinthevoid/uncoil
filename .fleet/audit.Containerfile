# cargo-audit for Fleet, pinned (the Actions workflow installed the latest release).
FROM docker.io/library/rust:1.100.1-trixie
ARG CARGO_AUDIT=0.23.0
ARG CARGO_AUDIT_SHA256=b77993532b253fcbf550996d7716465ec3d734d4e74e7f87bfb65a19add0fb59
RUN set -eu; \
    name="cargo-audit-x86_64-unknown-linux-gnu-v${CARGO_AUDIT}"; \
    curl -fsSL -o /tmp/ca.tgz "https://github.com/rustsec/rustsec/releases/download/cargo-audit%2Fv${CARGO_AUDIT}/${name}.tgz"; \
    echo "${CARGO_AUDIT_SHA256}  /tmp/ca.tgz" | sha256sum -c -; \
    tar -xzf /tmp/ca.tgz -C /tmp; \
    install -m 0755 "/tmp/${name}/cargo-audit" /usr/local/cargo/bin/cargo-audit; \
    rm -rf /tmp/ca.tgz "/tmp/${name}"; \
    cargo audit --version
