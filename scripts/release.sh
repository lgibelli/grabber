#!/bin/bash
#
# Packages a release, for GitHub, the way MagnetCut's does (docs/RELEASING.md):
#
#   scripts/release.sh                       into target/release-files/:
#       Grabber_<version>_universal.dmg      the macOS app, universal, Developer ID
#                                            signed, notarized and stapled, in a disk
#                                            image notarized and stapled too
#       Grabber.dmg                          the same, a stable name for
#                                            .../releases/latest/download/
#       Grabber_<version>_universal.app.tar.gz   the macOS update
#       grabber_<version>_x64-setup.exe, ..._x64_en-US.msi        Windows
#       grabber_<version>_amd64.deb, ..._x86_64.AppImage          Linux
#                                            built by .github/workflows/release.yml
#                                            from the same commit (this starts the
#                                            run when there isn't one)
#       Grabber_x64-setup.exe, Grabber_x86_64.AppImage
#                                            stable names like Grabber.dmg's (the
#                                            feed uses the others)
#       *.sig                                each update's signature
#       latest.json                          what installed copies read
#       notes.md                             this version's CHANGELOG section
#   scripts/release.sh --unsigned            the same but for the signatures and
#                                            latest.json, on a Mac without the
#                                            updater's key; then, at the same commit,
#   scripts/release.sh --sign                on the Mac with the key, with
#                                            target/release-files copied there: signs
#                                            the updates and writes latest.json
#   scripts/release.sh --mac                 the macOS files alone, not signed as
#                                            updates: the release workflow's macOS job
#   scripts/release.sh --sign <dir>          --sign, with the Windows and Linux
#                                            installers taken from <dir>: its last job
#   scripts/release.sh --upload              put those on a *draft* GitHub release
#                                            v<version>, for a person to read and
#                                            publish. Publishing it is what makes
#                                            installed copies see the update: their
#                                            feed is the latest release's latest.json.
#
# Needs (packaging/release.env, or the environment; see release.env.example):
#   - TEAM_ID, with its Developer ID Application certificate in the keychain;
#   - notarization: NOTARY_PROFILE (a notarytool keychain profile), or
#     APPLE_API_KEY_PATH, APPLE_API_KEY_ID and APPLE_API_ISSUER;
#   - UPDATER_KEY, the updater's private key, and its password: in the login
#     keychain (UPDATER_KEY_PASSWORD_ITEM) or in
#     CARGO_PACKAGER_SIGN_PRIVATE_KEY_PASSWORD (not for --unsigned; only these,
#     cargo packager, jq and xxd for --sign);
#   - cargo packager, at the release workflow's CARGO_PACKAGER_VERSION; gh, jq,
#     and the Rust targets aarch64-apple-darwin and x86_64-apple-darwin.
#
# Each step checks its own result: an exit status of 0 is not evidence that
# a signature or a ticket is there.
#
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/.." && pwd)"
cd "$ROOT"

APP_NAME=Grabber
BIN=grabber
WORKFLOW=release.yml
OUT=target/release-files
UNIVERSAL=target/universal-apple-darwin/release
APP="$UNIVERSAL/$APP_NAME.app"

say() { printf "\n\033[1;34m==>\033[0m %s\n" "$*"; }
die() { printf "\n\033[1;31mERROR:\033[0m %s\n" "$*" >&2; exit 1; }

# One cargo-packager version, the release workflow's, wherever a release is built.
PACKAGER_VERSION=$(sed -n 's/^  CARGO_PACKAGER_VERSION: "\(.*\)"$/\1/p' .github/workflows/release.yml)
[ -n "$PACKAGER_VERSION" ] || die "no CARGO_PACKAGER_VERSION in .github/workflows/release.yml"
INSTALL_PACKAGER="cargo install cargo-packager --version '=$PACKAGER_VERSION' --locked"
check_packager() {
    local found
    found=$(cargo packager --version 2>/dev/null) \
        || die "no cargo packager, which packages the app: $INSTALL_PACKAGER"
    [ "$found" = "cargo-packager $PACKAGER_VERSION" ] \
        || die "cargo packager is ${found#cargo-packager }, the release workflow's is $PACKAGER_VERSION: $INSTALL_PACKAGER"
}

