#!/usr/bin/env bash
set -euo pipefail

CACHE_ROOT="${RUNNER_TEMP:-/tmp}/motlyscl-appimage"
mkdir -p "${CACHE_ROOT}/cargo-focal/registry" "${CACHE_ROOT}/cargo-focal/git" "${CACHE_ROOT}/target-focal"
HOST_UID="$(id -u)"
HOST_GID="$(id -g)"

cat <<'DOCKER_EOF' > "${CACHE_ROOT}/build-appimage-inner.sh"
set -euo pipefail
trap "chown -R $HOST_UID:$HOST_GID /cargo /target-focal /work/MotlySCL-x86_64.AppImage 2>/dev/null || true" EXIT
export DEBIAN_FRONTEND=noninteractive
export CARGO_HOME=/cargo
export RUSTUP_HOME=/tmp/rustup
export CARGO_TARGET_DIR=/target-focal

apt-get update
apt-get install -y --no-install-recommends \
  curl ca-certificates build-essential pkg-config \
  libasound2-dev libdbus-1-dev libasound2 libdbus-1-3 \
  libxkbcommon-x11-0 libxkbcommon0 libxcursor1 libxi6 libxrandr2 libx11-xcb1 libwayland-cursor0 libwayland-egl1 \
  file patchelf binutils desktop-file-utils

RUSTUP_VERSION="1.29.3"
RUSTUP_INIT_URL="https://static.rust-lang.org/rustup/archive/${RUSTUP_VERSION}/x86_64-unknown-linux-gnu/rustup-init"
RUSTUP_INIT_SHA256="b1c8cb14e30889e7e2999e6b69e62d9e9b9ffc0f4df8180564d306d9680e6c55"
curl --proto "=https" --tlsv1.2 -fsSL "${RUSTUP_INIT_URL}" -o /tmp/rustup-init
echo "${RUSTUP_INIT_SHA256}  /tmp/rustup-init" | sha256sum -c -
chmod 700 /tmp/rustup-init && /tmp/rustup-init -y --no-modify-path --profile minimal --default-toolchain stable && rm -f /tmp/rustup-init
export PATH="/tmp/rustup/bin:$CARGO_HOME/bin:$PATH"
rustup target add x86_64-unknown-linux-gnu

cd /work/desktop
cargo build --release --locked --target x86_64-unknown-linux-gnu

cd /tmp
rm -rf AppDir
mkdir -p AppDir/usr/bin AppDir/usr/lib AppDir/usr/share/applications AppDir/usr/share/metainfo AppDir/usr/share/icons/hicolor/256x256/apps AppDir/usr/share/licenses/noto-fonts AppDir/usr/share/licenses/motly-scl
install -m 755 /target-focal/x86_64-unknown-linux-gnu/release/motly-scl AppDir/usr/bin/motly-scl
install -m 644 /work/desktop/motly-scl.desktop AppDir/usr/share/applications/motly-scl.desktop
install -m 644 /work/desktop/org.motlysuana.MotlySCL.appdata.xml AppDir/usr/share/metainfo/org.motlysuana.MotlySCL.appdata.xml
install -m 644 /work/desktop/assets/icon.png AppDir/usr/share/icons/hicolor/256x256/apps/motly-scl.png
install -m 644 /work/desktop/assets/licenses/noto-fonts/LICENSE AppDir/usr/share/licenses/noto-fonts/LICENSE
install -m 644 /work/LICENSE AppDir/usr/share/licenses/motly-scl/LICENSE
install -m 644 /work/THIRD_PARTY_NOTICES.md AppDir/usr/share/licenses/motly-scl/THIRD_PARTY_NOTICES.md

LINUXDEPLOY_TAG="1-alpha-20251107-1"
LINUXDEPLOY_URL="https://github.com/linuxdeploy/linuxdeploy/releases/download/${LINUXDEPLOY_TAG}/linuxdeploy-x86_64.AppImage"
LINUXDEPLOY_SHA256="c20cd71e3a4e3b80c3483cef793cda3f4e990aca14014d23c544ca3ce1270b4d"
LINUXDEPLOY_PLUGIN_TAG="1-alpha-20250213-1"
LINUXDEPLOY_PLUGIN_URL="https://github.com/linuxdeploy/linuxdeploy-plugin-appimage/releases/download/${LINUXDEPLOY_PLUGIN_TAG}/linuxdeploy-plugin-appimage-x86_64.AppImage"
LINUXDEPLOY_PLUGIN_SHA256="992d502a248e14ab185448ddf6f6e7d25558cb84d4623c354c3af350c25fccb3"
curl --proto "=https" --tlsv1.2 -fsSL "${LINUXDEPLOY_URL}" -o linuxdeploy.AppImage
curl --proto "=https" --tlsv1.2 -fsSL "${LINUXDEPLOY_PLUGIN_URL}" -o linuxdeploy-plugin-appimage-x86_64.AppImage
printf '%s  %s\n%s  %s\n' \
  "${LINUXDEPLOY_SHA256}" "linuxdeploy.AppImage" \
  "${LINUXDEPLOY_PLUGIN_SHA256}" "linuxdeploy-plugin-appimage-x86_64.AppImage" | sha256sum -c -
