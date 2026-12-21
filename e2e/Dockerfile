# Playwright e2e for the console, run only inside a locked-down container (see e2e/run.sh).
# Builds the Rust server for Linux, runs it on the mock engine (no keys) and drives the
# real frontend with Chromium. SERVER=bun at run time uses the Bun server instead.
FROM rust:1-bookworm AS build
WORKDIR /app
COPY Cargo.toml Cargo.lock ./
# Build the dependencies once with a stub main, then drop every trace of the stub so
# the real sources are compiled (COPY keeps host mtimes, which cargo would call fresh).
RUN mkdir -p src/bin && echo 'fn main() {}' > src/main.rs && echo 'fn main() {}' > src/bin/host.rs && touch src/lib.rs && cargo build --release     && rm -rf src target/release/agent-console* target/release/deps/agent_console* target/release/deps/libagent_console* target/release/.fingerprint/agent-console-* target/release/deps/host-* target/release/.fingerprint/host-*
COPY build.rs ./
COPY src ./src
RUN touch src/lib.rs src/main.rs src/bin/host.rs && cargo build --release && ls -la target/release/agent-console target/release/agent-console-host

FROM oven/bun:1.4.4 AS bun
FROM mcr.microsoft.com/playwright:v1.49.1-noble

COPY --from=bun /usr/local/bin/bun /usr/local/bin/bun
COPY --from=build /app/target/release/agent-console /usr/local/bin/agent-console
COPY --from=build /app/target/release/agent-console-host /usr/local/bin/agent-console-host

WORKDIR /app
COPY package.json bun.lock ./
RUN bun install --frozen-lockfile
COPY server ./server
COPY static ./static
COPY e2e ./e2e
RUN chmod +x e2e/fake-gh.sh e2e/fake-codex.sh

ENV SERVER=rust \
    ENGINES=mock \
    STATE_DIR=/tmp/state \
    PROJECTS_DIR=/tmp/projects \
    STATIC_DIR=/app/static \
    PORT=4810 \
    GH_BIN=/app/e2e/fake-gh.sh \
    HOST=127.0.0.1 \
    MOCK_STEP_MS=8 \
    HOME=/tmp/home \
    PLAYWRIGHT_BROWSERS_PATH=/ms-playwright

CMD ["bash", "e2e/run-inside.sh"]
