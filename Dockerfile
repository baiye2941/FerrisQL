FROM rust:slim-bookworm AS builder

WORKDIR /app

COPY Cargo.toml Cargo.lock rust-toolchain.toml ./
COPY crates/core/Cargo.toml crates/core/Cargo.toml
COPY crates/server/Cargo.toml crates/server/Cargo.toml
COPY xtask/Cargo.toml xtask/Cargo.toml

RUN mkdir -p crates/core/src crates/server/src xtask/src \
    && printf 'pub fn placeholder() {}\n' > crates/core/src/lib.rs \
    && printf 'fn main() {}\n' > crates/server/src/main.rs \
    && printf 'fn main() {}\n' > xtask/src/main.rs \
    && cargo build --locked --release --package ferrisql-server \
    && cargo clean --release --workspace --locked \
    && rm -rf crates xtask

COPY crates ./crates
COPY xtask ./xtask

RUN cargo build --locked --release --package ferrisql-server

FROM debian:bookworm-slim

# 安装 CA 根证书
RUN apt-get update \
    && apt-get install --no-install-recommends -y ca-certificates \
    && rm -rf /var/lib/apt/lists/* \
    && groupadd --system --gid 10001 ferrisql \
    && useradd --system --uid 10001 --gid ferrisql --no-create-home --shell /usr/sbin/nologin ferrisql

COPY --from=builder /app/target/release/ferrisql-server /usr/local/bin/ferrisql-server

USER ferrisql

EXPOSE 3000

CMD ["ferrisql-server"]
