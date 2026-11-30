#!/bin/sh
# nginx serves the UI and proxies the API; ergo is the main process, so it
# gets the stop signal and shuts down cleanly. If either dies, /health (which
# goes through nginx to ergo) fails and the container healthcheck restarts us.
#
# This script runs as root for the start-up chores only; ergo itself runs as
# the unprivileged ergo user.
set -e

# The sidebar icon is a nicety: never let it stop the add-on starting.
/usr/bin/sidebar-icon.sh || echo "sidebar icon: setup failed, see DOCS"

# ergo owns its data (earlier versions ran as root and left root-owned files)
# and the folder for the API socket, which nginx's workers connect to.
mkdir -p /data /run/ergo
find /data -not -user ergo -exec chown ergo:ergo {} +
chown ergo:ergo /run/ergo

nginx -g 'daemon off;' &

exec su-exec ergo:ergo /usr/bin/ergo serve
