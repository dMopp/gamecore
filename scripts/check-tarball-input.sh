#!/usr/bin/env bash
# Checks that GameCore can be used as a flake input from a release tarball, the way
# docs/installation.md says:
#
#   inputs.gamecore.url = "https://github.com/dMopp/gamecore/archive/refs/tags/vVERSION.tar.gz";
#
# It packs a commit the way GitHub packs a tag (one top-level directory gamecore-VERSION/),
# serves the file on localhost under the same path, and builds a small NixOS configuration that
# takes it as an input: the module with the example settings of docs/installation.md, the unit, the checked
# configuration file, the daemon and the window.
#
#   scripts/check-tarball-input.sh [REPOSITORY [REF]]     (default: this repository, HEAD)
#
# Needs nix with flakes, git, python3. Nothing is installed or switched to.
set -euo pipefail

repository=${1:-$(git -C "$(dirname "$0")" rev-parse --show-toplevel)}
ref=${2:-HEAD}
version=$(git -C "$repository" show "$ref:Cargo.toml" | sed -n 's/^version = "\(.*\)"$/\1/p' | head -n 1)
[ -n "$version" ] || { echo "no version in Cargo.toml of $ref" >&2; exit 1; }

work=$(mktemp -d)
server=
cleanup() {
    [ -z "$server" ] || kill "$server" 2>/dev/null || true
    rm -rf "$work"
}
trap cleanup EXIT

path=dMopp/gamecore/archive/refs/tags
mkdir -p "$work/www/$path" "$work/flake"
git -C "$repository" archive --format=tar.gz --prefix="gamecore-$version/" \
    -o "$work/www/$path/v$version.tar.gz" "$ref"

port=$(python3 -c 'import socket; s = socket.socket(); s.bind(("127.0.0.1", 0)); print(s.getsockname()[1])')
python3 -m http.server --bind 127.0.0.1 --directory "$work/www" "$port" >"$work/server.log" 2>&1 &
server=$!
url=http://127.0.0.1:$port/$path/v$version.tar.gz
for _ in $(seq 50); do
    python3 -c "import urllib.request, sys; urllib.request.urlopen(sys.argv[1])" "$url" 2>/dev/null && break
    sleep 0.1
done

# The nixpkgs GameCore's own flake.lock names, so that nothing new is downloaded for the check
nixpkgs=$(git -C "$repository" show "$ref:flake.lock" |
    python3 -c 'import json, sys; print(json.load(sys.stdin)["nodes"]["nixpkgs"]["locked"]["url"])')

cat >"$work/flake/flake.nix" <<FLAKE
{
  inputs.nixpkgs.url = "$nixpkgs";
  inputs.gamecore = {
    url = "$url";
    inputs.nixpkgs.follows = "nixpkgs";
  };

  outputs = { nixpkgs, gamecore, ... }: {
    nixosConfigurations.check = nixpkgs.lib.nixosSystem {
      system = "x86_64-linux";
      modules = [
        gamecore.nixosModules.default
        {
          services.gamecore = {
            enable = true;
            ui.enable = true;
            settings = {
              games."wow.exe".name = "World of Warcraft";
              regex = gamecore.lib.templates.wine ++ [
                { name = "blizzard"; pattern = "^(wow|heroesofthestorm_x64)\\\\.exe\$"; priority = 50; x3d_mode = "frequency"; }
              ];
            };
          };
          boot.loader.grub.device = "nodev";
          fileSystems."/" = { device = "/dev/disk/by-label/nixos"; fsType = "ext4"; };
          system.stateVersion = "26.11";
        }
      ];
    };
  };
}
FLAKE

cd "$work/flake"
echo "== input: $url"
nix flake metadata --no-write-lock-file 2>/dev/null | sed -n '/Inputs:/,$p' || true
config=.#nixosConfigurations.check.config
echo "== unit, configuration file, daemon, window"
nix build --no-link --print-out-paths --print-build-logs --no-write-lock-file \
    "$config.systemd.units.\"gamecore.service\".unit" \
    "$config.environment.etc.\"gamecore/config.toml\".source" \
    "$config.services.gamecore.package" \
    "$config.services.gamecore.ui.package"
daemon=$(nix build --no-link --print-out-paths --no-write-lock-file "$config.services.gamecore.package")
echo "== $("$daemon/bin/gamecore" --version) from the tarball input"
[ "$("$daemon/bin/gamecore" --version)" = "gamecore $version" ]
echo "ok: GameCore $version works as a tarball input"
