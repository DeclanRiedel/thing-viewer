{
  description = "ThingViewer — a minimal Rust document reader";

  inputs.nixpkgs.url = "github:NixOS/nixpkgs/nixpkgs-unstable";

  outputs =
    { nixpkgs, ... }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAllSystems = nixpkgs.lib.genAttrs systems;
      perSystem = forAllSystems (
        system:
        let
          pkgs = import nixpkgs { inherit system; };
          nativeLibraries = with pkgs; [
            fontconfig
            freetype
            libxkbcommon
            wayland
            libxcb
            libX11
            libXi
            libXcursor
            libXrandr
            libXinerama
            vulkan-loader
          ];
          manifest = builtins.fromTOML (builtins.readFile ./Cargo.toml);
          source = pkgs.lib.fileset.toSource {
            root = ./.;
            fileset = pkgs.lib.fileset.unions [
              ./Cargo.toml
              ./Cargo.lock
              ./src
            ];
          };
          binary = pkgs.rustPlatform.buildRustPackage {
            pname = manifest.package.name;
            version = manifest.package.version;
            src = source;
            cargoLock.lockFile = ./Cargo.lock;
            strictDeps = true;
            nativeBuildInputs = with pkgs; [
              pkg-config
              makeWrapper
            ];
            buildInputs = nativeLibraries;
            preCheck = ''
              export TV_PDFIUM_LIBRARY="${pkgs.pdfium}/lib/libpdfium.so"
            '';

            meta = {
              description = manifest.package.description;
              mainProgram = "tv";
              platforms = systems;
            };
          };
          package = pkgs.symlinkJoin {
            name = "${manifest.package.name}-${manifest.package.version}";
            paths = [ binary ];
            nativeBuildInputs = [ pkgs.makeWrapper ];
            postBuild = ''
              wrapProgram "$out/bin/tv" \
                --run 'if [ -z "''${WAYLAND_DISPLAY:-}" ]; then
                  runtime="''${XDG_RUNTIME_DIR:-/run/user/$(id -u)}"
                  for socket in "$runtime"/wayland-*; do
                    if [ -S "$socket" ]; then
                      export XDG_RUNTIME_DIR="$runtime"
                      export WAYLAND_DISPLAY="$socket"
                      break
                    fi
                  done
                fi' \
                --run 'export XDG_DATA_DIRS="$HOME/.nix-profile/share:/nix/var/nix/profiles/default/share:''${XDG_DATA_DIRS:-/usr/local/share:/usr/share}"' \
                --prefix XDG_DATA_DIRS : "${pkgs.mesa}/share" \
                --prefix LD_LIBRARY_PATH : "${pkgs.lib.makeLibraryPath nativeLibraries}" \
                --set TV_PDFIUM_LIBRARY "${pkgs.pdfium}/lib/libpdfium.so"
              mkdir -p "$out/share/applications"
              cat > "$out/share/applications/thing-viewer.desktop" <<EOF
              [Desktop Entry]
              Type=Application
              Name=ThingViewer
              GenericName=Document Viewer
              Comment=Read documents, images and EPUB books
              Exec=$out/bin/tv %f
              Icon=application-pdf
              Terminal=false
              Categories=Office;Viewer;
              MimeType=application/pdf;application/vnd.openxmlformats-officedocument.wordprocessingml.document;image/png;image/jpeg;image/webp;image/gif;image/tiff;application/epub+zip;
              Keywords=tv;PDF;DOCX;reader;
              EOF
            '';
            inherit (binary) meta;
          };

        in
        {
          inherit package;
          devShell = pkgs.mkShell {
            packages = with pkgs; [
              cargo
              rustc
              rustfmt
              clippy
              rust-analyzer
              nixfmt
              pkg-config
            ];
            buildInputs = nativeLibraries;
            LD_LIBRARY_PATH = pkgs.lib.makeLibraryPath nativeLibraries;
            TV_PDFIUM_LIBRARY = "${pkgs.pdfium}/lib/libpdfium.so";
          };
          checks = {
            inherit package;
            rustfmt =
              pkgs.runCommand "thing-viewer-rustfmt"
                {
                  nativeBuildInputs = [
                    pkgs.cargo
                    pkgs.rustfmt
                  ];
                }
                ''
                  cd ${source}
                  cargo fmt --all -- --check
                  touch "$out"
                '';
            clippy = binary.overrideAttrs (old: {
              pname = "thing-viewer-clippy";
              nativeBuildInputs = (old.nativeBuildInputs or [ ]) ++ [ pkgs.clippy ];
              buildPhase = ''
                runHook preBuild
                cargo clippy --locked --offline --all-targets -- -D warnings
                runHook postBuild
              '';
              doCheck = false;
              postInstall = "";
              installPhase = ''
                touch "$out"
              '';
            });
          };
          formatter = pkgs.writeShellScriptBin "thing-viewer-fmt" ''
            if [ "$#" -eq 0 ]; then
              set -- flake.nix
            fi
            exec ${pkgs.nixfmt}/bin/nixfmt "$@"
          '';
        }
      );
    in
    {
      packages = forAllSystems (system: {
        default = perSystem.${system}.package;
      });
      apps = forAllSystems (system: {
        default = {
          type = "app";
          program = "${perSystem.${system}.package}/bin/tv";
          meta.description = "Run the tv native document reader";
        };
      });
      devShells = forAllSystems (system: {
        default = perSystem.${system}.devShell;
      });
      checks = forAllSystems (system: perSystem.${system}.checks);
      formatter = forAllSystems (system: perSystem.${system}.formatter);
    };
}
