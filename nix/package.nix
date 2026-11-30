# Built with the default features, the A/B measurement (`measure`) among them. `withMeasure = false`
# leaves it out, as `cargo build --no-default-features` does.
{ lib, rustPlatform, withMeasure ? true }:

rustPlatform.buildRustPackage {
  pname = "gamecore";
  buildNoDefaultFeatures = !withMeasure;
  version = (lib.importTOML ../Cargo.toml).package.version;

  src = lib.fileset.toSource {
    root = ../.;
    # tests/fixtures: the /sys and /proc trees the hardware tests read
    fileset = lib.fileset.unions [ ../Cargo.toml ../Cargo.lock ../src ../tests/fixtures ];
  };
  cargoLock.lockFile = ../Cargo.lock;

  meta = {
    description = "Per-game system tuning daemon: X3D cache mode, power profile, sched_ext scheduler, priorities, core pinning and more";
    homepage = "https://github.com/dMopp/gamecore";
    license = lib.licenses.mit;
    mainProgram = "gamecore";
    platforms = lib.platforms.linux;
  };
}
