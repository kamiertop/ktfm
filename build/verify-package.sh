#!/usr/bin/env bash
set -euo pipefail
cd "$(dirname "$0")/.."

VERSION=$(python3 -c 'import tomllib; print(tomllib.load(open("Cargo.toml","rb"))["workspace"]["package"]["version"])')
case "${1:-}" in
    "")
        case "$(uname -m)" in
            x86_64) arch=amd64; native=x86_64 ;;
            aarch64) arch=arm64; native=aarch64 ;;
            *) echo "暂不支持校验平台 $(uname -m)" >&2; exit 1 ;;
        esac
        ;;
    amd64) arch=amd64; native=x86_64 ;;
    arm64) arch=arm64; native=aarch64 ;;
    *) echo "用法: $0 [amd64|arm64]" >&2; exit 2 ;;
esac

dir="$PWD/target/packages/$VERSION/$arch"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp"' EXIT

(
    cd "$dir"
    sha256sum -c SHA256SUMS
    rpm -K --nosignature ktfm-*.rpm
    test "$(rpm -qp --queryformat '%{ARCH}' ktfm-*.rpm)" = "$native"
    test "$(dpkg-deb -f ktfm_*.deb Architecture)" = "$arch"
    dpkg-deb -x ktfm_*.deb "$tmp/deb"
    mkdir "$tmp/rpm" "$tmp/arch"
    # Ubuntu 24.04 的 rpm2cpio 4.18 对 nfpm 生成包的 ARCHIVESIZE 计数存在误报且保留绝对路径，
    # 改用 bsdtar 直接解包并自动剥离前导斜杠。
    bsdtar -xf ktfm-*.rpm -C "$tmp/rpm"
    tar -xf ktfm-*.pkg.tar.zst -C "$tmp/arch"
)

grep -Fx 'pkgname = ktfm' "$tmp/arch/.PKGINFO"
grep -Fx "arch = $native" "$tmp/arch/.PKGINFO"
for package in rpm deb arch; do
    test -x "$tmp/$package/usr/bin/ktfm"
    test ! -e "$tmp/$package/etc"
    cmp build/ktfm.portal "$tmp/$package/usr/share/xdg-desktop-portal/portals/ktfm.portal"
    cmp build/org.freedesktop.impl.portal.desktop.ktfm.service "$tmp/$package/usr/share/dbus-1/services/org.freedesktop.impl.portal.desktop.ktfm.service"
    cmp build/ktfm.svg "$tmp/$package/usr/share/icons/hicolor/scalable/apps/io.github.kamiertop.ktfm.svg"
    cmp "$tmp/deb/usr/bin/ktfm" "$tmp/$package/usr/bin/ktfm"
    cmp build/ktfm.desktop "$tmp/$package/usr/share/applications/io.github.kamiertop.ktfm.desktop"
done
echo "安装包校验通过: $dir"
