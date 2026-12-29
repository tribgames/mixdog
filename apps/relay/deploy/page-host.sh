# shellcheck shell=bash
# The page host of a relay (docs/remote-web-page.md §6): page.<relay domain>, the second name on the relay's one certificate.
# Sourced by deploy.sh, deploy-release.sh and provision-dev-relay.sh.

# covers_host <certificate> <host>
covers_host() {
	[[ -f "$1" ]] && openssl x509 -noout -checkhost "$2" -in "$1" | grep -q ' does match certificate'
}

# add_page_host <live directory> <relay domain> <certbot command>...
# Puts page.<relay domain> on the certificate. Fails, the certificate being as it was, when the issuer refuses: its limits are
# shared by every name under sslip.io. The caller then goes on without a page host. The renewal hooks stay out of it, since they
# restart the relay.
add_page_host() {
	local certificate="$1/fullchain.pem" domain="$2"
	shift 2
	covers_host "$certificate" "page.$domain" && return 0
	"$@" certonly --standalone --non-interactive --agree-tos --register-unsafely-without-email --no-directory-hooks \
		--cert-name "$domain" --expand -d "$domain" -d "page.$domain" &&
		covers_host "$certificate" "page.$domain" && return 0
	echo "[page-host] no certificate for page.$domain; the relay goes on without a page host" >&2
	return 1
}
