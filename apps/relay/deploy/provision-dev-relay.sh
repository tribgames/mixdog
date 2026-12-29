#!/usr/bin/env bash
# One-time provisioning of the isolated Mixdog DEVELOPMENT relay on the VPS (Ubuntu 22.04+, run as root).
#
# Usage (run ON the VPS once):
#   bash provision-dev-relay.sh [dev.192-255-139-161.sslip.io] [8443]
#
# Creates:
#   - system user/group: mixdog-relay-dev
#   - install dir:       /opt/mixdog-relay-dev (seeded read-only from upload or /opt/mixdog-relay)
#   - data dir:          /var/lib/mixdog-relay-dev
#   - certbot tree:      /etc/letsencrypt-mixdog-dev (its own; production's /etc/letsencrypt is not touched)
#   - TLS store:         /etc/mixdog-relay-dev/tls/{fullchain.pem,privkey.pem} (copies of that tree's certificate, which also
#                        names page.<domain> where the issuer gives it: run this script again to ask anew)
#   - renewal:           mixdog-relay-dev-cert.timer and the tree's own deploy hook
#   - systemd unit:      /etc/systemd/system/mixdog-relay-dev.service (listens on :8443)
#   - firewall rule:     ufw allow <PORT>/tcp comment mixdog-relay-dev (when ufw is active)
#
# Owner notes:
#   - No TURN, native push, or feedback mail is configured on the dev relay.
#   - The PC's remote identity is shared between relays: do not rotate remote access while on the
#     dev relay, and expect production-paired phones to show the PC offline meanwhile.
#   - Pair phones to the dev relay with the full device link (https://<domain>:<port>/d/<deviceId>/...),
#     not the 6-digit code (the released mobile app redeems 6-digit codes against production).
#   - To revert the desktop back to production: run deploy:local with -UseProductionRelay (clears
#     per-user MIXDOG_RELAY_URL).
#   - To remove everything this script creates on the VPS (as root):
#       systemctl disable --now mixdog-relay-dev.service mixdog-relay-dev-cert.timer
#       rm -f /etc/systemd/system/mixdog-relay-dev.service /etc/systemd/system/mixdog-relay-dev-cert.service /etc/systemd/system/mixdog-relay-dev-cert.timer
#       systemctl daemon-reload
#       ufw delete allow 8443/tcp   # when ufw is active (replace 8443 if a custom port was used)
#       rm -rf /opt/mixdog-relay-dev /var/lib/mixdog-relay-dev /etc/mixdog-relay-dev \
#              /etc/letsencrypt-mixdog-dev /var/lib/letsencrypt-mixdog-dev /var/log/letsencrypt-mixdog-dev \
#              /run/mixdog-relay-dev-deploy.lock
#       userdel mixdog-relay-dev
set -euo pipefail

DOMAIN="${1:-dev.192-255-139-161.sslip.io}"
PORT="${2:-8443}"
PRODUCTION_DOMAIN="192-255-139-161.sslip.io"
INSTALL_DIR=/opt/mixdog-relay-dev
DATA_DIR=/var/lib/mixdog-relay-dev
TLS_DIR=/etc/mixdog-relay-dev/tls
SERVICE_USER=mixdog-relay-dev
SERVICE_NAME=mixdog-relay-dev

[[ "$(id -u)" = 0 ]] || {
	echo "[provision-dev] must run as root" >&2
	exit 1
}
[[ "$DOMAIN" =~ ^[A-Za-z0-9.-]+$ ]] || {
	echo "[provision-dev] invalid domain: $DOMAIN" >&2
	exit 1
}
[[ "$PORT" =~ ^[0-9]+$ ]] && ((PORT >= 1024 && PORT <= 65535)) || {
	echo "[provision-dev] port must be an unprivileged integer in 1024..65535 (got $PORT)" >&2
	exit 1
}
LOWER_DOMAIN="$(printf '%s' "$DOMAIN" | tr '[:upper:]' '[:lower:]')"
LOWER_ENV_PROD="$(printf '%s' "${RELAY_DOMAIN:-}" | tr '[:upper:]' '[:lower:]')"
if [[ "$LOWER_DOMAIN" = "$PRODUCTION_DOMAIN" ]] || [[ -n "$LOWER_ENV_PROD" && "$LOWER_DOMAIN" = "$LOWER_ENV_PROD" ]]; then
	echo "[provision-dev] refusing to provision production domain '$DOMAIN' as the dev relay" >&2
	exit 1
fi

SCRIPT_DIR="$(cd "$(dirname "$0")" && pwd)"
UNIT_TEMPLATE="$SCRIPT_DIR/mixdog-relay-dev.service"
[[ -f "$UNIT_TEMPLATE" ]] || {
	echo "[provision-dev] missing unit template: $UNIT_TEMPLATE" >&2
	exit 1
}

id -u "$SERVICE_USER" >/dev/null 2>&1 || useradd --system --home "$DATA_DIR" --shell /usr/sbin/nologin "$SERVICE_USER"
mkdir -p "$INSTALL_DIR" "$DATA_DIR" "$TLS_DIR"
chown -R "${SERVICE_USER}:${SERVICE_USER}" "$DATA_DIR"
chmod 0700 "$DATA_DIR"
chown "root:${SERVICE_USER}" "$TLS_DIR"
chmod 0750 "$TLS_DIR"

