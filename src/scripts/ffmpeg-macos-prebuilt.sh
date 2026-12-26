#!/usr/bin/env bash
# Builds FFmpeg and the four codec libraries it links, for one Mac
# architecture, into a folder that is then kept: the Intel release build
# downloads it instead of compiling it.
#
#   scripts/ffmpeg-macos-prebuilt.sh OUT-DIR [PREFIX]
#
# Homebrew stopped building packages for Intel Macs in 2026, so installing
# libvpx, SVT-AV1 and dav1d there compiles them, and cmake before them.
# Here they come from their own sources, pinned with FFmpeg's in
# scripts/ci/deps.lock, and are built for the oldest macOS the app runs
# on, which Homebrew's never were.
#
# PREFIX is where the result is used as well as built: every library
# carries its full path there, so the archive is unpacked to the same
# place and nothing in it is rewritten. It has to be empty, and it is left
# as it was built. OUT-DIR gets the archive and the sources it was made
# from, which are published beside it.
#
# Run by .github/workflows/ffmpeg-intel-mac.yml. Builds for the machine's
# own architecture, and needs cmake, ninja, meson, pkg-config, and nasm on
# Intel.
set -euo pipefail

scripts=$(cd "$(dirname "$0")" && pwd)
ci=$(cd "$scripts/../../scripts/ci" && pwd)
mkdir -p "${1:?usage: $0 OUT-DIR [PREFIX]}"
out=$(cd "$1" && pwd)
prefix=${2:-/opt/concat-ffmpeg}
export MACOSX_DEPLOYMENT_TARGET=${MACOSX_DEPLOYMENT_TARGET:-12.0}
arch=$(uname -m)
jobs=$(sysctl -n hw.ncpu)
# Room in each library's header for the longer path the app's bundle gives it.
export LDFLAGS="-Wl,-headerpad_max_install_names"
# Only what is built here: a machine's Homebrew must not end up inside.
export PKG_CONFIG_LIBDIR="$prefix/lib/pkgconfig"

if [ -n "$(ls -A "$prefix" 2>/dev/null)" ]; then
  echo "$prefix is not empty; the build starts from an empty one" >&2
  exit 1
fi
mkdir -p "$prefix/licenses" "$out/sources"
work=$(mktemp -d)
echo "Working in $work"

# Each source, by its row in deps.lock, unpacked to a folder of its own.
names=(libvpx svt-av1 opus dav1d ffmpeg)
get() {
  local url base file
  url=$("$ci/fetch.sh" --url "source-$1")
  base=$(basename "$url")
  # GitHub names a tag's archive after the tag alone.
  case $base in v[0-9]*) base=$1-$base ;; esac
  file=$out/sources/$base
  "$ci/fetch.sh" "source-$1" "$file"
  mkdir -p "$work/$1"
  tar -xf "$file" -C "$work/$1" --strip-components 1
}

build() {
  case $1 in
    libvpx)
      mkdir "$work/libvpx/out"
      cd "$work/libvpx/out"
      # Named, since configure refuses a macOS newer than itself. The
      # oldest macOS comes from MACOSX_DEPLOYMENT_TARGET.
      ../configure --prefix="$prefix" --target="$arch-darwin21-gcc" \
        --disable-dependency-tracking --disable-examples --disable-tools \
        --disable-docs --disable-unit-tests --enable-pic \
        --enable-runtime-cpu-detect --enable-shared --disable-static \
        --enable-vp9-highbitdepth
      make -j"$jobs"
      make install
      ;;
    svt-av1)
      cd "$work/svt-av1"
      cmake -S . -B out -G Ninja -DCMAKE_BUILD_TYPE=Release \
        -DCMAKE_INSTALL_PREFIX="$prefix" -DCMAKE_INSTALL_LIBDIR=lib \
        -DBUILD_SHARED_LIBS=ON -DBUILD_APPS=OFF -DBUILD_TESTING=OFF -DNATIVE=OFF
      cmake --build out
      cmake --install out
      ;;
    opus)
      cd "$work/opus"
      ./configure --prefix="$prefix" --disable-static --disable-doc \
        --disable-extra-programs --disable-dependency-tracking
      make -j"$jobs"
      make install
      ;;
    dav1d)
      cd "$work/dav1d"
      meson setup out --prefix="$prefix" --libdir=lib --buildtype=release \
        --default-library=shared -Denable_tests=false -Denable_tools=false
      meson compile -C out
      meson install -C out
      ;;
  esac
}

