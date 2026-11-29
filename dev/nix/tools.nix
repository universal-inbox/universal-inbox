# Tools whose version must match something else in the repo. Use the locked
# nixpkgs package when it ships the exact version, build from crates.io otherwise.
# - wasm-bindgen-cli: same version as the `wasm-bindgen` crate in Cargo.lock
# - dioxus-cli: same version as the `dioxus` crate
# - sqlx-cli: same version as the `sqlx` crate and the Dockerfile `tools` stage
# - mdbook: mdbook-linkcheck does not support mdbook 0.5+
{ pkgs, lib }:
let
  fromCrate =
    {
      pname,
      version,
      hash,
      cargoHash,
    }:
    pkgs.rustPlatform.buildRustPackage {
      inherit pname version cargoHash;
      src = pkgs.fetchCrate { inherit pname version hash; };
      nativeBuildInputs = [ pkgs.pkg-config ];
      buildInputs = [ pkgs.openssl ];
      doCheck = false;
    };
in
{
  wasm-bindgen-cli = pkgs.wasm-bindgen-cli_0_2_126;
  dioxus-cli = pkgs.dioxus-cli;
  sqlx-cli = pkgs.sqlx-cli;
  cargo-chef = pkgs.cargo-chef;

  mdbook = fromCrate {
    pname = "mdbook";
    version = "0.4.52";
    hash = "sha256-wxJ3LYvxbt1JQStYsSRlhw9Tb86qVkrENvoYt8aqZ/8=";
    cargoHash = "sha256-II31QDuEWGFOWIVWFruM7dZZlkf30Ul5nwO+hlcchAc=";
  };
  mdbook-linkcheck = fromCrate {
    pname = "mdbook-linkcheck";
    version = "0.7.7";
    hash = "sha256-yhsW19zyZRk6NaTaFcRdruJ8h+yrla5V65X+MqnlBxI=";
    cargoHash = "sha256-4NKJ8DJzs5s42n27MsmM8jhydezje1jRfFv86SYg87U=";
  };
  mdbook-image-size = fromCrate {
    pname = "mdbook-image-size";
    version = "0.2.1";
    hash = "sha256-BkQ/5ESkInAqp2An3Gen29ep38cWHruKs+QM2SdZpe8=";
    cargoHash = "sha256-fh/8T1NCZMzApDcrnOE2p1Owg0zGViRhK60YmggumTc=";
  };
  # The published Cargo.lock pins tendril 0.4.1 and socket2 0.3.12, which no longer compile:
  # mdbook-classy/Cargo.lock is that lockfile after `cargo update -p tendril -p socket2@0.3.12`.
  mdbook-classy = pkgs.rustPlatform.buildRustPackage rec {
    pname = "mdbook-classy";
    version = "0.1.0";
    src = pkgs.fetchCrate {
      inherit pname version;
      hash = "sha256-eveSwMExyJqjrmcHxivl1vUytb6bZbDYRPJRwgJRBpQ=";
    };
    cargoLock.lockFile = ./mdbook-classy/Cargo.lock;
    postPatch = "cp ${./mdbook-classy/Cargo.lock} Cargo.lock";
    doCheck = false;
  };
  cargo-llvm-cov = fromCrate {
    pname = "cargo-llvm-cov";
    version = "0.6.16";
    hash = "sha256-As6fvgJKtcdMCBEbiNBL7fHxU2m2Ld8F7wmNbx4crsw=";
    cargoHash = "sha256-PZp+3BO6RLqYtns+nM1sYKinlPGDYZd2L/wn8AoWuIk=";
  };
}
