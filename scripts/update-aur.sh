#!/usr/bin/env bash
# Update the hourglass-pomodoro-bin AUR PKGBUILD and .SRCINFO from release SHA256SUMS.txt.
#
# Usage:
#   ./scripts/update-aur.sh --version <ver> --sums <path/to/SHA256SUMS.txt>
#                           [--pkgrel <n>] [--out-dir <dir>]
#   ./scripts/update-aur.sh --version <ver> --x86_64-sha256 <hex> --aarch64-sha256 <hex>
#                           [--pkgrel <n>] [--out-dir <dir>]

set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TEMPLATE_PKGBUILD="$ROOT_DIR/packaging/aur/PKGBUILD"

VERSION=""
PKGREL="1"
SUMS_FILE=""
SHA256_X86_64=""
SHA256_AARCH64=""
OUT_DIR="$ROOT_DIR/packaging/aur"
FORCE_FALLBACK_SRCINFO=false

while [[ $# -gt 0 ]]; do
    case "$1" in
        --version)        VERSION="${2#v}"; shift 2 ;;
        --pkgrel)         PKGREL="$2"; shift 2 ;;
        --sums)           SUMS_FILE="$2"; shift 2 ;;
        --x86_64-sha256)  SHA256_X86_64="$2"; shift 2 ;;
        --aarch64-sha256) SHA256_AARCH64="$2"; shift 2 ;;
        --out-dir)        OUT_DIR="$2"; shift 2 ;;
        --no-makepkg)     FORCE_FALLBACK_SRCINFO=true; shift ;;
        -h|--help)
            sed -n '2,9p' "$0" | sed 's/^# \{0,1\}//'
            exit 0
            ;;
        *)
            echo "update-aur.sh: unknown argument: $1" >&2
            exit 2
            ;;
    esac
done

if [[ -z "$VERSION" ]]; then
    VERSION="$(awk -F'"' '/^version *= *"/{print $2; exit}' "$ROOT_DIR/Cargo.toml")"
fi
VERSION="${VERSION#v}"

if [[ -n "$SUMS_FILE" ]]; then
    if [[ ! -f "$SUMS_FILE" ]]; then
        echo "update-aur.sh: checksum file not found: $SUMS_FILE" >&2
        exit 1
    fi
    x86_file="hourglass-${VERSION}-linux-x86_64.tar.xz"
    arm_file="hourglass-${VERSION}-linux-aarch64.tar.xz"
    SHA256_X86_64="$(awk -v f="$x86_file" '$2 == f || $2 == "*" f { print $1; exit }' "$SUMS_FILE")"
    SHA256_AARCH64="$(awk -v f="$arm_file" '$2 == f || $2 == "*" f { print $1; exit }' "$SUMS_FILE")"
fi

validate_sha256() {
    local label="$1"
    local val="$2"
    if [[ ! "$val" =~ ^[0-9a-f]{64}$ ]]; then
        echo "update-aur.sh: invalid or missing SHA-256 for $label (got '${val}')" >&2
        exit 1
    fi
}

validate_sha256 "x86_64" "$SHA256_X86_64"
validate_sha256 "aarch64" "$SHA256_AARCH64"

if [[ ! "$PKGREL" =~ ^[0-9]+(\.[0-9]+)?$ ]]; then
    echo "update-aur.sh: invalid pkgrel '$PKGREL'" >&2
    exit 1
fi

mkdir -p "$OUT_DIR"
TARGET_PKGBUILD="$OUT_DIR/PKGBUILD"
if [[ "$(realpath -m "$TARGET_PKGBUILD")" != "$(realpath -m "$TEMPLATE_PKGBUILD")" ]]; then
    cp "$TEMPLATE_PKGBUILD" "$TARGET_PKGBUILD"
fi

sed -i \
    -e "s/^pkgver=.*/pkgver=${VERSION}/" \
    -e "s/^pkgrel=.*/pkgrel=${PKGREL}/" \
    -e "s/^sha256sums_x86_64=.*/sha256sums_x86_64=('${SHA256_X86_64}')/" \
    -e "s/^sha256sums_aarch64=.*/sha256sums_aarch64=('${SHA256_AARCH64}')/" \
    "$TARGET_PKGBUILD"

generate_srcinfo_fallback() {
    bash -euo pipefail -c '
        source "$1"
        printf "pkgbase = %s\n" "${pkgbase:-$pkgname}"
        printf "\tpkgdesc = %s\n" "$pkgdesc"
        printf "\tpkgver = %s\n" "$pkgver"
        printf "\tpkgrel = %s\n" "$pkgrel"
        printf "\turl = %s\n" "$url"
        for v in "${arch[@]}"; do printf "\tarch = %s\n" "$v"; done
        for v in "${license[@]}"; do printf "\tlicense = %s\n" "$v"; done
        for v in "${depends[@]}"; do printf "\tdepends = %s\n" "$v"; done
        for v in "${optdepends[@]}"; do printf "\toptdepends = %s\n" "$v"; done
        for v in "${provides[@]:-}"; do [[ -n "$v" ]] && printf "\tprovides = %s\n" "$v"; done
        for v in "${conflicts[@]:-}"; do [[ -n "$v" ]] && printf "\tconflicts = %s\n" "$v"; done
        for v in "${options[@]:-}"; do [[ -n "$v" ]] && printf "\toptions = %s\n" "$v"; done
        for a in "${arch[@]}"; do
            src_var="source_${a}[@]"
            sum_var="sha256sums_${a}[@]"
            for v in "${!src_var}"; do printf "\tsource_%s = %s\n" "$a" "$v"; done
            for v in "${!sum_var}"; do printf "\tsha256sums_%s = %s\n" "$a" "$v"; done
        done
        printf "\npkgname = %s\n" "$pkgname"
    ' _ "$TARGET_PKGBUILD"
}

if [[ "$FORCE_FALLBACK_SRCINFO" == false ]] && command -v makepkg >/dev/null 2>&1; then
    (cd "$OUT_DIR" && makepkg --printsrcinfo > .SRCINFO)
else
    generate_srcinfo_fallback > "$OUT_DIR/.SRCINFO"
fi

echo "==> Updated $OUT_DIR/PKGBUILD and $OUT_DIR/.SRCINFO (v${VERSION}-${PKGREL})"
