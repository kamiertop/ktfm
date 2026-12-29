#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

case "${1:-all}" in
    all) formats=(rpm deb archlinux) ;;
    arch|archlinux) formats=(archlinux) ;;
    rpm|deb) formats=("$1") ;;
    *) echo "用法: $0 [all|rpm|deb|arch]" >&2; exit 2 ;;
esac

host=$(rustc -vV | sed -n 's/^host: //p')
case "$host" in
    x86_64-unknown-linux-gnu) ARCH=amd64 ;;
    aarch64-unknown-linux-gnu) ARCH=arm64 ;;
    *) echo "暂不支持构建平台 $host" >&2; exit 1 ;;
esac
export ARCH
export PATH="$PWD/target/tools:$PATH"
command -v nfpm >/dev/null || { echo "请按 docs/guide_CN.md 安装 nFPM" >&2; exit 1; }
desktop-file-validate build/ktfm.desktop
VERSION=$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml","rb"))["workspace"]["package"]["version"])')
export VERSION

# 固定构建目录，避免读取其他目标平台遗留的二进制文件。
unset CARGO_BUILD_TARGET
cargo build --locked --profile fast -p gui --target-dir target
STAGE=$(mktemp -d "$PWD/target/package.XXXXXXXX")
trap 'rm -rf "$STAGE"' EXIT
strip -o "$STAGE/ktfm" target/fast/gui
chmod 755 "$STAGE/ktfm"
# 从 ELF 符号版本获取运行要求，避免在旧系统上安装后才发现无法启动。
GLIBC_MIN=$(readelf -V "$STAGE/ktfm" | grep -oE 'GLIBC_[0-9.]+' | sort -Vu | tail -1 | cut -d_ -f2)
export GLIBC_MIN
out="$PWD/target/packages/$VERSION/$ARCH"
mkdir -p "$out" "$STAGE/packages"
cp build/ktfm.portal "$STAGE/"
cp build/org.freedesktop.impl.portal.desktop.ktfm.service "$STAGE/"
cp build/ktfm.svg build/ktfm.desktop build/nfpm.yaml "$STAGE/"
for format in "${formats[@]}"; do
    (cd "$STAGE" && nfpm package -f nfpm.yaml -p "$format" -t packages/)
done
mv "$STAGE/packages/"* "$out/"
(
    cd "$out"
    shopt -s nullglob
    sha256sum ktfm-*.rpm ktfm_*.deb ktfm-*.pkg.tar.zst > "$STAGE/SHA256SUMS"
    mv "$STAGE/SHA256SUMS" .
)
echo "安装包目录 $out (glibc >= $GLIBC_MIN)"
