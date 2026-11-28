#!/bin/bash
# Builds what Elastic Beanstalk's Amazon Linux platform gets for the Rust backend, the counterpart of the beanstalkBundle
# task in backend/build.gradle.kts:
#
#   Procfile                          starts bin/bnplanner (paths in it are relative to the root of the bundle)
#   bin/bnplanner                     the arm64 release binary
#   .platform/hooks/prebuild/*.sh     the certificate and the passwords, before nginx and the planner start
#   .platform/confighooks/prebuild/   the same hooks, so they also run when only the settings change
#   .platform/nginx/conf.d/https.conf https for CloudFront
#
# Usage: bundle.sh <binary> <output.zip>, run from anywhere. Uses zip, or Python when zip isn't there.
set -euo pipefail

if [ $# -ne 2 ]; then
  echo "Usage: $0 <binary> <output.zip>" >&2
  exit 2
fi

here=$(cd "$(dirname "$0")" && pwd)
binary=$1
output=$2
case "$output" in
  /*) ;;
  *) output="$PWD/$output" ;;
esac

if [ ! -f "$binary" ]; then
  echo "No binary at $binary" >&2
  exit 1
fi

stage=$(mktemp -d)
trap 'rm -rf "$stage"' EXIT

install -d "$stage/bin"
install -m 755 "$binary" "$stage/bin/bnplanner"
install -m 644 "$here/Procfile" "$stage/Procfile"
cp -R "$here/.platform" "$stage/.platform"
install -d "$stage/.platform/confighooks"
cp -R "$here/.platform/hooks/prebuild" "$stage/.platform/confighooks/prebuild"
find "$stage/.platform" -name '*.sh' -exec chmod 755 {} +
find "$stage/.platform" -name '*.conf' -exec chmod 644 {} +

rm -f "$output"
if command -v zip > /dev/null; then
  (cd "$stage" && zip -q -r -X "$output" Procfile bin .platform)
else
  # Without zip (Git Bash on Windows): Python, setting the modes itself, as Windows has no execute bit to copy
  # The first that runs: Windows may have a python3 that only points to the Microsoft Store
  python=
  for candidate in python3 python; do
    if "$candidate" -c "" 2> /dev/null; then
      python=$candidate
      break
    fi
  done
  if [ -z "$python" ]; then
    echo "Neither zip nor Python is there to build the bundle with" >&2
    exit 1
  fi
  "$python" - "$stage" "$output" <<'EOF'
import os, sys, zipfile
stage, output = sys.argv[1], sys.argv[2]
with zipfile.ZipFile(output, "w", zipfile.ZIP_DEFLATED) as bundle:
    for root, dirs, files in os.walk(stage):
        dirs.sort()
        for name in sorted(files):
            path = os.path.join(root, name)
            arcname = os.path.relpath(path, stage).replace(os.sep, "/")
            executable = arcname == "bin/bnplanner" or arcname.endswith(".sh")
            info = zipfile.ZipInfo.from_file(path, arcname)
            info.external_attr = ((0o100755 if executable else 0o100644) << 16)
            info.create_system = 3  # Unix, so the modes are read
            with open(path, "rb") as source:
                bundle.writestr(info, source.read(), zipfile.ZIP_DEFLATED)
EOF
fi

echo "Built $output"