[ -f packaging/release.env ] && source packaging/release.env
# An API key given as altool's JSON file: notarytool takes its three parts.
if [ -n "${ASC_KEY_JSON:-}" ] && [ -z "${APPLE_API_KEY_PATH:-}" ]; then
    [ -f "$ASC_KEY_JSON" ] || die "no ASC_KEY_JSON file $ASC_KEY_JSON"
    APPLE_API_KEY_ID=$(jq -r .key_id "$ASC_KEY_JSON")
    APPLE_API_ISSUER=$(jq -r .issuer_id "$ASC_KEY_JSON")
    APPLE_API_KEY_PATH=$(jq -r .key_filepath "$ASC_KEY_JSON")
    APPLE_API_KEY_PATH="${APPLE_API_KEY_PATH/#\~/$HOME}"
fi

VERSION=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
# The repository installed copies read their feed from (src/updater.rs).
REPO=$(sed -n 's|^repository = "https://github.com/\([^"]*\)"|\1|p' Cargo.toml | head -1)
REPO=${REPO%/}
[ -n "$VERSION" ] && [ -n "$REPO" ] || die "no version or GitHub repository in Cargo.toml"
TAG="v$VERSION"
DMG="$OUT/${APP_NAME}_${VERSION}_universal.dmg"
MAC_UPDATE="$OUT/${APP_NAME}_${VERSION}_universal.app.tar.gz"
# The names cargo-packager gives what CI builds.
WINDOWS_NSIS="${BIN}_${VERSION}_x64-setup.exe"
WINDOWS_MSI="${BIN}_${VERSION}_x64_en-US.msi"
LINUX_DEB="${BIN}_${VERSION}_amd64.deb"
LINUX_APPIMAGE="${BIN}_${VERSION}_x86_64.AppImage"
INSTALLERS=("$WINDOWS_NSIS" "$WINDOWS_MSI" "$LINUX_DEB" "$LINUX_APPIMAGE")
# For links to .../releases/latest/download/ that shouldn't change.
WINDOWS_STABLE="${APP_NAME}_x64-setup.exe"
LINUX_STABLE="${APP_NAME}_x86_64.AppImage"