chmod +x linuxdeploy.AppImage linuxdeploy-plugin-appimage-x86_64.AppImage

# Include runtime dlopen() dependencies used by winit / xkbcommon-dl / x11-dl / wayland-sys / glutin
# that linuxdeploy does not detect via ELF DT_NEEDED scans alone.
APPIMAGE_EXTRACT_AND_RUN=1 ./linuxdeploy.AppImage --appdir AppDir \
  --executable AppDir/usr/bin/motly-scl \
  --desktop-file AppDir/usr/share/applications/motly-scl.desktop \
  --icon-file AppDir/usr/share/icons/hicolor/256x256/apps/motly-scl.png \
  --library /usr/lib/x86_64-linux-gnu/libxkbcommon-x11.so.0 \
  --library /usr/lib/x86_64-linux-gnu/libxkbcommon.so.0 \
  --library /usr/lib/x86_64-linux-gnu/libXcursor.so.1 \
  --library /usr/lib/x86_64-linux-gnu/libXi.so.6 \
  --library /usr/lib/x86_64-linux-gnu/libXrandr.so.2 \
  --library /usr/lib/x86_64-linux-gnu/libX11-xcb.so.1 \
  --library /usr/lib/x86_64-linux-gnu/libwayland-cursor.so.0 \
  --library /usr/lib/x86_64-linux-gnu/libwayland-egl.so.1

# Always bundle libasound.so.2 directly in AppDir/usr/lib/ (required by minimal
# containers and AppImageHub checks; linuxdeploy strips it by default excludelist).
# AppRun preloads the host's native 64-bit libasound.so.2 when present so PipeWire/Pulse
# ALSA plugins on Fedora/Arch still pair with the host's libasound ABI, and main() restores
# LD_PRELOAD before spawning child processes.
cp -L /usr/lib/x86_64-linux-gnu/libasound.so.2 AppDir/usr/lib/libasound.so.2
strip --strip-unneeded AppDir/usr/lib/libasound.so.2
patchelf --set-rpath '$ORIGIN' AppDir/usr/lib/libasound.so.2
chmod 755 AppDir/usr/lib/libasound.so.2

rm -f AppDir/AppRun
cat <<'APPRUN_EOF' > AppDir/AppRun
#!/bin/sh
HERE="$(dirname "$(readlink -f "$0")")"
is_elf64() {
  [ -r "$1" ] || return 1
  elf_class=$(od -An -tx1 -j4 -N1 "$1" 2>/dev/null | tr -d ' \n')
  [ "$elf_class" = "02" ]
}
host_alsa=""
if [ "${MOTLY_NO_HOST_ALSA:-0}" != "1" ]; then
  for p in /lib64/libasound.so.2 /usr/lib64/libasound.so.2 /lib/x86_64-linux-gnu/libasound.so.2 /usr/lib/x86_64-linux-gnu/libasound.so.2 /usr/lib/libasound.so.2 /lib/libasound.so.2; do
    if is_elf64 "$p"; then
      host_alsa="$p"
      break
    fi
  done
  if [ -z "$host_alsa" ] && command -v ldconfig >/dev/null 2>&1; then
    cand=$(ldconfig -p 2>/dev/null | awk '/libasound\.so\.2 .*x86-64/ {print $NF; exit}')
    if [ -n "$cand" ] && is_elf64 "$cand"; then
      host_alsa="$cand"
    fi
  fi
fi
if [ -n "$host_alsa" ]; then
  export MOTLY_APPIMAGE_ALSA_PRELOAD=1
  export MOTLY_ORIG_LD_PRELOAD="${LD_PRELOAD:-}"
  export LD_PRELOAD="$host_alsa${LD_PRELOAD:+:$LD_PRELOAD}"
