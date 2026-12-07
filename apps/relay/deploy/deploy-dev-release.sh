#!/usr/bin/env bash
# Atomic release activation for the isolated DEVELOPMENT relay ONLY.
# Shares no directory, lock, TLS store, data directory, or systemd unit with
# production (/opt/mixdog-relay, /var/lib/mixdog-relay, mixdog-relay.service).
set -Eeuo pipefail

DOMAIN="${1:?usage: deploy-dev-release.sh <dev-relay-domain> <port> <release-tag> [desktop-version]}"
PORT="${2:?usage: deploy-dev-release.sh <dev-relay-domain> <port> <release-tag> [desktop-version]}"
RELEASE_TAG="${3:?usage: deploy-dev-release.sh <dev-relay-domain> <port> <release-tag> [desktop-version]}"
DESKTOP_VERSION="${4:-}"

PRODUCTION_DOMAIN="192-255-139-161.sslip.io"
INSTALL_DIR=/opt/mixdog-relay-dev
DATA_DIR=/var/lib/mixdog-relay-dev
TLS_DIR=/etc/mixdog-relay-dev/tls
SERVICE_NAME=mixdog-relay-dev
LOCK_FILE=/run/mixdog-relay-dev-deploy.lock

[[ "$DOMAIN" =~ ^[A-Za-z0-9.-]+$ ]]
[[ "$PORT" =~ ^[0-9]+$ ]] && (( PORT >= 1 && PORT <= 65535 ))
[[ "$RELEASE_TAG" =~ ^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]]
[[ -z "$DESKTOP_VERSION" || "$DESKTOP_VERSION" =~ ^[0-9A-Za-z][0-9A-Za-z.+_-]{0,63}$ ]]
[[ "$(id -u)" = 0 ]]

LOWER_DOMAIN="$(printf '%s' "$DOMAIN" | tr '[:upper:]' '[:lower:]')"
LOWER_ENV_PROD="$(printf '%s' "${RELAY_DOMAIN:-}" | tr '[:upper:]' '[:lower:]')"
if [[ "$LOWER_DOMAIN" = "$PRODUCTION_DOMAIN" ]] || [[ -n "$LOWER_ENV_PROD" && "$LOWER_DOMAIN" = "$LOWER_ENV_PROD" ]]; then
	echo "[deploy-dev] refusing to deploy to production relay domain '$DOMAIN'" >&2
	exit 1
fi
if [[ "$PORT" = 443 ]]; then
	echo "[deploy-dev] refusing port 443 (reserved for production mixdog-relay)" >&2
	exit 1
fi

SRC_DIR="$(cd "$(dirname "$0")/.." && pwd)"
RELAY_BINARY="$INSTALL_DIR/mixdog-relay"
NEXT_DIR="${INSTALL_DIR}.next-${RELEASE_TAG}"
BACKUP_DIR="${INSTALL_DIR}.backup-${RELEASE_TAG}"

RENDERER_MODE="reused"
RENDERER_DELTA_DIR="$SRC_DIR/.cache/renderer-delta"
RENDERER_MANIFEST="$SRC_DIR/.cache/renderer-manifest.json"
if [[ -d "$RENDERER_DELTA_DIR" && -f "$RENDERER_MANIFEST" ]]; then
	RENDERER_BASE="$(sed -n 's/^  "base": "\([0-9a-f]\{64\}\)"$/\1/p' "$RENDERER_MANIFEST")"
	if [[ "$RENDERER_BASE" =~ ^[0-9a-f]{64}$ ]]; then
		RENDERER_MODE="delta"
	elif [[ -f "$SRC_DIR/renderer/index.html" ]]; then
		echo "[deploy-dev] ignoring cached renderer delta without base provenance; deploying full renderer" >&2
		RENDERER_MODE="full"
	else
		echo "[deploy-dev] cached renderer delta at $RENDERER_DELTA_DIR has no base provenance and upload has no renderer/" >&2
		exit 1
	fi
elif [[ -f "$SRC_DIR/renderer/index.html" ]]; then
	RENDERER_MODE="full"
fi

SWAP_STARTED=0
rollback_dev() {
	local status="${1:-$?}"
	trap - ERR INT TERM
	if [[ "$SWAP_STARTED" = 1 && -d "$BACKUP_DIR" ]]; then
		if ! systemctl stop "$SERVICE_NAME"; then
			echo "[deploy-dev] ROLLBACK FAILED: $SERVICE_NAME could not stop; both releases preserved" >&2
			exit 90
		fi
		if ! rm -rf -- "$INSTALL_DIR" || ! mv "$BACKUP_DIR" "$INSTALL_DIR"; then
			echo "[deploy-dev] ROLLBACK FAILED: previous release remains at $BACKUP_DIR" >&2
			exit 90
		fi
		if ! systemctl restart "$SERVICE_NAME" || ! systemctl is-active --quiet "$SERVICE_NAME"; then
			echo "[deploy-dev] ROLLBACK FAILED: $INSTALL_DIR restored but $SERVICE_NAME is not running" >&2
			exit 90
		fi
		echo "[deploy-dev] rolled back $SERVICE_NAME to previous release (deploy exited $status)" >&2
	fi
	rm -rf -- "$NEXT_DIR" || echo "[deploy-dev] could not remove staging directory $NEXT_DIR" >&2
	exit "$status"
}

