FROM rust:1.101-bookworm AS builder

WORKDIR /app

COPY Cargo.toml Cargo.lock ./
COPY crates ./crates

# Библиотеки и target хранятся между сборками на этом компьютере.
# touch: cargo сравнивает время файлов, и без него мог бы не заметить откат на старый код.
RUN --mount=type=cache,id=rumary-cargo-registry,target=/usr/local/cargo/registry \
    --mount=type=cache,id=rumary-api-target,target=/app/target,sharing=locked \
    find crates -name '*.rs' -exec touch {} + \
    && cargo build --release --locked -p rumary-api \
    && cp target/release/rumary-api /usr/local/bin/rumary-api

FROM debian:bookworm-slim

RUN apt-get update \
    && apt-get install -y --no-install-recommends ca-certificates \
    && rm -rf /var/lib/apt/lists/*

WORKDIR /app

COPY --from=builder /usr/local/bin/rumary-api /usr/local/bin/rumary-api

# Хранилище файлов: том наследует владельца папки, а API работает от nobody.
RUN install -d -o nobody -g nogroup /var/lib/rumary/instances /var/lib/rumary/instances/import
VOLUME /var/lib/rumary/instances

EXPOSE 3000

CMD ["rumary-api"]

USER nobody
