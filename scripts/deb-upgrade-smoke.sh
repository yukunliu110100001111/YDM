#!/usr/bin/env bash
# Exercise real deb extraction and minisign verification using disposable
# fixture packages. Never install a system package or touch the real library.
set -euo pipefail
[[ $(uname -s) == Linux ]] || { echo "Requires Linux" >&2; exit 2; }
installer=$(cd "$(dirname "$0")" && pwd)/local_install.py
scratch=$(mktemp -d)
trap 'rm -rf -- "$scratch"' EXIT
cd "$scratch"
minisign -G -W -p pub -s key >/dev/null
base64 -w0 pub >trusted-key
mkdir -p fixture/DEBIAN fixture/usr/bin data
printf 'keep' >data/ydm.db
for v in 1 2; do
    cat >fixture/DEBIAN/control <<CONTROL
Package: ydm-fixture
Version: $v
Architecture: all
Maintainer: Test <test@example.invalid>
Description: disposable test data
CONTROL
    for name in ydm-app ydm-native-host; do
        echo "stub $v" >fixture/usr/bin/$name
        chmod +x fixture/usr/bin/$name
    done
    dpkg-deb --build fixture "$v.deb" >/dev/null
    minisign -S -s key -m "$v.deb" -x "$v.sig"
    base64 -w0 "$v.sig" >"$v.sig.b64"
done

install_fixture() {
    python3 "$installer" "$1" --sha256 "$(sha256sum "$1" | awk '{print $1}')" \
        --prefix "$scratch/install" --signature "$2" --public-key "$scratch/trusted-key" --apply
}

install_fixture 1.deb 1.sig.b64
if install_fixture 2.deb 1.sig.b64 >/dev/null 2>&1; then
    echo "Accepted the wrong signature" >&2
    exit 1
fi
grep -qx 'stub 1' install/current/program/ydm-app
install_fixture 2.deb 2.sig.b64
grep -qx 'stub 2' install/current/program/ydm-app
install_fixture install/previous-*/installer.deb install/previous-*/installer.sig
grep -qx 'stub 1' install/current/program/ydm-app
grep -qx 'keep' data/ydm.db
echo 'PASS disposable signatures, rejection, upgrade, rollback and data sentinel'
