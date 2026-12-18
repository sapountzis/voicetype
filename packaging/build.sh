#!/usr/bin/env bash
# Package the output of ./setup --yes --build-only.
set -euo pipefail
cd "$(dirname "$0")/.."
source lib/setup.sh
version=$(awk -F '"' '/^version =/ {print $2; exit}' Cargo.toml)
arch=$(dpkg --print-architecture)
case $arch in amd64|arm64) ;; *) echo "Unsupported architecture: $arch" >&2; exit 1 ;; esac
out=$PWD/target/dist
mkdir -p "$out"
stage=$(mktemp -d "$PWD/target/pack-XXXXXX")
trap 'rm -rf "$stage"' EXIT
app=$stage/app
mkdir -p "$app/inference/vendor" "$app/licenses"
install -m755 target/release/{voicetype,voicetyped} "$app/"
install -Dm644 -t "$app/api/v2" api/v2/{transcription.proto,fixtures.json}
install -m644 LICENSE "$app/"
install -m644 icons/logo.svg "$app/"
install -m755 inference/serve.sh "$app/inference/"
for backend in cpu vulkan; do
  src=inference/vendor/$backend
  dest=$app/inference/vendor/$backend
  mkdir "$dest"
  cp -a "$src"/{llama-server,*.so*,LICENSE} "$dest/"
done
mkdir "$app/vendor"
cp -r vendor/{onnxruntime,silero} "$app/vendor/"
base=https://raw.githubusercontent.com
setup_fetch "$base/snakers4/silero-vad/63d4a2a7bfce8cd9bb39ed8fa0afcb5236d73e01/LICENSE" \
  target/packaging/silero-LICENSE 2e63e9a38b6e8fc0c7bc37ce174caca1862870856c6daf5697cfb785e925520b
setup_fetch "$base/microsoft/onnxruntime/v1.22.0/LICENSE" \
  target/packaging/onnxruntime-LICENSE 2f07c72751aed99790b8a4869cf2311df85a860b22ded05fa22803587a48922c
setup_fetch "$base/microsoft/onnxruntime/v1.22.0/ThirdPartyNotices.txt" \
  target/packaging/ThirdPartyNotices.txt e9e90971a8e75a9a8ac0c6412e29c1202d079998389915aa485f46c816c3b4cc
setup_fetch "$base/OpenByteDev/dlopen2/cc80e4a0a90d499b677fdf7743699b4b3a43a989/LICENSE" \
  target/packaging/dlopen2-LICENSE 39fa265207450e77c62e90c5594a06c085b655d8374c7ced4bf7894b6bd95dd2
python3 packaging/notices.py >"$app/licenses/Rust.txt"
cp target/packaging/{silero-LICENSE,onnxruntime-LICENSE,ThirdPartyNotices.txt} web/fonts/*.txt "$app/licenses/"
chmod -R u+rwX,go+rX "$app"
(
  cd "$app"
  sha256sum voicetype voicetyped api/v2/{transcription.proto,fixtures.json} >runtime.sha256
  find vendor inference -type f -print0 | sort -z | xargs -0 sha256sum >>runtime.sha256
)
install -m755 run.sh "$stage/"
tar -C "$stage" -czf "$out/voicetype-linux-$arch.tar.gz" app run.sh

deb=$stage/deb
mkdir -p "$deb"/{DEBIAN,usr/bin,usr/lib,usr/share/applications,usr/share/icons/hicolor/scalable/apps}
mv "$app" "$deb/usr/lib/voicetype"
ln -s ../lib/voicetype/voicetype "$deb/usr/bin/voicetype"
install -m644 icons/logo.svg "$deb/usr/share/icons/hicolor/scalable/apps/voicetype.svg"
install -m644 packaging/voicetype.desktop "$deb/usr/share/applications/"
cat >"$deb/DEBIAN/control" <<EOF
Package: voicetype
Version: $version
Architecture: $arch
Maintainer: Voice Type <sapountzis@users.noreply.github.com>
Description: Offline speech dictation for the X11 desktop
Depends: systemd, bash, coreutils, curl, ca-certificates, libwebkit2gtk-4.1-0, libgtk-3-0t64, libayatana-appindicator3-1, libasound2t64, libdbus-1-3, libssl3t64, libgomp1, libstdc++6, libc6 (>= 2.39)
Recommends: libvulkan1
EOF
chmod 755 "$deb/DEBIAN"
dpkg-deb --root-owner-group -Zzstd -z5 --build "$deb" "$out/voicetype-$arch.deb"
cd "$out"
sha256sum "voicetype-$arch.deb" "voicetype-linux-$arch.tar.gz" >"SHA256SUMS-$arch"
