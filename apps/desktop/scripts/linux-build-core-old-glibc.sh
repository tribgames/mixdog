#!/bin/bash
# Runs inside quay.io/pypa/manylinux_2_28_<arch> (glibc 2.28) with the repo at /w, once per Linux leg of
# .github/workflows/mixdogd-build.yml (the only caller). Builds every program of the leg for the host arch into /w/out, in
# one container and one target directory so the crates they share compile once:
#   mixdogd (mixdog-cli) and mixdog-askpass   the core and its ssh helper (the desktop packages and the npm package)
#   mixdog (mixdog-entry)                      the terminal program (the npm package)
#   mixdog-relay                               only with MIXDOG_BUILD_RELAY=1 (the web relay the production box runs)
# so the packaged app's glibc floor is 2.28 instead of the CI runner's glibc. The Google OAuth client secrets, when the
# caller passes them, are read by the crate's build script; the relay is built without them.
# Each program has a cargo invocation of its own, so the features a binary is built with are the ones it always had; the
# workspace-hack crate keeps the shared dependencies' features equal, so the second and third build reuse them.
# The registry and git directories of cargo may be mounted at /root/.cargo/registry and /root/.cargo/git; they are made
# readable by the runner user before the container ends.
#
# The same script cross-builds in the image of linux-cross-arm64.Dockerfile (an x86_64 image whose compilers target arm64
# with a glibc 2.28 sysroot; it sets CARGO_BUILD_TARGET and the target's compiler variables): the programs are the
# target's, built at the speed of the machine that runs the container.
set -euo pipefail
toolchain=$(sed -n 's/^[[:space:]]*channel[[:space:]]*=[[:space:]]*"\([^"]*\)".*/\1/p' /w/rust-toolchain.toml | head -n 1)
if [ -z "$toolchain" ]; then
	echo "could not read toolchain channel from /w/rust-toolchain.toml" >&2
	exit 1
fi
export PATH=$HOME/.cargo/bin:$PATH
if [ -n "${MIXDOG_PREPARED_TOOLCHAIN:-}" ]; then
	if [ "$MIXDOG_PREPARED_TOOLCHAIN" != "$toolchain" ]; then
		echo "prepared image toolchain $MIXDOG_PREPARED_TOOLCHAIN does not match /w/rust-toolchain.toml ($toolchain)" >&2
		exit 1
	fi
	if command -v dnf >/dev/null; then
		command -v cmake >/dev/null
		command -v pkg-config >/dev/null
	fi
else
	if command -v dnf >/dev/null; then dnf install -y cmake pkgconf-pkg-config; fi
	curl -fsSL -o /tmp/rustup-init.sh https://sh.rustup.rs
	sh /tmp/rustup-init.sh -y --profile minimal --default-toolchain "$toolchain"
	rm -f /tmp/rustup-init.sh
fi
actual_rustc=$(rustc --version | awk '{print $2}')
if [ "$actual_rustc" != "$toolchain" ]; then
	echo "container rustc is $actual_rustc, expected $toolchain" >&2
	exit 1
fi
arch=$(uname -m)
release=/tmp/target/release
if [ -n "${CARGO_BUILD_TARGET:-}" ]; then
	if [ -n "${MIXDOG_PREPARED_TOOLCHAIN:-}" ]; then
		installed_targets=$(rustup target list --installed)
		grep -Fxq "$CARGO_BUILD_TARGET" <<<"$installed_targets"
	else
		rustup target add "$CARGO_BUILD_TARGET"
	fi
	arch=${CARGO_BUILD_TARGET%%-*}
	release=/tmp/target/$CARGO_BUILD_TARGET/release
fi
export RUSTFLAGS="-C link-arg=-Wl,--build-id=sha1"
export CARGO_TARGET_DIR=/tmp/target
export __CARGO_TEMPORARY_BUILD_DIR_NEW_LAYOUT_OPT_OUT=1
# The project's own machine mounts a build folder it keeps at /tmp/target and names the container image; empty it only when
# the image or rustc changes (cargo already rebuilds what Cargo.lock changed).
if [ -n "${MIXDOG_BUILD_STAMP:-}" ]; then
	stamp="$MIXDOG_BUILD_STAMP $(rustc --version)"
	if [ "$(cat /tmp/target/.build-stamp 2>/dev/null)" != "$stamp" ]; then find /tmp/target -mindepth 1 -delete; fi
	printf '%s' "$stamp" >/tmp/target/.build-stamp
fi
# The prebuilt static libvpx is published per Ubuntu release, which this container is not: the oldest one is named.
# A symbol it needed past glibc 2.28 would fail the link here.
case "$arch" in
x86_64) export LIBVPX_TARGET=ubuntu-22.04_x86_64 ;;
aarch64) export LIBVPX_TARGET=ubuntu-22.04_arm64 ;;
esac
# CI leaves both unset. scripts/deploy-remote.ps1 -LocalRelayBuild sets MIXDOG_OUT_DIR (so the repo mounts read-only)
# and MIXDOG_RELAY_ONLY=1 (it ships nothing but the relay, so the core and the terminal program are not compiled).
out=${MIXDOG_OUT_DIR:-/w/out}
mkdir -p "$out"
manifest=/w/native/core/Cargo.toml
if [ "${MIXDOG_RELAY_ONLY:-}" != "1" ]; then
	cargo build --locked --release --manifest-path "$manifest" -p mixdog-cli --bin mixdogd -p mixdog-askpass --bin mixdog-askpass
	cargo build --locked --release --manifest-path "$manifest" -p mixdog-entry --bin mixdog
	cargo build --locked --release --manifest-path /w/scripts/rust-core/tree-helper/Cargo.toml
	cp "$release/mixdogd" "$release/mixdog-askpass" "$release/mixdog" "$release/treerun" "$out/"
fi
if [ "${MIXDOG_BUILD_RELAY:-}" = "1" ]; then
	# The relay's own profile: it unwinds (native/core/Cargo.toml `release-relay`).
	env -u MIXDOG_GOOGLE_OAUTH_CLIENT_ID -u MIXDOG_GOOGLE_OAUTH_CLIENT_SECRET \
		cargo build --locked --profile release-relay --manifest-path "$manifest" -p mixdog-relay --bin mixdog-relay
	cp "${release%/release}/release-relay/mixdog-relay" "$out/"
fi
# The cache directories belong to root here; the runner user saves them.
chmod -R a+rwX /root/.cargo/registry /root/.cargo/git 2>/dev/null || true
ls -l "$out"