# This version's section of CHANGELOG.md ("## [0.1.0] - 2026-12-16"): up to
# the next version, or the links at the bottom, without the blank lines
# around it.
release_notes() {
    awk -v want="## [$VERSION]" '
        index($0, want) == 1 { inside = 1; next }
        inside && (/^## / || /^\[[^]]*\]: /) { exit }
        inside { print }
    ' CHANGELOG.md | sed -e '/./,$!d' | sed -e ':a' -e '/^\n*$/{$d;N;ba' -e '}'
}

# LaunchServices registers every app bundle it sees, including copies in a
# staging folder or a mounted image; a record left pointing at a deleted path
# can confuse it about the installed copy. Drop it while the path still exists.
LSREGISTER=/System/Library/Frameworks/CoreServices.framework/Frameworks/LaunchServices.framework/Support/lsregister
ls_unregister() {
    [ -x "$LSREGISTER" ] || return 0
    "$LSREGISTER" -u "$1" 2>/dev/null || true
    local phys
    phys="$(cd "$(dirname "$1")" 2>/dev/null && pwd -P)/$(basename "$1")"
    if [ -n "$phys" ] && [ "$phys" != "$1" ]; then
        "$LSREGISTER" -u "$phys" 2>/dev/null || true
    fi
    return 0
}

have_api_key() {
    [ -n "${APPLE_API_KEY_PATH:-}" ] && [ -n "${APPLE_API_KEY_ID:-}" ] && [ -n "${APPLE_API_ISSUER:-}" ]
}

notarize() {
    if have_api_key; then
        xcrun notarytool submit "$1" --key "$APPLE_API_KEY_PATH" --key-id "$APPLE_API_KEY_ID" \
            --issuer "$APPLE_API_ISSUER" --wait --timeout 30m
    else
        xcrun notarytool submit "$1" --keychain-profile "$NOTARY_PROFILE" --wait --timeout 30m
    fi
}

# stapler gets the ticket from Apple (CloudKit): a dropped connection
# ("The network connection was lost", error 68) is tried again; a ticket
# that isn't there fails each time, and then for good.
stapler() {
    local i
    for i in 1 2 3; do
        xcrun stapler "$@" && return 0
        echo "stapler $1 failed (try $i of 4): again in 20 s" >&2
        sleep 20
    done
    xcrun stapler "$@"
}

# The 8-byte id of the minisign key behind a public key or a signature, both
# as cargo-packager writes them: base64 of a two-line file whose second line
# is base64 of two algorithm bytes, the key id, then the key or the signature.
key_id() {
    printf '%s' "$1" | base64 -d | sed -n 2p | base64 -d | xxd -p -s 2 -l 8
}

# Signs one update with the updater key, into <file>.sig, and checks that
# installed copies would accept the signature: same key as packaging/updater.pub.
sign_update() {
    rm -f "$1.sig"
    CARGO_PACKAGER_SIGN_PRIVATE_KEY_PASSWORD="$PASSWORD" \
        cargo packager signer sign --private-key "$UPDATER_KEY" "$1" >/dev/null
    [ -s "$1.sig" ] || die "no signature for $1"
    [ "$(key_id "$(cat "$1.sig")")" = "$TRUSTED_KEY_ID" ] \
        || die "$1 is signed with another key than packaging/updater.pub's: installed copies would refuse it"
}

upload() {
    [ -f "$OUT/files" ] || die "$OUT/files is missing: run scripts/release.sh first"
    local files=() f built head
    while IFS= read -r f; do files+=("$OUT/$f"); done < "$OUT/files"
    for f in "${files[@]}" "$OUT/notes.md"; do
        [ -f "$f" ] || die "$f is missing: run scripts/release.sh first"
    done
    built=$(cat "$OUT/commit")
    head=$(git rev-parse HEAD)
    [ "$built" = "$head" ] || die "$OUT was made from $built, not HEAD ($head)"
    git fetch -q origin
    git merge-base --is-ancestor "$head" origin/main \
        || die "$head isn't on main: a release is made from main, and its tag points at the commit"
    if gh release view "$TAG" --repo "$REPO" >/dev/null 2>&1; then
        # A published release's files are what people downloaded and what
        # the feed points at: a new build is a new version.
        [ "$(gh release view "$TAG" --repo "$REPO" --json isDraft --jq .isDraft)" = true ] \
            || die "$TAG is published: bump the version for a new build"
        say "Replacing the draft $TAG: files, notes and commit"
        gh release upload "$TAG" --repo "$REPO" --clobber "${files[@]}"
        gh release edit "$TAG" --repo "$REPO" --target "$head" --notes-file "$OUT/notes.md" >/dev/null
    else
        say "Creating the draft release $TAG"
        gh release create "$TAG" --repo "$REPO" --draft --target "$head" \
            --title "$APP_NAME $VERSION" --notes-file "$OUT/notes.md" "${files[@]}"
    fi
    gh release view "$TAG" --repo "$REPO" --json url,isDraft,assets \
        --jq '"\(.url) (draft: \(.isDraft)): \([.assets[].name] | join(", "))"'
}

# The updater's key and its password, and the key id installed copies trust.
load_key() {
    [ -n "${UPDATER_KEY:-}" ] && [ -f "$UPDATER_KEY" ] || die "UPDATER_KEY isn't set to the updater's private key file"
    if [ -n "${CARGO_PACKAGER_SIGN_PRIVATE_KEY_PASSWORD+set}" ]; then
        PASSWORD="$CARGO_PACKAGER_SIGN_PRIVATE_KEY_PASSWORD"
    else
        [ -n "${UPDATER_KEY_PASSWORD_ITEM:-}" ] || die "no password for UPDATER_KEY (UPDATER_KEY_PASSWORD_ITEM, or CARGO_PACKAGER_SIGN_PRIVATE_KEY_PASSWORD)"
        PASSWORD=$(security find-generic-password -s "$UPDATER_KEY_PASSWORD_ITEM" -w) \
            || die "can't read the keychain item $UPDATER_KEY_PASSWORD_ITEM"
    fi
    [ -s packaging/updater.pub ] || die "packaging/updater.pub is empty: docs/RELEASING.md, Once, says how to make the key"
    TRUSTED_KEY_ID=$(key_id "$(cat packaging/updater.pub)")
    [ -n "$TRUSTED_KEY_ID" ] || die "packaging/updater.pub isn't a cargo-packager public key"
}

# Signs the updates in $OUT and writes latest.json, notes.md and the list of
# files to upload.
sign_all() {
    local mac name url
    mac=$(basename "$MAC_UPDATE")
    sign_update "$MAC_UPDATE"
    for name in "${INSTALLERS[@]}"; do
        sign_update "$OUT/$name"
    done

    # Each copy looks for {os}-{arch}-{installer} first, then {os}-{arch}: one
    # installed from the .deb updates from the .deb (src/updater.rs).
    url="https://github.com/$REPO/releases/download/$TAG"
    platform() {
        jq -n --arg url "$url/$1" --arg signature "$(cat "$OUT/$1.sig")" '{url: $url, signature: $signature}'
    }
    jq -n --arg version "$VERSION" --arg notes "$NOTES" --arg date "$(date -u +%Y-%m-%dT%H:%M:%SZ)" \
        --argjson mac "$(platform "$mac")" \
        --argjson nsis "$(platform "$WINDOWS_NSIS")" \
        --argjson msi "$(platform "$WINDOWS_MSI")" \
        --argjson deb "$(platform "$LINUX_DEB")" \
        --argjson appimage "$(platform "$LINUX_APPIMAGE")" \
        '{
            version: $version,
            notes: $notes,
            pub_date: $date,
            platforms: {
                "darwin-aarch64": $mac,
                "darwin-x86_64": $mac,
                "windows-x86_64": $nsis,
                "windows-x86_64-nsis": $nsis,
                "windows-x86_64-msi": $msi,
                "linux-x86_64": $appimage,
                "linux-x86_64-appimage": $appimage,
                "linux-x86_64-deb": $deb
            }
        }' > "$OUT/latest.json"
    [ "$(jq '[.platforms[] | select(.url | startswith("'"$url"'/")) | select(.signature != "")] | length' "$OUT/latest.json")" = 8 ] \
        || die "latest.json doesn't have eight signed platforms pointing at $TAG"

    printf '%s\n' "$NOTES" > "$OUT/notes.md"
    {
        basename "$DMG"
        echo "$APP_NAME.dmg"
        echo "$WINDOWS_STABLE"
        echo "$LINUX_STABLE"
        echo "$mac"
        echo "$mac.sig"
        for name in "${INSTALLERS[@]}"; do
            echo "$name"
            echo "$name.sig"
        done
        echo latest.json
    } > "$OUT/files"
}

