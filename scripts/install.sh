#!/bin/sh
set -eu
cd "$(dirname "$0")/.."
config_dir=${XDG_CONFIG_HOME:-"$HOME/.config"}
bin_dir="$HOME/.local/bin"
install -d "$bin_dir" "$config_dir/systemd/user"
# Replace executables atomically, including while a previous version is running.
for name in vigild vigilctl; do
    install -m 755 "target/release/$name" "$bin_dir/.$name.new"
    mv -f "$bin_dir/.$name.new" "$bin_dir/$name"
done
install -Dm644 packaging/vigilctl.1 "$HOME/.local/share/man/man1/vigilctl.1"
install -m 644 packaging/vigil.service "$config_dir/systemd/user/vigil.service"
install -m 644 packaging/vigil-tray.service "$config_dir/systemd/user/vigil-tray.service"
systemctl --user daemon-reload
printf 'Installed Vigil. Set up %s/vigil/config.kdl and run vigild --check-config before starting.\n' "$config_dir"