# Runs one step for every name at once, each with a log of its own, and
# shows the log of any that fails.
together() {
  local step=$1 name failed=0 i=0 pids=()
  shift
  for name in "$@"; do
    ( set -e; "$step" "$name" ) > "$work/$step-$name.log" 2>&1 &
    pids+=($!)
  done
  for name in "$@"; do
    if wait "${pids[$i]}"; then
      echo "$step $name: done"
    else
      failed=1
      echo "== $step $name failed"
      tail -n 60 "$work/$step-$name.log"
    fi
    i=$((i + 1))
  done
  return "$failed"
}

together get "${names[@]}"
together build libvpx svt-av1 opus dav1d

# Every library known by its full path, whatever its own build called it.
libraries() { find "$prefix/lib" -name '*.dylib' -type f; }
while IFS= read -r file; do
  id=$(otool -D "$file" | tail -n 1)
  install_name_tool -id "$prefix/lib/$(basename "$id")" "$file"
done < <(libraries)

# FFmpeg itself, by the script every other Mac build uses, from the pinned
# source: put where that script looks before it downloads one.
version=$(tr -d '[:space:]' < "$work/ffmpeg/RELEASE")
mkdir "$work/tree"
mv "$work/ffmpeg" "$work/tree/ffmpeg-$version"
FFMPEG_VERSION=$version FFMPEG_WORK_DIR=$work/tree "$scripts/ffmpeg-macos.sh" "$prefix"

# Every licence, and what this is.
keep() { cp "$2" "$prefix/licenses/$1-$(basename "$2")"; }
keep libvpx "$work/libvpx/LICENSE"
keep libvpx "$work/libvpx/PATENTS"
keep svt-av1 "$work/svt-av1/LICENSE.md"
keep svt-av1 "$work/svt-av1/PATENTS.md"
keep opus "$work/opus/COPYING"
keep dav1d "$work/dav1d/COPYING"
keep ffmpeg "$work/tree/ffmpeg-$version/COPYING.LGPLv2.1"
keep ffmpeg "$work/tree/ffmpeg-$version/LICENSE.md"
{
  echo "FFmpeg and its codec libraries for macOS $MACOSX_DEPLOYMENT_TARGET and later, $arch."
  echo "Built by src/scripts/ffmpeg-macos-prebuilt.sh, for use at $prefix, from:"
  for name in "${names[@]}"; do
    echo "  $("$ci/fetch.sh" --url "source-$name")"
  done
} > "$prefix/README.txt"

# Nothing from the machine it was built on, and nothing newer than the
# oldest macOS.
bad=0
while IFS= read -r file; do
  while IFS= read -r path; do
    case $path in
      "$prefix"/lib/*)
        if [ ! -f "$path" ]; then
          echo "$file loads $path, which is not there" >&2
          bad=1
        fi
        ;;
      /usr/lib/* | /System/Library/*) ;;
      *)
        echo "$file loads $path, from outside $prefix" >&2
        bad=1
        ;;
    esac
  done < <(otool -L "$file" | awk 'NR > 1 { print $1 }')
done < <(libraries)
[ "$bad" = 0 ]
"$ci/check-min-os.sh" "$prefix" "$MACOSX_DEPLOYMENT_TARGET" --enforce

# And it works: loaded by a program, with every codec Concat asks it for.
cat > "$work/try.c" <<'C'
#include <libavcodec/avcodec.h>
#include <libavutil/avutil.h>
#include <stdio.h>
int main(void) {
    const char *encoders[] = {"libvpx-vp9", "libsvtav1", "libopus",
                              "h264_videotoolbox", "hevc_videotoolbox", "aac_at", 0};
    int missing = 0;
    for (int i = 0; encoders[i]; i++)
        if (!avcodec_find_encoder_by_name(encoders[i])) {
            missing = 1;
            printf("no encoder %s\n", encoders[i]);
        }
    if (!avcodec_find_decoder_by_name("libdav1d")) {
        missing = 1;
        printf("no decoder libdav1d\n");
    }
    printf("FFmpeg %s, %s\n", av_version_info(), avcodec_license());
    return missing;
}
C
cc "$work/try.c" -I"$prefix/include" -L"$prefix/lib" -lavcodec -lavutil -o "$work/try"
"$work/try"

# What a build needs, and nothing else that was installed.
archive=$out/ffmpeg-macos-$arch-$version.tar.xz
folder=$(basename "$prefix")
tar -cJf "$archive" -C "$(dirname "$prefix")" \
  --exclude '*.a' --exclude '*.la' --exclude "$folder/lib/cmake" \
  "$folder/include" "$folder/lib" "$folder/licenses" "$folder/README.txt"
ls -lh "$archive"
shasum -a 256 "$archive"