# The Windows and Linux installers, found by name in the folder $1, into
# $OUT; and the stable names.
take_installers() {
    local name found
    for name in "${INSTALLERS[@]}"; do
        found=$(find "$1" -type f -name "$name" | head -1)
        [ -n "$found" ] || die "$1 has no $name; it has: $(find "$1" -type f -exec basename {} \; | tr '\n' ' ')"
        mv "$found" "$OUT/$name"
    done
    cp "$OUT/$WINDOWS_NSIS" "$OUT/$WINDOWS_STABLE"
    cp "$OUT/$LINUX_APPIMAGE" "$OUT/$LINUX_STABLE"
}

# What --unsigned or --mac left, signed here: the same commit, so that the notes and
# the trusted key are the ones it was built with.
sign_elsewhere() {
    local name head tool
    [ -f "$OUT/unsigned" ] || die "$OUT has no build waiting for signatures: run scripts/release.sh --unsigned first"
    head=$(git rev-parse HEAD)
    [ "$(cat "$OUT/unsigned")" = "$head" ] || die "$OUT was made from $(cat "$OUT/unsigned"), not HEAD ($head)"
    if [ -n "${1:-}" ]; then
        [ -d "$1" ] || die "no folder $1"
        take_installers "$1"
    fi
    for name in "$(basename "$DMG")" "$APP_NAME.dmg" "$WINDOWS_STABLE" "$LINUX_STABLE" "$(basename "$MAC_UPDATE")" "${INSTALLERS[@]}"; do
        [ -f "$OUT/$name" ] || die "$OUT/$name is missing"
    done
    for tool in jq xxd; do
        command -v "$tool" >/dev/null || die "$tool is not installed"
    done
    check_packager
    NOTES="$(release_notes)"
    [ -n "$NOTES" ] || die "CHANGELOG.md has no section '## [$VERSION]'"
    load_key
    say "Sign the updates; latest.json"
    sign_all
    echo "$head" > "$OUT/commit"
    rm -f "$OUT/unsigned"
    printf "\n\033[1;32mDone\033[0m\n"
    echo "   Next: scripts/release.sh --upload   (a draft release $TAG, to read and publish)"
}

