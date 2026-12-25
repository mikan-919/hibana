{
  description = "hibana — Zero-dependency pure-Rust statically typed language with refinement prover, algebraic capabilities, hygienic syntax macros, and 4 backends (Eval / JS / WASM / Native x86-64)";

  inputs = {
    nixpkgs.url = "github:nixos/nixpkgs/nixpkgs-unstable";
    flake-utils.url = "github:numtide/flake-utils";
    fenix = {
      url = "github:nix-community/fenix/monthly";
      inputs.nixpkgs.follows = "nixpkgs";
    };
  };

  outputs = { fenix, flake-utils, nixpkgs, ... }:
    flake-utils.lib.eachDefaultSystem (system:
      let
        pkgs = nixpkgs.legacyPackages.${system};
        toolchain = fenix.packages.${system}.stable.withComponents [
          "rust-src"
          "rustc"
          "cargo"
          "clippy"
          "rustfmt"
        ];
        rustPlatform = pkgs.makeRustPlatform {
          cargo = toolchain;
          rustc = toolchain;
        };
        cargoToml = builtins.fromTOML (builtins.readFile ./Cargo.toml);
      in
      {
        formatter = pkgs.nixpkgs-fmt;

        packages.default = rustPlatform.buildRustPackage {
          pname = "hibana";
          version = cargoToml.workspace.package.version;
          src = pkgs.lib.cleanSource ./.;
          cargoLock.lockFile = ./Cargo.lock;
          cargoBuildFlags = [ "-p" "hibana" ];
          doCheck = false;
          meta = {
            description = "Statically typed language with pure-Rust refinement prover, algebraic capabilities, hygienic syntax macros, and 4 backends";
            homepage = "https://github.com/mikan-919/hibana";
            license = pkgs.lib.licenses.mit;
            mainProgram = "hibana";
          };
        };

        devShells.default = pkgs.stdenv.mkDerivation {
          name = "hibana-env";
          nativeBuildInputs = [
            toolchain
            pkgs.nodejs
          ];
          RUST_SRC_PATH = "${toolchain}/lib/rustlib/src/rust/library";
        };
      }
    );
}
