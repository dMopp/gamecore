{
  description = "GameCore – per-game system tuning for Linux: X3D cache mode, power profile, sched_ext scheduler, priorities, core pinning and more";

  inputs.nixpkgs.url = "https://channels.nixos.org/nixos-unstable/nixexprs.tar.zst";

  outputs = { self, nixpkgs }:
    let
      systems = [ "x86_64-linux" "aarch64-linux" ];
      forAll = f: nixpkgs.lib.genAttrs systems (s: f nixpkgs.legacyPackages.${s});
    in
    {
      packages = forAll (pkgs: rec {
        gamecore = pkgs.callPackage ./nix/package.nix { };
        # The window (GTK4/libadwaita); a program of its own in ui/
        gamecore-ui = pkgs.callPackage ./nix/ui-package.nix { };
        # The same window with an application id and a title of its own, to try a new design
        # beside the installed one: nix run .#gamecore-ui-preview
        gamecore-ui-preview = pkgs.callPackage ./nix/ui-package.nix { preview = true; };
        default = gamecore;
      });

      # services.gamecore.{enable,settings}; builds the package with the importing system's nixpkgs
      nixosModules.default = ./nix/module.nix;

      # The templates of `gamecore template` as Nix values, for services.gamecore.settings:
      #   settings.regex = inputs.gamecore.lib.templates.wine ++ [ { name = "mine"; … } ];
      lib.templates.wine = (builtins.fromTOML (builtins.readFile ./src/templates/wine.toml)).regex;

      # System tests (NixOS VM); see nix/tests. x86_64 only: the VM needs KVM to be quick.
      checks.x86_64-linux = import ./nix/tests {
        inherit self;
        pkgs = nixpkgs.legacyPackages.x86_64-linux;
      };

      devShells = forAll (pkgs: {
        default = pkgs.mkShell {
          packages = with pkgs; [ cargo rustc clippy rustfmt ];
        };
        # For the UI in ui/: `nix develop .#ui`, then `cargo run` inside ui/.
        ui = pkgs.mkShell {
          nativeBuildInputs = with pkgs; [ cargo rustc clippy rustfmt pkg-config ];
          buildInputs = with pkgs; [ gtk4 libadwaita ];
          packages = with pkgs; [
            weston # headless compositor for the smoke test (ui/tests)
            dbus # a session bus of its own for the same test
            grim # screenshots of the headless compositor
          ];
        };
        # The project website (website/): `nix develop .#website -c scripts/website.py check`
        # builds it with Hugo and checks links and HTML (vnu); .github/workflows/pages.yml
        # runs the same. Versions come from flake.lock.
        website = pkgs.mkShell {
          packages = with pkgs; [
            git # links into the repository: scripts/website.py checks them against git ls-files
            hugo
            python3
            validator-nu
          ];
        };
      });
    };
}
