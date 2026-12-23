{
  description = "agent-tray: tray popup showing AI agent usage limits";

  inputs.nixpkgs.url = "github:nixos/nixpkgs/nixpkgs-unstable";

  outputs =
    { self, nixpkgs }:
    let
      systems = [
        "x86_64-linux"
        "aarch64-linux"
      ];
      forAll = f: nixpkgs.lib.genAttrs systems (system: f nixpkgs.legacyPackages.${system});
    in
    {
      packages = forAll (pkgs: {
        default = pkgs.rustPlatform.buildRustPackage {
          pname = "agent-tray";
          version = "0.1.0";
          src = self;
          cargoLock.lockFile = ./Cargo.lock;
          nativeBuildInputs = with pkgs; [
            pkg-config
            wrapGAppsHook4
          ];
          buildInputs = with pkgs; [
            # cargo's setup hook makes aws-lc-sys link a system AWS-LC.
            aws-lc
            gtk4
            gtk4-layer-shell
          ];
          nativeCheckInputs = [ pkgs.xvfb-run ];
          preCheck = ''
            export CARGO_TARGET_${pkgs.stdenv.targetPlatform.rust.cargoEnvVarTarget}_RUNNER="xvfb-run -a --"
          '';
          meta = {
            mainProgram = "agent-tray";
            license = pkgs.lib.licenses.mit;
          };
        };
      });

      devShells = forAll (pkgs: {
        default = pkgs.mkShell {
          inputsFrom = [ self.packages.${pkgs.stdenv.hostPlatform.system}.default ];
        };
      });
    };
}
