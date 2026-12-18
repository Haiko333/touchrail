#!/bin/sh
# Build a .deb (Debian, Ubuntu) around an already built binary, from the repository root:
#   pkg/deb/build-deb.sh target/x86_64-unknown-linux-musl/release/touchrail x86_64
# Same files as the AUR package. The binary is static, so the package depends on nothing.
set -eu
bin=$1
case $2 in
    x86_64) arch=amd64 ;;
    aarch64) arch=arm64 ;;
    *) echo "unknown architecture: $2" >&2; exit 1 ;;
esac
version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml | head -1)
root=$(mktemp -d)
chmod 755 "$root"
trap 'rm -rf "$root"' EXIT

install -Dm755 "$bin" "$root/usr/bin/touchrail"
install -Dm644 dist/touchrail.service -t "$root/usr/lib/systemd/user/"
install -Dm644 dist/71-touchrail.rules -t "$root/usr/lib/udev/rules.d/"
# Optional, not active: see README, "Ignore rails while typing".
install -Dm644 dist/72-touchrail-keyboards.rules -t "$root/usr/share/touchrail/"
install -Dm644 dist/touchrail-modules-load.conf "$root/usr/lib/modules-load.d/touchrail.conf"
install -Dm644 README.md config.example.toml -t "$root/usr/share/doc/touchrail/"
install -Dm644 LICENSE "$root/usr/share/doc/touchrail/copyright"

mkdir -m755 "$root/DEBIAN"
cat > "$root/DEBIAN/control" <<CONTROL
Package: touchrail
Version: $version
Architecture: $arch
Maintainer: Haiko333 <Haiko333@users.noreply.github.com>
Section: utils
Priority: optional
Installed-Size: $(du -sk "$root/usr" | cut -f1)
Recommends: brightnessctl, playerctl
Homepage: https://github.com/Haiko333/touchrail
Description: Turn the edges of a touchpad into sliders
 Volume, brightness or any command on the edges of a Linux touchpad, with taps,
 holds, swipes and corners. Works below the compositor (evdev and uinput).
CONTROL
cat > "$root/DEBIAN/postinst" <<'POSTINST'
#!/bin/sh
set -e
if [ "$1" = configure ]; then
    modprobe uinput 2>/dev/null || true
    udevadm control --reload 2>/dev/null || true
    udevadm trigger --subsystem-match=input --subsystem-match=misc --action=change 2>/dev/null || true
    echo "touchrail: enable it for your user (no root needed): systemctl --user enable --now touchrail"
fi
POSTINST
chmod 755 "$root/DEBIAN/postinst"

dpkg-deb --root-owner-group --build "$root" "touchrail_${version}_${arch}.deb"
