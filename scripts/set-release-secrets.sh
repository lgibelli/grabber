#!/bin/bash
#
# Sets up the repository's `release` environment, which .github/workflows/release.yml
# signs with (docs/RELEASING.md): only main may deploy to it, a release waits
# for your approval, and its secrets are the signing credentials. It handles
# them, so run it yourself:
#
#   scripts/set-release-secrets.sh
#
# Reads the paths and ids from packaging/release.env (see release.env.example);
# the updater key's password comes from the login keychain (macOS may ask to
# let `security` read it). Needs gh (logged in), jq and openssl. Run it again
# whenever a credential changes: it replaces what's there.
#
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

die() { printf "\n\033[1;31mERROR:\033[0m %s\n" "$*" >&2; exit 1; }

[ -f packaging/release.env ] || die "no packaging/release.env (copy packaging/release.env.example)"
source packaging/release.env
REPO=$(sed -n 's|^repository = "https://github.com/\([^"]*\)"|\1|p' Cargo.toml | head -1)
REPO=${REPO%/}
[ -n "$REPO" ] || die "no GitHub repository in Cargo.toml"
for tool in gh jq openssl; do
    command -v "$tool" >/dev/null || die "$tool is not installed"
done
for var in TEAM_ID MACOS_CERT_CER MACOS_CERT_KEY ASC_KEY_JSON UPDATER_KEY UPDATER_KEY_PASSWORD_ITEM; do
    [ -n "${!var:-}" ] || die "$var is not set in packaging/release.env"
done
for file in "$MACOS_CERT_CER" "$MACOS_CERT_KEY" "$ASC_KEY_JSON" "$UPDATER_KEY"; do
    [ -f "$file" ] || die "no file $file"
done
API_KEY_ID=$(jq -r .key_id "$ASC_KEY_JSON")
API_ISSUER=$(jq -r .issuer_id "$ASC_KEY_JSON")
API_KEY_PATH=$(jq -r .key_filepath "$ASC_KEY_JSON")
API_KEY_PATH="${API_KEY_PATH/#\~/$HOME}"
[ -f "$API_KEY_PATH" ] || die "the API key file $API_KEY_PATH (key_filepath in $ASC_KEY_JSON) isn't there"
UPDATER_PASSWORD=$(security find-generic-password -s "$UPDATER_KEY_PASSWORD_ITEM" -w) \
    || die "can't read the keychain item $UPDATER_KEY_PASSWORD_ITEM"

tmp="$(mktemp -d)"
trap 'rm -rf "$tmp"' EXIT

# The updater key must be the one packaging/updater.pub trusts, and its
# password must open it: signing a file checks both.
key_id() { printf '%s' "$1" | base64 -d | sed -n 2p | base64 -d | xxd -p -s 2 -l 8; }
echo check > "$tmp/check"
CARGO_PACKAGER_SIGN_PRIVATE_KEY_PASSWORD="$UPDATER_PASSWORD" \
    cargo packager signer sign --private-key "$UPDATER_KEY" "$tmp/check" >/dev/null 2>&1 \
    || die "the updater key doesn't open with the password in $UPDATER_KEY_PASSWORD_ITEM"
[ "$(key_id "$(cat "$tmp/check.sig")")" = "$(key_id "$(cat packaging/updater.pub)")" ] \
    || die "$UPDATER_KEY isn't the key packaging/updater.pub trusts"

# The certificate and its private key must belong together.
openssl x509 -inform DER -in "$MACOS_CERT_CER" -out "$tmp/cert.pem" 2>/dev/null \
    || cp "$MACOS_CERT_CER" "$tmp/cert.pem"
grep -q "($TEAM_ID)" <<< "$(openssl x509 -in "$tmp/cert.pem" -noout -subject -nameopt utf8)" \
    || grep -q "OU *= *$TEAM_ID" <<< "$(openssl x509 -in "$tmp/cert.pem" -noout -subject)" \
    || die "$MACOS_CERT_CER isn't a certificate of team $TEAM_ID"
[ "$(openssl x509 -in "$tmp/cert.pem" -noout -pubkey)" = "$(openssl pkey -in "$MACOS_CERT_KEY" -pubout)" ] \
    || die "$MACOS_CERT_KEY isn't $MACOS_CERT_CER's private key"
# A leaf-only .p12 with legacy algorithms, which `security import` on the
# runner reads reliably. A fresh random password each time.
P12_PASSWORD="$(openssl rand -hex 24)"
openssl pkcs12 -export -inkey "$MACOS_CERT_KEY" -in "$tmp/cert.pem" -out "$tmp/cert.p12" \
    -keypbe PBE-SHA1-3DES -certpbe PBE-SHA1-3DES -macalg sha1 -passout "pass:$P12_PASSWORD"

echo "==> The release environment of $REPO: main only, your approval"
ME=$(gh api user --jq .id)
jq -n --argjson me "$ME" '{
    reviewers: [{type: "User", id: $me}],
    deployment_branch_policy: {protected_branches: false, custom_branch_policies: true}
}' | gh api -X PUT "repos/$REPO/environments/release" --input - >/dev/null
POLICIES=$(gh api "repos/$REPO/environments/release/deployment-branch-policies" --jq '.branch_policies[].name')
if ! grep -qx main <<< "$POLICIES"; then
    gh api -X POST "repos/$REPO/environments/release/deployment-branch-policies" \
        -f name=main -f type=branch >/dev/null
fi

echo "==> Its secrets and variable"
secret() { gh secret set "$1" --repo "$REPO" --env release; }
base64 < "$tmp/cert.p12" | tr -d '\n' | secret MACOS_CERT_P12_BASE64
printf '%s' "$P12_PASSWORD" | secret MACOS_CERT_PASSWORD
base64 < "$API_KEY_PATH" | tr -d '\n' | secret APPLE_API_KEY_B64
printf '%s' "$API_KEY_ID" | secret APPLE_API_KEY_ID
printf '%s' "$API_ISSUER" | secret APPLE_API_ISSUER
secret UPDATER_KEY < "$UPDATER_KEY"
printf '%s' "$UPDATER_PASSWORD" | secret UPDATER_KEY_PASSWORD
gh variable set APPLE_TEAM_ID --repo "$REPO" --env release --body "$TEAM_ID"

echo "==> Done. The release environment has:"
gh secret list --repo "$REPO" --env release | sed 's/^/   /'
gh variable list --repo "$REPO" --env release | sed 's/^/   /'