UNSIGNED=no
MAC_ONLY=no
case "${1:-}" in
    --upload) upload; exit 0 ;;
    --sign) sign_elsewhere "${2:-}"; exit 0 ;;
    --unsigned) UNSIGNED=yes ;;
    --mac) UNSIGNED=yes; MAC_ONLY=yes ;;
    "") ;;
    *) die "unknown option: $1 (--unsigned, --mac, --sign or --upload)" ;;
esac

# ---- Preconditions -----------------------------------------------------------

[ -n "${TEAM_ID:-}" ] || die "TEAM_ID is not set (packaging/release.env.example says how)"
have_api_key || [ -n "${NOTARY_PROFILE:-}" ] || die "no notarization credentials (NOTARY_PROFILE, or APPLE_API_KEY_*)"
for tool in gh jq cargo xxd lipo; do
    command -v "$tool" >/dev/null || die "$tool is not installed"
done
check_packager
for target in aarch64-apple-darwin x86_64-apple-darwin; do
    grep -qx "$target" <<< "$(rustup target list --installed)" || die "no Rust target $target: rustup target add $target"
done
NOTES="$(release_notes)"
[ -n "$NOTES" ] || die "CHANGELOG.md has no section '## [$VERSION]'"
# Copies built without the key can't update themselves: never release one.
[ -s packaging/updater.pub ] || die "packaging/updater.pub is empty: docs/RELEASING.md, Once, says how to make the key"
if [ -n "$(git status --porcelain)" ]; then
    die "the working tree has changes: a release is built from a commit"
fi
HEAD=$(git rev-parse HEAD)

[ "$UNSIGNED" = yes ] || load_key

rm -rf "$OUT"
mkdir -p "$OUT"
# The key and its password, before the long build rather than after it.
if [ "$UNSIGNED" = no ]; then
    echo "$TAG" > "$OUT/key-check"
    sign_update "$OUT/key-check"
    rm -f "$OUT/key-check" "$OUT/key-check.sig"
fi

# ---- 1. The Windows and Linux installers start building ----------------------

