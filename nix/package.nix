{ lib, rustPlatform }:

rustPlatform.buildRustPackage {
  pname = "gamecore";
  version = (lib.importTOML ../Cargo.toml).package.version;

  src = lib.fileset.toSource {
    root = ../.;
    # tests/fixtures: the /sys and /proc trees the hardware tests read
    fileset = lib.fileset.unions [ ../Cargo.toml ../Cargo.lock ../src ../tests/fixtures ];
  };
  cargoLock.lockFile = ../Cargo.lock;

  meta = {
    description = "Per-game system tuning daemon: AMD X3D cache mode, split-lock mitigation, power profile";
    homepage = "https://github.com/dMopp/gamecore";
    license = lib.licenses.mit;
    mainProgram = "gamecore";
    platforms = lib.platforms.linux;
  };
}
