# `features`: Cargo features to build in. The packages build none; the system test `measure` builds
# the A/B measurement in (`[ "measure" ]`), which is planned for 0.1.0-beta.2.
{ lib, rustPlatform, features ? [ ] }:

rustPlatform.buildRustPackage {
  pname = "gamecore";
  buildFeatures = features;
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