if [ "$MAC_ONLY" = no ]; then
say "1/6  Windows and Linux: the $WORKFLOW run for $HEAD"
# The newest run for this commit that hasn't failed: one in progress will do.
find_run() {
    gh run list --repo "$REPO" --workflow "$WORKFLOW" --commit "$HEAD" \
        --json databaseId,status,conclusion \
        --jq '[.[] | select(.status != "completed" or .conclusion == "success")][0].databaseId // empty'
}
RUN=$(find_run)
if [ -z "$RUN" ]; then
    BRANCH=$(git branch --show-current)
    git fetch -q origin
    [ -n "$BRANCH" ] && [ "$(git rev-parse -q --verify "origin/$BRANCH" || true)" = "$HEAD" ] \
        || die "push $HEAD first, on a branch: CI builds the installers from it"
    # The installers alone: the macOS app and the signatures are made here.
    gh workflow run "$WORKFLOW" --repo "$REPO" --ref "$BRANCH" -f mac=false
    # The run appears a few seconds after it's asked for.
    for _ in $(seq 1 24); do
        sleep 5
        RUN=$(find_run)
        [ -n "$RUN" ] && break
    done
    [ -n "$RUN" ] || die "the $WORKFLOW run didn't start"
fi
echo "   run $RUN: https://github.com/$REPO/actions/runs/$RUN"
fi

# ---- 2. The macOS app --------------------------------------------------------

say "2/6  Build the macOS app: universal, Developer ID"
IDENTITY=$(security find-identity -v -p codesigning \
    | sed -n "s/.*\"\(Developer ID Application: .* ($TEAM_ID)\)\"$/\1/p" | head -1)
[ -n "$IDENTITY" ] || die "no Developer ID Application certificate of team $TEAM_ID in the keychain"
MIN_MACOS=$(sed -n 's/^minimum-system-version = "\(.*\)"/\1/p' Cargo.toml | head -1)
for target in aarch64-apple-darwin x86_64-apple-darwin; do
    MACOSX_DEPLOYMENT_TARGET="$MIN_MACOS" cargo build --release --locked --target "$target"
done
mkdir -p "$UNIVERSAL"
lipo -create -output "$UNIVERSAL/$BIN" \
    "target/aarch64-apple-darwin/release/$BIN" "target/x86_64-apple-darwin/release/$BIN"
rm -rf "$APP"
# cargo-packager signs and notarizes on its own when it sees Apple
# credentials; here the app and then the image are signed and notarized
# below, so it gets none.
(
    unset APPLE_ID APPLE_PASSWORD APPLE_TEAM_ID APPLE_API_KEY APPLE_API_ISSUER APPLE_API_KEY_PATH \
        APPLE_KEYCHAIN_PROFILE APPLE_CERTIFICATE APPLE_CERTIFICATE_PASSWORD APPLE_SIGNING_IDENTITY
    # This target makes cargo-packager take the universal binary from
    # $UNIVERSAL, and put the app there: its --binaries-dir does nothing.
    cargo packager --release --formats app --target universal-apple-darwin
)
[ -d "$APP" ] || die "the packaging made no $APP"
# The hardened runtime, which notarization requires, and a secure timestamp.
codesign --force --options runtime --timestamp --sign "$IDENTITY" "$APP"
codesign --verify --strict --deep "$APP"
SIGNED_BY=$(codesign -dv --verbose=2 "$APP" 2>&1 | sed -n 's/^Authority=\(Developer ID Application: .*\)/\1/p' | head -1)
[ "$SIGNED_BY" = "$IDENTITY" ] || die "the app isn't signed with $IDENTITY (${SIGNED_BY:-not signed})"
# Capture, then test: `codesign | grep -q` fails under pipefail exactly when
# grep finds what it looks for.
flags=$(codesign -dv --verbose=2 "$APP" 2>&1 | grep -o 'flags=0x[0-9a-f]*([^)]*)' || true)
case "$flags" in
    *runtime*) ;;
    *) die "no hardened runtime on $APP (${flags:-no flags}): notarization would refuse it" ;;
esac
EXECUTABLE=$(/usr/libexec/PlistBuddy -c 'Print :CFBundleExecutable' "$APP/Contents/Info.plist")
ARCHS=$(lipo -archs "$APP/Contents/MacOS/$EXECUTABLE")
for arch in arm64 x86_64; do
    case " $ARCHS " in
        *" $arch "*) ;;
        *) die "the app isn't universal: $ARCHS" ;;
    esac
done

