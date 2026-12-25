FROM rust:1.99-bookworm AS builder

WORKDIR /app

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

RUN cargo build --release --locked -p rumary-api

FROM debian:bookworm-slim

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

COPY --from=builder /app/target/release/rumary-api /usr/local/bin/rumary-api

# Хранилище файлов: том наследует владельца папки, а API работает от nobody.
RUN install -d -o nobody -g nogroup /var/lib/rumary/instances /var/lib/rumary/instances/import
VOLUME /var/lib/rumary/instances

EXPOSE 3000

CMD ["rumary-api"]

USER nobody
