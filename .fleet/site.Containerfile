# Site build for Fleet: Node 26 and Bun 1.4.4, as in .github/workflows/ci.yml (site job).
FROM docker.io/oven/bun:1.4.4 AS bun
FROM docker.io/library/node:26.14.0-trixie-slim
COPY --from=bun /usr/local/bin/bun /usr/local/bin/bun
RUN ln -s /usr/local/bin/bun /usr/local/bin/bunx
