#!/bin/sh
# Run the ignored Rust write test on a real daemon with its own bus, keyfiles and network namespace.
set -eu
test -x "${1:?Pass the network test executable printed by cargo test --no-run}"
exec bwrap --die-with-parent --new-session --unshare-all --uid 0 --gid 0 \
    --ro-bind /usr /usr --symlink usr/bin /bin --symlink usr/lib /lib --symlink usr/lib /lib64 \
    --proc /proc --dev /dev --dir /sys --tmpfs /etc --tmpfs /tmp --tmpfs /run --tmpfs /var \
    --ro-bind "$(realpath "$1")" /network-tests --chdir /tmp --clearenv \
    --setenv PATH /usr/bin:/bin --setenv HOME /tmp/home \
    --setenv DBUS_SYSTEM_BUS_ADDRESS unix:path=/run/doroshell-nm-test/bus -- /bin/sh -eu <<'FIXTURE'
umask 077
mkdir -p /run/doroshell-nm-test /run/NetworkManager /var/lib/NetworkManager /etc/NetworkManager/system-connections /tmp/home
echo 'root:x:0:0:root:/tmp/home:/bin/sh' >/etc/passwd
echo 'root:x:0:' >/etc/group
dbus-uuidgen --ensure=/etc/machine-id
cat >/tmp/bus.conf <<'BUS'
<busconfig><type>system</type><listen>unix:path=/run/doroshell-nm-test/bus</listen><auth>EXTERNAL</auth>
<policy context="default"><allow user="*"/><allow own="*"/><allow send_destination="*"/><allow receive_sender="*"/></policy></busconfig>
BUS
dbus-daemon --config-file=/tmp/bus.conf --fork --nopidfile
printf '[main]\nplugins=keyfile\nauth-polkit=false\ndns=none\nrc-manager=unmanaged\n' >/etc/NetworkManager/NetworkManager.conf
NetworkManager --no-daemon >/tmp/nm.log 2>&1 &
export DOROSHELL_PRIVATE_NM_PID=$!
gdbus wait --system --timeout 8 org.freedesktop.NetworkManager || { cat /tmp/nm.log; exit 1; }
NetworkManager --version
/network-tests --list | grep -Fxq 'nm::tests::real_profile_edits_preserve_rich_settings: test'
/network-tests --ignored --exact nm::tests::real_profile_edits_preserve_rich_settings
FIXTURE