fi
if [ -z "${ALSA_PLUGIN_DIR:-}" ]; then
  for d in /usr/lib64/alsa-lib /usr/lib/x86_64-linux-gnu/alsa-lib /usr/lib/alsa-lib; do
    if [ -d "$d" ]; then
      export ALSA_PLUGIN_DIR="$d"
      break
    fi
  done
fi
exec "$HERE/usr/bin/motly-scl" "$@"
APPRUN_EOF
sh -n AppDir/AppRun
chmod 755 AppDir/AppRun
chmod -R a+rX AppDir

APPIMAGE_EXTRACT_AND_RUN=1 ./linuxdeploy-plugin-appimage-x86_64.AppImage --appdir AppDir
[ -f /work/MotlySCL-x86_64.AppImage ] && rm -f /work/MotlySCL-x86_64.AppImage
mv MotlySCL*.AppImage /work/MotlySCL-x86_64.AppImage
chmod +x /work/MotlySCL-x86_64.AppImage
DOCKER_EOF

bash -n "${CACHE_ROOT}/build-appimage-inner.sh"
docker run --rm \
  -e HOST_UID="$HOST_UID" \
  -e HOST_GID="$HOST_GID" \
  -v "$PWD:/work" \
  -v "${CACHE_ROOT}/cargo-focal:/cargo" \
  -v "${CACHE_ROOT}/target-focal:/target-focal" \
  -v "${CACHE_ROOT}/build-appimage-inner.sh:/tmp/build-appimage.sh:ro" \
  ubuntu:20.04@sha256:8feb4d8ca5354def3d8fce243717141ce31e2c428701f6682bd2fafe15388214 bash /tmp/build-appimage.sh

sha256sum MotlySCL-x86_64.AppImage > SHA256SUMS.txt
cat SHA256SUMS.txt

chmod +x MotlySCL-x86_64.AppImage
rm -rf verify-extract
mkdir verify-extract
(cd verify-extract && ../MotlySCL-x86_64.AppImage --appimage-extract >/dev/null)
for req in \
  libasound.so.2 \
  libdbus-1.so.3 \
  libxkbcommon-x11.so.0 \
  libxkbcommon.so.0 \
  libxcb-xkb.so.1 \
  libXcursor.so.1 \
  libXi.so.6 \
  libXrandr.so.2 \
  libX11-xcb.so.1 \
  libwayland-cursor.so.0 \
  libwayland-egl.so.1; do
  [[ -f "verify-extract/squashfs-root/usr/lib/$req" ]] || {
    echo "ERROR: Missing required bundled library $req"
    exit 1
  }
done
[[ -x verify-extract/squashfs-root/AppRun ]]
desktop-file-validate verify-extract/squashfs-root/motly-scl.desktop
appstreamcli validate-tree --no-net verify-extract/squashfs-root

echo "=== Bundled libs ==="
ls -lh verify-extract/squashfs-root/usr/lib/
echo "=== ldd motly-scl & bundled libs ==="
ldd verify-extract/squashfs-root/usr/bin/motly-scl
if ! ldd verify-extract/squashfs-root/usr/bin/motly-scl | grep -Fq "squashfs-root/usr/bin/../lib/libasound.so.2"; then
  echo "ERROR: Expected motly-scl to resolve bundled usr/lib/libasound.so.2 by default for AppImageHub portability"
  exit 1
fi
if ldd verify-extract/squashfs-root/usr/bin/motly-scl verify-extract/squashfs-root/usr/lib/*.so* | grep -q "not found"; then
  echo "ERROR: Missing shared library detected!"
  ldd verify-extract/squashfs-root/usr/bin/motly-scl verify-extract/squashfs-root/usr/lib/*.so* | grep "not found" || true
  exit 1
fi

MAX_GLIBC=$(
  find verify-extract/squashfs-root/usr -type f \( -executable -o -name '*.so*' \) -exec objdump -T {} + 2>/dev/null \
    | grep '\*UND\*' \
    | grep -oE 'GLIBC_[0-9]+(\.[0-9]+)+' \
    | sed 's/GLIBC_//' \
    | sort -uV \
    | tail -n 1
)
echo "Max required GLIBC version across entire AppImage: GLIBC_${MAX_GLIBC}"
if python3 -c "import sys; v = tuple(map(int, '${MAX_GLIBC}'.split('.'))); sys.exit(0 if v <= (2, 31) else 1)"; then
  echo "OK: GLIBC_${MAX_GLIBC} <= 2.31 (Ubuntu 20.04+ / Debian 11+ compatible)"
else
  echo "ERROR: GLIBC_${MAX_GLIBC} exceeds target ceiling 2.31!"
  exit 1
fi
rm -rf verify-extract
