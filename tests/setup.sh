#!/usr/bin/env bash
# voicetype/setup under a scratch HOME, in a scratch copy of voicetype. Downloads, the Rust toolchain, the build and
# the system probes (uname, pkg-config, ldconfig) are fakes; no network, no real build.
# shellcheck disable=SC2016  # checks are bash expressions, evaluated by t_check
set -euo pipefail
here=$(dirname "$(readlink -f "$0")")
export SETUP_YES=1
# shellcheck source-path=SCRIPTDIR source=lib/setup-test.sh
source "$here/lib/setup-test.sh"
t_init
vt=$T_SCRATCH/voicetype setup=$T_SCRATCH/voicetype/setup link=$HOME/.local/bin/voicetype
mkdir -p "$vt/inference"
cp -r "$here/../setup" "$here/../run.sh" "$here/../lib" "$vt/"

# The build: records its arguments and leaves a binary, untouched when it already exists.
cat >"$vt/cargo.sh" <<EOF
#!/bin/sh
echo "cargo.sh \$*" >>"$CALLS"
mkdir -p "$vt/target/release"
if [ ! -e "$vt/target/release/voicetype" ]; then
  cat >"$vt/target/release/voicetype" <<'STUB'
#!/bin/sh
echo "voicetype \$*" >>"$CALLS"
STUB
  chmod +x "$vt/target/release/voicetype"
fi
EOF
chmod +x "$vt/cargo.sh"

# Downloads: a stand-in per file. rustup-init leaves a fake cargo and rustup.
t_fake curl "$(cat <<EOF
out=; prev=; for a in "\$@"; do [ "\$prev" = -o ] && out=\$a; prev=\$a; done
url=\${!#}
case \$url in *"\${FAKE_CURL_FAIL:-no-such-url}"*) exit 22 ;; esac
case \$url in
  */rustup-init) printf '#!/bin/sh\nmkdir -p "\$CARGO_HOME/bin"\nfor c in cargo rustup; do printf "#!/bin/sh\\\\nexit 0\\\\n" >"\$CARGO_HOME/bin/\$c"; chmod +x "\$CARGO_HOME/bin/\$c"; done\n' >"\$out" ;;
  *) echo stand-in >"\$out" ;;
esac
EOF
)"
# The checksum check: records the pinned sum it is given, and passes unless FAKE_SHA_BAD is set.
t_fake sha256sum 'cat >>"$CALLS"; [ -z "${FAKE_SHA_BAD:-}" ]'
t_fake tar 'd=${!#}; printf "#!/bin/sh\n" >"$d/llama-server"; chmod +x "$d/llama-server"'
t_fake unzip 'd=${!#}; m=$4; : >"$d/${m##*/}"'
t_fake dpkg-deb "$(cat <<'EOF'
deb=$2 root=$3 name=${2##*/}; name=${name%%_*}
case $deb in *_arm64.deb) tri=aarch64-linux-gnu ;; *) tri=x86_64-linux-gnu ;; esac
mkdir -p "$root/usr/lib/$tri/pkgconfig"
printf 'prefix=/usr\n' >"$root/usr/lib/$tri/pkgconfig/$name.pc"
ln -sfn "$name.so.0" "$root/usr/lib/$tri/$name.so"
EOF
)"
t_fake cc
t_fake uname 'case "$1" in -s) echo Linux ;; -m) echo "${FAKE_ARCH:-x86_64}" ;; esac'
t_fake pkg-config 'shift; for m in "$@"; do case " ${FAKE_PKG_MISSING:-} " in *" $m "*) exit 1 ;; esac; done'
t_fake ldconfig 'for l in ${FAKE_LIBS-libwebkit2gtk-4.1.so.0 libayatana-appindicator3.so.1 libvulkan.so.1}; do printf "\t%s (libc6,x86-64) => /lib/%s\n" "$l" "$l"; done'

noble=$HOME/os-noble fedora=$HOME/os-fedora
printf 'PRETTY_NAME="Linux Mint 22.3"\nID=linuxmint\nUBUNTU_CODENAME=noble\n' >"$noble"
printf 'PRETTY_NAME="Fedora Linux 41"\nID=fedora\nVERSION_CODENAME=""\n' >"$fedora"
export SETUP_TEST_OS_RELEASE=$noble
# A stock Ubuntu 24.04 desktop: no webkit2gtk-4.1 headers, so the sysroot is unpacked.
export FAKE_PKG_MISSING="webkit2gtk-4.1 javascriptcoregtk-4.1 libsoup-3.0"
# shellcheck disable=SC2329  # used inside t_check expressions
steps() { grep '^▸' <<<"$OUT" | tr '\n' '/'; }

