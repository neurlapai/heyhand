#!/bin/sh
# Starts the virtual display and window manager, then heyhand-host from the mounted build.
set -e
# A restarted container still has the last X server's lock.
rm -f /tmp/.X1-lock /tmp/.X11-unix/X1
Xvfb :1 -screen 0 "${SCREEN:-1920x1080x24}" -nolisten tcp &
for _ in $(seq 50); do xdpyinfo >/dev/null 2>&1 && break; sleep 0.1; done
xsetroot -solid '#2e5c8a'
openbox &
sleep 0.3
# ADVERTISE is the address put in the pairing URL, when the default (this
# container's own address) is not the one the controller will use.
exec /opt/heyhand/heyhand-host ${ADVERTISE:+--advertise "$ADVERTISE"} "$@"
