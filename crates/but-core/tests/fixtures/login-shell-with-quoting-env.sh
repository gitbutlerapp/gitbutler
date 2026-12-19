#!/bin/sh
# A login shell whose `env` is the one of coreutils 9.12, which quotes values for a shell to read
# unless told not to. It's run as `<this> -i -l -c <command>`.
env() {
  if [ "$QUOTING_STYLE" = literal ]; then
    echo "QUOTING_STYLE=literal"
    echo "DBUS_SESSION_BUS_ADDRESS=unix:path=/run/flatpak/bus"
    echo "LINES=first"
    echo "=second"
  else
    echo "DBUS_SESSION_BUS_ADDRESS='unix:path=/run/flatpak/bus'"
  fi
}
eval "$4"