t_run "$setup" --help
t_check "--help exits 0" '[ $RC = 0 ]'
t_out "--help names the flags" "--backend auto|vulkan|cpu"
t_out "--help names the sizes" "about 2.9 GB"

t_run "$setup" --bogus
t_check "an unknown flag exits 2" '[ $RC = 2 ]'

t_unfake cc
t_run "$setup"
t_check "a missing command exits 2" '[ $RC = 2 ]'
t_out "it is named with how to get it" "cc: apt install build-essential"
t_check "nothing is changed before the platform check passes" '[ ! -e "$vt/state" ] && [ ! -e "$vt/.toolchain" ]'
t_fake cc

FAKE_ARCH=riscv64 t_run "$setup"
t_check "an unsupported machine exits 2" '[ $RC = 2 ]'
t_out "the machine is named" "this is riscv64"

FAKE_PKG_MISSING="$FAKE_PKG_MISSING alsa" t_run "$setup"
t_check "missing headers exit 2" '[ $RC = 2 ]'
t_out "they are named with the package" "alsa headers: apt install libasound2-dev"

FAKE_LIBS="libwebkit2gtk-4.1.so.0" t_run "$setup"
t_check "a missing tray library exits 2" '[ $RC = 2 ]'
t_out "it is named with the package" "apt install libayatana-appindicator3-1"

SETUP_TEST_OS_RELEASE=$fedora FAKE_PKG_MISSING="webkit2gtk-4.1 libsoup-3.0" t_run "$setup"
t_check "another distribution without the webkit headers exits 2" '[ $RC = 2 ]'
t_out "it says the downloaded headers are Ubuntu 24.04's" "pinned to Ubuntu 24.04 and this is Fedora Linux 41"
t_out "it names the missing modules" "pkg-config modules webkit2gtk-4.1 libsoup-3.0"
t_out "and their packages, which setup offers to install where apt-get is" "apt install libwebkit2gtk-4.1-dev libsoup-3.0-dev"
t_check "still nothing is changed" '[ ! -e "$vt/state" ]'

# First run: x86-64 with a Vulkan GPU

t_run "$setup"
t_check "setup exits 0" '[ $RC = 0 ]'
t_check "the steps run in order" '[ "$(steps)" = "▸ Rust toolchain/▸ build headers/▸ ONNX Runtime/▸ Silero VAD model/▸ build voicetype/▸ llama.cpp CPU/▸ llama.cpp Vulkan/▸ speech recognition/▸ voicetype command/" ]'
t_out "the download size is shown" "2.52 GB of speech files"
t_called "rustup-init is the x86-64 one" "static.rust-lang.org/rustup/archive/1.29.3/x86_64-unknown-linux-gnu/rustup-init"
t_called "and checked against its pin" "b1c8cb14e30889e7e2999e6b69e62d9e9b9ffc0f4df8180564d306d9680e6c55"
t_called "the .debs are the amd64 ones" "libwebkit2gtk-4.1-dev_2.52.6-0ubuntu0.24.04.2_amd64.deb"
t_check "the .pc files point into the sysroot" 'grep -qx "prefix=$vt/.toolchain/sysroot/usr" "$vt/.toolchain/sysroot/usr/lib/x86_64-linux-gnu/pkgconfig/libsoup-3.0-dev.pc"'
t_check "the .so links point at the system libraries" '[ "$(readlink "$vt/.toolchain/sysroot/usr/lib/x86_64-linux-gnu/libsoup-3.0-dev.so")" = /usr/lib/x86_64-linux-gnu/libsoup-3.0-dev.so.0 ]'
t_called "ONNX Runtime is the x86-64 wheel" "onnxruntime-1.22.0-cp312-cp312-manylinux_2_27_x86_64"
t_check "ONNX Runtime is unpacked" '[ -f "$vt/vendor/onnxruntime/libonnxruntime.so.1.22.0" ] && [ ! -e "$vt/vendor/onnxruntime.whl" ]'
t_check "Silero is in place" '[ -f "$vt/vendor/silero/silero_vad-6.3.onnx" ]'
t_called "the release build runs" "cargo.sh build --release --locked"
t_called "llama.cpp is the Vulkan x86-64 build" "releases/download/b12845/llama-b12845-bin-ubuntu-vulkan-x64.tar.gz"
t_called "checked against its pin" "ac8bd88c03ee9b7507ac63132d95919b2ab6b7fb76a7f861404c95c74912018c"
t_check "both backends are available" '[ -x "$vt/inference/vendor/cpu/llama-server" ] && [ -x "$vt/inference/vendor/vulkan/llama-server" ]'
t_called "models go through the CLI" "voicetype setup --non-interactive --yes"
t_check "the command links run.sh" '[ "$(readlink "$link")" = "$vt/run.sh" ]'
t_out "a PATH without ~/.local/bin is warned about" "$HOME/.local/bin is not on PATH"
t_out "what is left names how to start" "start voicetype with \`voicetype\`"
t_check "the log has a dated header" 'grep -q "=== voicetype setup, " "$vt/state/setup.log"'
t_check "no plugin is touched" '! grep -q "^claude" "$CALLS"'