# Seed initial binary and renderer so the dev service can start immediately before the first
# deploy:vps / deploy:fast run. Reads from production are strictly read-only copies.
SRC_PARENT="$(cd "$SCRIPT_DIR/.." && pwd)"
if [[ ! -x "$INSTALL_DIR/mixdog-relay" ]]; then
	if [[ -f "$SRC_PARENT/mixdog-relay" ]]; then
		install -m 0755 -o root -g root "$SRC_PARENT/mixdog-relay" "$INSTALL_DIR/mixdog-relay"
	elif [[ -x /opt/mixdog-relay/mixdog-relay ]]; then
		install -m 0755 -o root -g root /opt/mixdog-relay/mixdog-relay "$INSTALL_DIR/mixdog-relay"
	else
		echo "[provision-dev] no mixdog-relay binary found in $SRC_PARENT or /opt/mixdog-relay" >&2
		exit 1
	fi
fi
if [[ ! -f "$INSTALL_DIR/renderer/index.html" ]]; then
	if [[ -f "$SRC_PARENT/renderer/index.html" ]]; then
		cp -r "$SRC_PARENT/renderer" "$INSTALL_DIR/renderer"
	elif [[ -f /opt/mixdog-relay/renderer/index.html ]]; then
		cp -r /opt/mixdog-relay/renderer "$INSTALL_DIR/renderer"
	fi
fi
if [[ "$SCRIPT_DIR" != "$INSTALL_DIR/deploy" ]]; then
	rm -rf "$INSTALL_DIR/deploy"
	cp -r "$SCRIPT_DIR" "$INSTALL_DIR/deploy"
fi

# The dev certificate lives in a certbot tree of its own. certbot runs every hook under
# /etc/letsencrypt/renewal-hooks/deploy for each certificate it renews there, and production's hook
# restarts the production relay: a dev certificate in that tree would restart production on its renewals.
LE_CONFIG=/etc/letsencrypt-mixdog-dev
LE_WORK=/var/lib/letsencrypt-mixdog-dev
LE_LOGS=/var/log/letsencrypt-mixdog-dev
LE_LIVE="$LE_CONFIG/live/$DOMAIN"
certbot_dev() {
	certbot "$@" --config-dir "$LE_CONFIG" --work-dir "$LE_WORK" --logs-dir "$LE_LOGS"
}
if [[ ! -d "$LE_LIVE" ]]; then
	command -v certbot >/dev/null 2>&1 || apt-get install -y certbot
	certbot_dev certonly --standalone --non-interactive --agree-tos --register-unsafely-without-email -d "$DOMAIN"
fi
# shellcheck source-path=SCRIPTDIR
# shellcheck source=page-host.sh
source "$SCRIPT_DIR/page-host.sh"
PAGE_HOST=""
if add_page_host "$LE_LIVE" "$DOMAIN" certbot_dev; then PAGE_HOST="page.$DOMAIN"; fi

# The service reads copies under /etc/mixdog-relay-dev/tls and needs no access to any certbot tree.
mkdir -p "$LE_CONFIG/renewal-hooks/deploy"
cat >"$LE_CONFIG/renewal-hooks/deploy/$SERVICE_NAME" <<HOOK
#!/bin/sh
set -e
install -m 0640 -o root -g "$SERVICE_USER" "$LE_LIVE/fullchain.pem" "$TLS_DIR/fullchain.pem"
install -m 0640 -o root -g "$SERVICE_USER" "$LE_LIVE/privkey.pem" "$TLS_DIR/privkey.pem"
systemctl try-restart "$SERVICE_NAME"
HOOK
chmod 0755 "$LE_CONFIG/renewal-hooks/deploy/$SERVICE_NAME"
install -m 0640 -o root -g "$SERVICE_USER" "$LE_LIVE/fullchain.pem" "$TLS_DIR/fullchain.pem"
install -m 0640 -o root -g "$SERVICE_USER" "$LE_LIVE/privkey.pem" "$TLS_DIR/privkey.pem"

# certbot's own timer renews /etc/letsencrypt only.
cat >"/etc/systemd/system/${SERVICE_NAME}-cert.service" <<UNIT
[Unit]
Description=Renew the Mixdog development relay certificate

[Service]
Type=oneshot
ExecStart=$(command -v certbot) renew --quiet --config-dir $LE_CONFIG --work-dir $LE_WORK --logs-dir $LE_LOGS
UNIT
cat >"/etc/systemd/system/${SERVICE_NAME}-cert.timer" <<UNIT
[Unit]
Description=Renew the Mixdog development relay certificate twice a day

[Timer]
OnCalendar=*-*-* 03,15:17:00
RandomizedDelaySec=1h
Persistent=true

[Install]
WantedBy=timers.target
UNIT

sed -e "s/DEV_RELAY_PORT/${PORT}/g" -e "s/PAGE_DOMAIN/${PAGE_HOST}/g" "$UNIT_TEMPLATE" >"/etc/systemd/system/${SERVICE_NAME}.service"
systemctl daemon-reload
systemctl enable --now "${SERVICE_NAME}-cert.timer"
systemctl enable "$SERVICE_NAME"
systemctl restart "$SERVICE_NAME"

if command -v ufw >/dev/null 2>&1 && ufw status | grep -q '^Status: active'; then
	ufw allow "${PORT}/tcp" comment "$SERVICE_NAME"
fi

sleep 1
systemctl is-active --quiet "$SERVICE_NAME"
curl --fail --silent --show-error --resolve "${DOMAIN}:${PORT}:127.0.0.1" "https://${DOMAIN}:${PORT}/healthz" | grep -q '"status":"ok"'
echo "[provision-dev] dev relay live: https://${DOMAIN}:${PORT}/healthz  (desktop: wss://${DOMAIN}:${PORT})"
