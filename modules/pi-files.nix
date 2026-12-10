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
        biome check index.ts integration.test.mjs
        typecheck=$(mktemp -d)
        cp index.ts "$typecheck/index.ts"
        ln -s ${pi}/lib/pi/node_modules "$typecheck/node_modules"
        tsc --strict --noEmit --skipLibCheck --target es2023 --module preserve \
          --moduleResolution bundler --types node \
          --typeRoots "$typecheck/node_modules/@types" "$typecheck/index.ts"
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
            (source + /integration.test.mjs)
            (source + /biome.json)
            (source + /sgconfig.yml)
            (source + /rules)
            (source + /rule-tests)
          ];
        };
        cargoLock.lockFile = source + /Cargo.lock;
        nativeBuildInputs = tools;
        preCheck = checkCommands;
        postInstall = ''
          mkdir -p "$out/share/pi-files"
          cp index.ts "$out/share/pi-files/index.ts"
          substituteInPlace "$out/share/pi-files/index.ts" \
            --replace-fail '@piFiles@' "$out"
        '';
        doInstallCheck = true;
        installCheckPhase = ''
          runHook preInstallCheck
          export HOME="$TMPDIR/home"
          mkdir -p "$HOME"
          PI_PACKAGE=${pi} PI_FILES_EXTENSION="$out/share/pi-files/index.ts" node --test integration.test.mjs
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
          cargo test --locked --offline
          PI_PACKAGE=${pi} PI_FILES_BIN="$PWD/target/debug/pi-files" node --test integration.test.mjs
        '';
      };
    in
    {
      packages.pi-files = pi-files;
      checks.pi-files = pi-files;
      devshells.default.packages = tools ++ [ check-pi-files ];
    };
}