export PATH=$PATH:$HOME/.local/bin
: >"$CALLS"
t_run "$setup"
t_check "a rerun exits 0" '[ $RC = 0 ]'
t_out "the build is up to date" "already up to date"
t_check "a rerun downloads nothing" '! grep -q "^curl" "$CALLS"'
t_out "nothing is left" "Nothing left to do."

: >"$CALLS"
t_run "$setup" --backend cpu
t_called "backend selection reaches the CLI" "voicetype setup --non-interactive --yes --backend cpu"
: >"$CALLS"
t_run "$setup" --build-only
t_check "package builds skip model setup" '[ $RC = 0 ] && ! grep -q "^voicetype " "$CALLS"'

rm -rf "$vt/.toolchain" "$vt/vendor" "$vt/inference/vendor"
: >"$CALLS"
FAKE_ARCH=aarch64 t_run "$setup"
t_check "arm64 exits 0" '[ $RC = 0 ]'
t_called "rustup-init is the arm64 one" "rustup/archive/1.29.3/aarch64-unknown-linux-gnu/rustup-init"
t_called "the .debs are the arm64 ones" "libwebkit2gtk-4.1-dev_2.52.6-0ubuntu0.24.04.2_arm64.deb"
t_called "with their own pins" "84e962a92a08ae6abb83705a0dc6566984b27e38615e18137b9bc8f317cd855e"
t_check "the sysroot links point at the arm64 libraries" '[ "$(readlink "$vt/.toolchain/sysroot/usr/lib/aarch64-linux-gnu/libsoup-3.0-dev.so")" = /usr/lib/aarch64-linux-gnu/libsoup-3.0-dev.so.0 ]'
t_called "ONNX Runtime is the arm64 wheel" "onnxruntime-1.22.0-cp312-cp312-manylinux_2_27_aarch64"
t_called "checked against its pin" "eef8a932b2529275550c27ea12afd530b1d48907c3854c52e35f34943d386e37"
t_called "arm64 CPU build" "llama-b12845-bin-ubuntu-arm64.tar.gz"
# Another distribution with its own -dev packages

rm -rf "$vt/.toolchain/sysroot" "$vt/.toolchain/sysroot.done"
SETUP_TEST_OS_RELEASE=$fedora FAKE_PKG_MISSING='' t_run "$setup"
t_check "another distribution with the webkit headers exits 0" '[ $RC = 0 ]'
t_out "and uses them" "skipped: the system's -dev packages are used"
t_check "without a sysroot" '[ ! -e "$vt/.toolchain/sysroot" ]'

rm -rf "$vt/vendor/silero"
FAKE_CURL_FAIL=silero t_run "$setup"
t_check "a failing download exits non-zero" '[ $RC != 0 ]'
t_out "the failed step is named" "setup failed at: Silero VAD model. Log: $vt/state/setup.log"
t_run "$setup"
t_check "a rerun fetches it" '[ $RC = 0 ] && [ -f "$vt/vendor/silero/silero_vad-6.3.onnx" ]'

rm "$link"; echo "not ours" >"$link"
t_run "$setup"
t_check "a file at the link stops setup" '[ $RC != 0 ] && [ "$(cat "$link")" = "not ours" ]'
t_out "the step is named" "setup failed at: voicetype command"
rm "$link"; ln -s "$T_SCRATCH/other-launcher" "$link"
t_run "$setup"
t_check "a link outside this checkout is kept" '[ $RC != 0 ] && [ "$(readlink "$link")" = "$T_SCRATCH/other-launcher" ]'
ln -sfn "$vt/old-launcher" "$link"
t_run "$setup"
t_check "a link into this checkout is replaced" '[ $RC = 0 ] && [ "$(readlink "$link")" = "$vt/run.sh" ]'

mkdir -p "$HOME/.config/autostart" && : >"$HOME/.config/autostart/voicetype.desktop"
t_run "$setup" --uninstall
t_check "--uninstall exits 0 and removes the link" '[ $RC = 0 ] && [ ! -e "$link" ] && [ ! -L "$link" ]'
t_out "it says what it keeps and how to delete it" "rm -rf .toolchain target vendor inference/vendor inference/models inference/cache state"
t_out "it points at Start at login" "Start at login is still on"
t_run "$setup" --uninstall
t_out "a second --uninstall finds no link" "no link"
t_end
