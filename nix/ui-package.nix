{ lib, rustPlatform, pkg-config, wrapGAppsHook4, gtk4, libadwaita
  # the preview of the next design: its own application id and title (feature "preview")
, preview ? false
}:

rustPlatform.buildRustPackage {
  pname = if preview then "gamecore-ui-preview" else "gamecore-ui";
  version = (lib.importTOML ../ui/Cargo.toml).package.version;

  src = lib.fileset.toSource {
    root = ../.;
    fileset = lib.fileset.unions [
      ../ui/Cargo.toml
      ../ui/Cargo.lock
      ../ui/src
      ../ui/tests
      # a test reads the example to stay in step with the daemon's format
      ../config.example.toml
      # the built-in templates, to tell which regex profiles come from them
      ../src/templates
      # what the window says about free settings, the same files the daemon reads
      ../src/free
      # a test checks that every section the window links to is there
      ../docs/troubleshooting.md
      ../docs/games.md
      ../docs/measuring.md
      # the window links to sections of these; a test checks that they are there
      ../docs/quiet.md
      ../docs/free-settings.md
      # the results file of gamecore measure, as the daemon writes it
      ../tests/fixtures/measure
      ../data/io.github.dmopp.GameCore.desktop
      ../data/io.github.dmopp.GameCore.metainfo.xml
      ../data/icons
    ];
  };
  sourceRoot = "source/ui";
  cargoLock.lockFile = ../ui/Cargo.lock;
  buildFeatures = lib.optionals preview [ "preview" ];

  nativeBuildInputs = [ pkg-config wrapGAppsHook4 ];
  buildInputs = [ gtk4 libadwaita ];

  postInstall = ''
    install -Dm644 ../data/io.github.dmopp.GameCore.desktop -t $out/share/applications
    install -Dm644 ../data/io.github.dmopp.GameCore.metainfo.xml -t $out/share/metainfo
    mkdir -p $out/share/icons
    cp -r ../data/icons/hicolor $out/share/icons/
  '';

  meta = {
    description = "Window for GameCore: what the daemon does, and its profiles";
    homepage = "https://github.com/dMopp/gamecore";
    license = lib.licenses.mit;
    mainProgram = "gamecore-ui";
    platforms = lib.platforms.linux;
  };
}