say "3/6  Notarize and staple the app (usually a few minutes)"
ZIP="$OUT/$APP_NAME.zip"
ditto -c -k --keepParent "$APP" "$ZIP"
notarize "$ZIP"
rm -f "$ZIP"
stapler staple "$APP"
stapler validate "$APP"
spctl -a -vv -t execute "$APP"

say "4/6  Disk image"
STAGE="$OUT/stage"
mkdir -p "$STAGE"
ditto "$APP" "$STAGE/$APP_NAME.app"
ln -s /Applications "$STAGE/Applications"
hdiutil create -volname "$APP_NAME" -srcfolder "$STAGE" -ov -format UDZO "$DMG" >/dev/null
ls_unregister "$STAGE/$APP_NAME.app"
rm -rf "$STAGE"
# Gatekeeper assesses the image as well as the app in it.
codesign --force --timestamp --sign "$IDENTITY" "$DMG"
notarize "$DMG"
stapler staple "$DMG"
stapler validate "$DMG"

# Checking the image as someone downloading it gets it.
MNT=$(mktemp -d)
hdiutil attach "$DMG" -nobrowse -readonly -quiet -mountpoint "$MNT"
CHECK=$(spctl -a -vv -t execute "$MNT/$APP_NAME.app" 2>&1 || true)
STAPLED=yes
stapler validate "$MNT/$APP_NAME.app" >/dev/null 2>&1 || STAPLED=no
ls_unregister "$MNT/$APP_NAME.app"
hdiutil detach "$MNT" -quiet
rmdir "$MNT" 2>/dev/null || true
echo "$CHECK" | sed 's/^/   /'
case "$CHECK" in
    *"accepted"*"Notarized Developer ID"*) ;;
    *) die "Gatekeeper doesn't accept the app in the image as notarized" ;;
esac
[ "$STAPLED" = yes ] || die "the app in the image has no stapled ticket"
echo "   stapled: yes; architectures: $ARCHS"
cp "$DMG" "$OUT/$APP_NAME.dmg"

# ---- 3. The Windows and Linux installers, built ------------------------------

if [ "$MAC_ONLY" = no ]; then
    say "5/6  Windows and Linux: waiting for run $RUN"
    gh run watch "$RUN" --repo "$REPO" --exit-status --interval 30 >/dev/null \
        || die "run $RUN failed: gh run view $RUN --repo $REPO --log-failed"
    CI="$OUT/ci"
    gh run download "$RUN" --repo "$REPO" --dir "$CI" --pattern "*-x86_64"
    take_installers "$CI"
    rm -rf "$CI"
fi

# ---- 4. The updates and the feed ---------------------------------------------

# The macOS update is the stapled app itself, packed as the updater expects
# (src/updater.rs unpacks it beside the installed copy).
COPYFILE_DISABLE=1 tar -C "$UNIVERSAL" -czf "$MAC_UPDATE" "$APP_NAME.app"

if [ "$MAC_ONLY" = yes ]; then
    echo "$HEAD" > "$OUT/unsigned"
    printf "\n\033[1;32mThe macOS files, built, not signed as updates\033[0m\n"
    ls -lh "$OUT" | sed 's/^/   /'
    echo "   Next: scripts/release.sh --sign <the folder with the Windows and Linux installers>"
    exit 0
fi
if [ "$UNSIGNED" = yes ]; then
    echo "$HEAD" > "$OUT/unsigned"
    printf "\n\033[1;32mBuilt, not signed\033[0m\n"
    ls -lh "$OUT" | sed 's/^/   /'
    echo "   Next: copy $OUT to the Mac with the updater's key, at $HEAD, and there"
    echo "   scripts/release.sh --sign; then, with the files back here, --upload"
    exit 0
fi

say "6/6  Sign the updates; latest.json"
sign_all
echo "$HEAD" > "$OUT/commit"

printf "\n\033[1;32mDone\033[0m\n"
ls -lh "$OUT" | sed 's/^/   /'
echo "   Next: scripts/release.sh --upload   (a draft release $TAG, to read and publish)"
