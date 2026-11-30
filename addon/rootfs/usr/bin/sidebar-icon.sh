#!/bin/sh
# Checks the sidebar icon and says in the log how to finish installing it.
# Home Assistant's config folder is mounted read-only, so ergo never writes
# there: it only looks whether www/ergo-icons.js is current and loaded through
# frontend: extra_module_url in configuration.yaml. A copy of the file goes to
# the add-on's own config folder (/addon_configs/<id>_ergo/ on the host) for
# the user to copy. The `sidebar_icon` option turns this off.
set -eu

HA=/homeassistant
CONFIG=$HA/configuration.yaml
ICONS=/usr/share/ergo/ergo-icons.js
URL=/local/ergo-icons.js

grep -q '"sidebar_icon": *false' /data/options.json 2>/dev/null && exit 0

# Where the user can pick the file up (Samba, File editor, SSH).
if [ -d /config ]; then
  cmp -s "$ICONS" /config/ergo-icons.js || cp "$ICONS" /config/ergo-icons.js
fi

[ -d "$HA" ] || exit 0

if [ ! -f "$HA/www/ergo-icons.js" ]; then
  echo "sidebar icon: copy ergo-icons.js from the add-on's folder in addon_configs/ to www/ in the Home Assistant config folder (see the Documentation tab)"
elif ! cmp -s "$ICONS" "$HA/www/ergo-icons.js"; then
  echo "sidebar icon: www/ergo-icons.js is out of date; copy it again from the add-on's folder in addon_configs/ and raise ?v= in its extra_module_url entry"
fi

if [ -f "$CONFIG" ] && ! grep -q 'ergo-icons\.js' "$CONFIG"; then
  echo "sidebar icon: add this to configuration.yaml (merge it into an existing frontend: block), then restart Home Assistant:"
  echo "  frontend:"
  echo "    extra_module_url:"
  echo "      - $URL"
fi
exit 0