exec 9>"$LOCK_FILE"
if ! flock -n 9; then
	echo "[deploy-dev] another dev relay release is already running; aborting" >&2
	exit 1
fi

cleanup_stale_dev_releases() {
	rm -rf \
		"${INSTALL_DIR}.rollback" \
		"${INSTALL_DIR}.previous" \
		"${INSTALL_DIR}.bak-"* \
		"${INSTALL_DIR}.backup-"* \
		"${INSTALL_DIR}.next-"*
}

if [[ ! -d "$INSTALL_DIR" || ! -f "$TLS_DIR/fullchain.pem" ]]; then
	echo "[deploy-dev] $INSTALL_DIR or $TLS_DIR/fullchain.pem is missing; run provision-dev-relay.sh once on the VPS first." >&2
	exit 1
fi

rm -rf "$NEXT_DIR" "$BACKUP_DIR"
trap 'rollback_dev "$?"' ERR
trap 'rollback_dev 130' INT
trap 'rollback_dev 143' TERM

mkdir -p "$NEXT_DIR"
if [[ -f "$SRC_DIR/mixdog-relay" ]]; then
	install -m 0755 -o root -g root "$SRC_DIR/mixdog-relay" "$NEXT_DIR/mixdog-relay"
elif [[ -x "$RELAY_BINARY" ]]; then
	install -m 0755 -o root -g root "$RELAY_BINARY" "$NEXT_DIR/mixdog-relay"
else
	echo "[deploy-dev] upload carries no mixdog-relay binary and $INSTALL_DIR has none to keep" >&2
	exit 1
fi
cp -r "$SRC_DIR/deploy" "$NEXT_DIR/"
if [[ -f "$INSTALL_DIR/mobile-release.json" ]]; then
	cp "$INSTALL_DIR/mobile-release.json" "$NEXT_DIR/"
fi
if [[ "$RENDERER_MODE" = "delta" ]]; then
	"$NEXT_DIR/mixdog-relay" renderer-delta --action=apply \
		"--base=$INSTALL_DIR/renderer" \
		"--delta=$RENDERER_DELTA_DIR" \
		"--manifest=$RENDERER_MANIFEST" \
		"--output=$NEXT_DIR/renderer" \
		--hardlink-base
elif [[ "$RENDERER_MODE" = "full" ]]; then
	cp -r "$SRC_DIR/renderer" "$NEXT_DIR/"
else
	test -f "$INSTALL_DIR/renderer/index.html"
	cp -al "$INSTALL_DIR/renderer" "$NEXT_DIR/"
fi
LOCAL_HASH="$(sha256sum "$NEXT_DIR/renderer/index.html" | awk '{print $1}')"

if [[ "$RENDERER_MODE" != "reused" && -z "$DESKTOP_VERSION" ]]; then
	echo "[deploy-dev] a renderer deploy needs the desktop version" >&2
	exit 1
fi
RELEASES_DIR="$NEXT_DIR/renderer-releases"
mkdir -p "$RELEASES_DIR"
if [[ -d "$INSTALL_DIR/renderer-releases" ]]; then
	cp -al "$INSTALL_DIR/renderer-releases/." "$RELEASES_DIR/"
fi
LEGACY_ARGS=()
if [[ ! -f "$INSTALL_DIR/renderer-releases/index.json" && -f "$INSTALL_DIR/renderer/index.html" ]]; then
	LEGACY_ARGS=("--legacy=$INSTALL_DIR/renderer")
fi
RELEASE_RESULT="$("$NEXT_DIR/mixdog-relay" renderer-releases --action=prepare \
	"--releases=$RELEASES_DIR" "--renderer=$NEXT_DIR/renderer" \
	"--desktop-version=$DESKTOP_VERSION" "--devices=$DATA_DIR/devices.json" \
	${LEGACY_ARGS[@]+"${LEGACY_ARGS[@]}"})"
RELEASE_ID="$(sed -n 's/.*[{,]"releaseId":"\([^"\\]*\)".*/\1/p' <<<"$RELEASE_RESULT")"
echo "[deploy-dev] renderer releases: $RELEASE_RESULT"

SWAP_STARTED=1
mv "$INSTALL_DIR" "$BACKUP_DIR"
mv "$NEXT_DIR" "$INSTALL_DIR"
systemctl restart "$SERVICE_NAME"

systemctl is-active --quiet "$SERVICE_NAME"
test "$(sha256sum "$INSTALL_DIR/renderer/index.html" | awk '{print $1}')" = "$LOCAL_HASH"
"$RELAY_BINARY" verify-release \
	"--origin=https://${DOMAIN}:${PORT}" "--address=127.0.0.1" \
	"--expected-index=$LOCAL_HASH" "--expected-release=$RELEASE_ID"

SWAP_STARTED=0
trap - ERR INT TERM
rm -rf "$BACKUP_DIR"
cleanup_stale_dev_releases
echo "[deploy-dev] activated $RELEASE_TAG on https://${DOMAIN}:${PORT} renderer=$LOCAL_HASH release=${RELEASE_ID:-none} mode=$RENDERER_MODE"
