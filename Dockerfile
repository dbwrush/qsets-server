# Build the server, then copy it into a small runtime image.
FROM rust:1-bookworm AS build
WORKDIR /src
COPY Cargo.toml Cargo.lock ./
COPY src ./src
COPY templates ./templates
COPY migrations ./migrations
RUN cargo build --release

FROM debian:bookworm-slim
RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates curl \
    && rm -rf /var/lib/apt/lists/* \
    && useradd --system --home /app --shell /usr/sbin/nologin qsets
WORKDIR /app
COPY --from=build /src/target/release/qsets-server /app/qsets-server
COPY static ./static
ENV APP_ENV=production \
    BIND_ADDR=0.0.0.0:3000 \
    STATIC_DIR=/app/static
USER qsets
EXPOSE 3000
HEALTHCHECK --interval=30s --timeout=5s --start-period=20s --retries=3 \
    CMD curl -fsS http://127.0.0.1:3000/api/health || exit 1
CMD ["/app/qsets-server"]
