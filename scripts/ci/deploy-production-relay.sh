#!/usr/bin/env bash
set -euo pipefail

[[ "$RELEASE_TAG" =~ ^v(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)\.(0|[1-9][0-9]*)$ ]]
[[ "$RELAY_PORT" =~ ^[0-9]+$ ]]
[[ "$ANDROID_URL" =~ ^https://github\.com/[A-Za-z0-9_.-]+/[A-Za-z0-9_.-]+/releases$ || "$ANDROID_URL" =~ ^https://github\.com/tribgames/mixdog/releases/download/mobile-v[0-9]+\.[0-9]+\.[0-9]+/[A-Za-z0-9_.-]+\.apk$ ]]
DESKTOP_VERSION="${RELEASE_TAG#v}"
ARCHIVE="/tmp/mixdog-relay-${RELEASE_TAG}.tar.gz"
REMOTE_DIR="/tmp/mixdog-relay-${RELEASE_TAG}"
tar -czf "$ARCHIVE" -C apps/relay .
scp -P "$RELAY_PORT" "$ARCHIVE" "$RELAY_USER@$RELAY_HOST:$ARCHIVE"
ssh -p "$RELAY_PORT" "$RELAY_USER@$RELAY_HOST" \
	"set -euo pipefail; rm -rf '$REMOTE_DIR'; mkdir -p '$REMOTE_DIR'; tar -xzf '$ARCHIVE' -C '$REMOTE_DIR'; bash '$REMOTE_DIR/deploy/deploy-release.sh' '$RELAY_DOMAIN' '$RELEASE_TAG' '$DESKTOP_VERSION' '$ANDROID_URL'; rm -rf '$REMOTE_DIR' '$ARCHIVE'"
EXPECTED=$(sha256sum apps/relay/renderer/index.html | awk '{print $1}')
ACTUAL=$(ssh -p "$RELAY_PORT" "$RELAY_USER@$RELAY_HOST" \
	"sha256sum /opt/mixdog-relay/renderer/index.html | awk '{print \$1}'")
test "$EXPECTED" = "$ACTUAL"
curl --fail --silent --show-error "https://$RELAY_DOMAIN/healthz" | grep -q '"status":"ok"'
app_page="$(curl --fail --silent --show-error "https://$RELAY_DOMAIN/app")"
grep -qF "href=\"$ANDROID_URL\"" <<<"$app_page"
