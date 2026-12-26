#!/bin/bash
# Makes the installer from a finished build (run from Git Bash; needs Inno Setup 6).
#   moon/installer.sh <zeron source folder> <folder made by build.sh> <output folder>
set -eo pipefail
src=$1; app=$2; out=$3
here=$(cd "$(dirname "$0")" && pwd)
"$app/zeron.exe" --verify-package || { echo "this build is not complete"; exit 1; }
for dir in "$(cygpath -u "$LOCALAPPDATA")/Programs/Inno Setup 6" "/c/Program Files (x86)/Inno Setup 6" "/c/Program Files/Inno Setup 6"; do
  [ -f "$dir/ISCC.exe" ] && iscc="$dir/ISCC.exe" && break
done
[ -n "$iscc" ] || { echo "Inno Setup 6 was not found"; exit 1; }
MSYS2_ARG_CONV_EXCL='*' "$iscc" /Qp "/DPackageDir=$(cygpath -w "$app")" "/DSourceDir=$(cygpath -w "$src")" "/DOutputDir=$(cygpath -w "$out")" "$(cygpath -w "$here/moon.iss")"
version=$(sed -n 's/^#define AppVersion "\([0-9.]*\)".*/\1/p' "$here/moon.iss")
installer="Moon-$version-setup.exe"
(cd "$out" && sha256sum "$installer" > "$installer.sha256" && sha256sum --check "$installer.sha256")
