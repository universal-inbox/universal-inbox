{
  pkgs,
  lib,
  config,
  ...
}:
let
  tools = import ./dev/nix/tools.nix { inherit pkgs lib; };
  # Same date as the clippy_utils rev of the dylint lint library
  dylintNightly = "nightly-2026-07-09";
  # pkgs.rustup also ships cargo/rustc proxies that would shadow the pinned toolchain
  rustup = pkgs.runCommand "rustup-${pkgs.rustup.version}" { } ''
    mkdir -p $out/bin
    ln -s ${pkgs.rustup}/bin/rustup $out/bin/rustup
  '';
in
{
  languages.rust = {
    enable = true;
    channel = "stable";
    version = "1.99.1";
    components = [
      "rustc"
      "cargo"
      "clippy"
      "rustfmt"
      "rust-analyzer"
      "rust-src"
      "llvm-tools"
    ];
    targets = [ "wasm32-unknown-unknown" ];
    wild.enable = pkgs.stdenv.hostPlatform.isLinux;
  };

  languages.javascript = {
    enable = true;
    package = pkgs.nodejs_24;
    npm.enable = true;
  };

  packages =
    with pkgs;
    [
      just
      ast-grep
      watchexec
      taplo
      fzf
      jq
      yq-go
      worktrunk
      prek
      ripgrep
      sccache
      hadolint
      pinact
      caddy
      docker-compose
      beads
      binaryen
      brotli
      cargo-binstall
      cargo-deny
      cargo-vet
      cargo-nextest
      cargo-machete
      cargo-audit
      cargo-outdated
      trunk
      mdbook-admonish
      pkg-config
      openssl
    ]
    ++ [ rustup ]
    ++ (with tools; [
      wasm-bindgen-cli
      dioxus-cli
      sqlx-cli
      cargo-chef
      cargo-llvm-cov
      mdbook
      mdbook-linkcheck
      mdbook-image-size
      mdbook-classy
      cargo-dylint
      dylint-link
    ])
    # .cargo/config.toml links macOS binaries with lld
    ++ lib.optionals stdenv.isDarwin [ lld ]
    ++ lib.optionals (stdenv.hostPlatform.system != "aarch64-linux") [ stripe-cli ];

  dotenv.enable = true;
  dotenv.disableHint = true;

  env = {
    SQLX_OFFLINE = "true";
    RUST_MIN_STACK = "104857600";
    RUST_BACKTRACE = "full";
    RUSTUP_HOME = "${config.devenv.state}/rustup";
    API_PORT = toString config.processes.ui-api.ports.http.value;
    UNIVERSAL_INBOX__APPLICATION__LISTEN_PORT = toString config.processes.ui-api.ports.http.value;
    UNIVERSAL_INBOX__APPLICATION__WORKER_LISTEN_PORT = toString config.processes.ui-workers.ports.http.value;
    DX_SERVE_PORT = toString config.processes.ui-web.ports.http.value;
    CADDY_HTTP_PORT = toString config.processes.caddy.ports.http.value;
    TARGET_CC = "cc";
    COREPACK_ENABLE_AUTO_PIN = "0";
    REDIS_PORT = toString config.processes.redis.ports.main.value;
    UNIVERSAL_INBOX__REDIS__PORT = toString config.processes.redis.ports.main.value;
    UNIVERSAL_INBOX__DATABASE__PORT = toString config.processes.postgres.ports.main.value;
    REDIS_URL = "redis://127.0.0.1:${toString config.processes.redis.ports.main.value}";
    CADDY_CONFIG = "${config.devenv.root}/dev/Caddyfile";
    # Sync point with playwright-rs: its bundled driver (1.64 for 0.20) must expect the
    # Chromium revision nixpkgs' playwright-driver ships (1248 for 1.64.1)
    PLAYWRIGHT_BROWSERS_PATH = "${
      pkgs.playwright-driver.browsers.override {
        withFirefox = false;
        withWebkit = false;
      }
    }";
    PLAYWRIGHT_SKIP_VALIDATE_HOST_REQUIREMENTS = "true";
    # The node bundled in the driver playwright-rs downloads cannot run on NixOS
    PLAYWRIGHT_NODE_EXE = "${pkgs.nodejs_24}/bin/node";
  };

  enterShell = ''
    export VERSION="''${VERSION:-dev}"
    export PLAYWRIGHT_DRIVER_CACHE_DIR="''${PLAYWRIGHT_DRIVER_CACHE_DIR:-''${XDG_CACHE_HOME:-$HOME/.cache}/playwright-rs/drivers}"
    export DATABASE_URL="''${DATABASE_URL:-postgres://postgres:password@127.0.0.1:$PGPORT/universal-inbox}"
  '';

  devcontainer = {
    enable = true;
    settings = {
      onCreateCommand = "sudo apt-get update && sudo apt-get install -y --no-install-recommends fontconfig fonts-dejavu-core";
      postCreateCommand = "devenv shell --no-tui -- bash -c 'just web install && just web build-assets'";
      postStartCommand = "devenv up --detach";
      forwardPorts = [
        8080
        8000
        8001
        8800
      ];
      customizations.vscode = {
        extensions = [
          "rust-lang.rust-analyzer"
          "tamasfe.even-better-toml"
        ];
        settings = {
          "terminal.integrated.defaultProfile.linux" = "devenv";
          "terminal.integrated.profiles.linux".devenv = {
            path = "devenv";
            args = [ "shell" ];
          };
        };
      };
    };
  };

  services.postgres = {
    enable = true;
    package = pkgs.postgresql_17;
    listen_addresses = "127.0.0.1";
    port = lib.mkDefault 5432;
    initialScript = "CREATE ROLE postgres WITH SUPERUSER LOGIN PASSWORD 'password';";
    # Disposable cluster holding only development and test data: crash durability is
    # traded for speed, the test suite commits constantly.
    settings = {
      fsync = "off";
      synchronous_commit = "off";
      full_page_writes = "off";
      max_wal_size = "4GB";
      checkpoint_timeout = 3600;
      # Each test process opens its own pool: the cluster sees test-threads x max_connections.
      max_connections = 200;
      shared_buffers = "256MB";
    };
  };

  services.redis = {
    enable = true;
    port = lib.mkDefault 6379;
  };

  processes =
    let
      afterStores = [
        "devenv:processes:postgres"
        "devenv:processes:redis"
      ];
      onDemand = attrs: lib.recursiveUpdate { start.enable = false; } attrs;
    in
    {
      ui-api = onDemand {
        exec = "exec just api run-api";
        after = afterStores;
        ports.http.allocate = lib.mkDefault 8000;
      };
      ui-workers = onDemand {
        exec = "exec just api run-workers";
        after = afterStores;
        ports.http.allocate = lib.mkDefault 8001;
      };
      ui-web = onDemand {
        exec = "exec just web run false";
        ports.http.allocate = lib.mkDefault 8080;
      };
      build-tailwind = onDemand { exec = "exec just web run-tailwind"; };
      bundle-js = onDemand { exec = "exec just web run-bundle-js"; };
      stripe-listen = onDemand {
        exec = "exec just api stripe-listen";
        restart.max = 5;
      };
      caddy = onDemand {
        exec = "exec caddy run --config=$CADDY_CONFIG";
        restart.max = 5;
        ports.http.allocate = lib.mkDefault 8800;
      };
    };

  # The Docker image builds release binaries with lld: wild was only benchmarked on dev and test builds
  profiles.release.module = {
    languages.rust.wild.enable = false;
  };

  profiles.dylint.module = {
    enterShell = ''
      rustup toolchain list | grep -q '^${dylintNightly}-' || rustup toolchain install ${dylintNightly} --profile minimal \
        --component rustc-dev,llvm-tools-preview,rust-src --target wasm32-unknown-unknown
      rustup toolchain link devenv-stable ${config.languages.rust.toolchainPackage}
      rustup default devenv-stable
      export PATH="${pkgs.rustup}/bin:$PATH"
    '';
  };
}
