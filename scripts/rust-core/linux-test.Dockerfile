# The Linux test image: Rust 1.101.0 (rust-toolchain.toml) with Node 22 (the workflow's node-version) copied from the
# stock node image. Built and used by run-linux-tests.sh; nothing is installed from a package manager.
# Docker Hub has no stock image of 1.101.0, so rustup installs it over an older one.
FROM node:22-bookworm@sha256:7702d8aa4d5910871692af4480eb3ba86f23047a6417a44d857d06c95d060d3f AS node
FROM rust:1.99.1-bookworm@sha256:e6f2cff35d0f309acf8433b4f05878ed77092602c5065cc81801177da0bb3a9c
COPY --from=node /usr/local/bin/node /usr/local/bin/node
RUN rustup toolchain install 1.101.0 --profile minimal && rustup default 1.101.0 && rustc --version | grep -q '^rustc 1\.101\.0 '