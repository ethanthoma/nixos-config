{ inputs, ... }:
{
  perSystem =
    { pkgs, lib, ... }:
    let
      source = ./home-manager/_pi-files;
      pi = inputs.pi.packages.${pkgs.stdenv.hostPlatform.system}.default;
      tools = with pkgs; [
        stdenv.cc
        cargo
        rustc
        rustfmt
        clippy
        biome
        nodejs
        typescript
        ast-grep
        nixfmt
        mdformat
        yamlfmt
      ];
      checkCommands = ''
        cargo fmt --check
        cargo clippy --locked --offline --all-targets -- -D warnings
        biome check ./*.ts ./*.mjs
        typecheck=$(mktemp -d)
        cp ./*.ts "$typecheck/"
        ln -s ${pi}/lib/pi/node_modules "$typecheck/node_modules"
        tsc --strict --noEmit --skipLibCheck --target es2023 --module preserve \
          --moduleResolution bundler --types node \
          --typeRoots "$typecheck/node_modules/@types" "$typecheck/"*.ts
        rm -r "$typecheck"
        mdformat --check --wrap 80 README.md
        yamlfmt -lint sgconfig.yml rules rule-tests
        ast-grep scan --config sgconfig.yml
        ast-grep test --config sgconfig.yml --skip-snapshot-tests
      '';
      pi-files = pkgs.rustPlatform.buildRustPackage {
        pname = "pi-files";
        version = "0.1.0";
        src = lib.fileset.toSource {
          root = source;
          fileset = lib.fileset.unions [
            (source + /Cargo.toml)
            (source + /Cargo.lock)
            (source + /README.md)
            (source + /src)
            (source + /index.ts)
            (source + /monitor.ts)
            (source + /integration.test.mjs)
            (source + /monitor.integration.test.mjs)
            (source + /biome.json)
            (source + /sgconfig.yml)
            (source + /rules)
            (source + /rule-tests)
          ];
        };
        cargoLock.lockFile = source + /Cargo.lock;
        nativeBuildInputs = tools;
        PI_MONITOR_SHELL = pkgs.runtimeShell;
        preCheck = checkCommands;
        postInstall = ''
          mkdir -p "$out/share/pi-files"
          cp index.ts monitor.ts "$out/share/pi-files/"
          substituteInPlace "$out/share/pi-files/index.ts" "$out/share/pi-files/monitor.ts" \
            --replace-fail '@piFiles@' "$out"
          substituteInPlace "$out/share/pi-files/monitor.ts" \
            --replace-fail '@shell@' '${pkgs.runtimeShell}'
        '';
        doInstallCheck = true;
        installCheckPhase = ''
          runHook preInstallCheck
          export HOME="$TMPDIR/home"
          mkdir -p "$HOME"
          PI_PACKAGE=${pi} PI_FILES_EXTENSION="$out/share/pi-files/index.ts" \
            PI_MONITOR_EXTENSION="$out/share/pi-files/monitor.ts" node --test ./*.test.mjs
          runHook postInstallCheck
        '';
        meta.mainProgram = "pi-files";
      };
      check-pi-files = pkgs.writeShellApplication {
        name = "check-pi-files";
        runtimeInputs = tools ++ [ pkgs.git ];
        text = ''
          root=$(git rev-parse --show-toplevel)
          cd "$root/modules/home-manager/_pi-files"
          export CARGO_TARGET_DIR="$PWD/target"
          cargo build --locked
          ${checkCommands}
          nixfmt --check ../pi.nix ../../pi-files.nix
          yamlfmt -lint ../../../.github/workflows/pi-files.yml
          export PI_MONITOR_SHELL=${pkgs.runtimeShell}
          cargo test --locked --offline
          PI_PACKAGE=${pi} PI_FILES_BIN="$PWD/target/debug/pi-files" \
            PI_MONITOR_BIN="$PWD/target/debug/pi-monitor" node --test ./*.test.mjs
        '';
      };
    in
    {
      packages.pi-files = pi-files;
      checks.pi-files = pi-files;
      devshells.default.packages = tools ++ [ check-pi-files ];
    };
}
