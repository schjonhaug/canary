# Build stage for Rust
FROM rust:1.97.1-slim-bookworm AS rust-builder

WORKDIR /app

# Install build dependencies
RUN apt-get update && apt-get install -y \
    pkg-config \
    curl \
    && rm -rf /var/lib/apt/lists/*

# Copy manifests
COPY Cargo.toml Cargo.lock ./
COPY vendor ./vendor

# Copy source code
COPY src ./src
COPY migrations ./migrations
COPY locales ./locales

# Build the application
RUN cargo build --release

# Runtime stage
FROM debian:bookworm-slim

WORKDIR /app

# Install runtime dependencies and pull in Debian security fixes for the
# base image's own packages, so a fixed CVE never waits on a new base tag.
RUN apt-get update && apt-get upgrade -y \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*

# Copy the Rust binary from builder stage
COPY --from=rust-builder /app/target/release/canary /app/canary

# Migrations and application artifacts remain read-only to the runtime user.
# Force world-readable copies so a 0600 build-context file cannot skip startup.
COPY --from=rust-builder /app/migrations /app/migrations
RUN chmod -R a+rX /app/migrations

# Create a dedicated runtime user with owner-only application data.
RUN groupadd --gid 1000 canary \
    && useradd --uid 1000 --gid canary --create-home --shell /usr/sbin/nologin canary \
    && mkdir -p /app/data /app/logs \
    && chown canary:canary /app/data /app/logs \
    && chmod 700 /app/data /app/logs

USER canary

# Expose port
EXPOSE 3000

# Run the application
CMD ["./canary"]
