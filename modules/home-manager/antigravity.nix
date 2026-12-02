{ inputs, self, ... }:
let
  release = builtins.fromJSON (builtins.readFile inputs.agy-release);
in
{
  perSystem =
    { pkgs, ... }:
    {
      packages.agy = pkgs.stdenv.mkDerivation {
        pname = "antigravity-cli";
        inherit (release) version;
        src = pkgs.fetchurl {
          inherit (release) url sha512;
        };
        nativeBuildInputs = [
          pkgs.autoPatchelfHook
          pkgs.makeWrapper
        ];
        buildInputs = [ pkgs.glibc ];
        sourceRoot = ".";
        dontBuild = true;
        installPhase = ''
          runHook preInstall
          install -Dm755 antigravity "$out/bin/agy"
          wrapProgram "$out/bin/agy" --set AGY_CLI_DISABLE_AUTO_UPDATE 1
          runHook postInstall
        '';
        meta = {
          description = "Google Antigravity CLI";
          homepage = "https://antigravity.google/docs/cli/using/";
          license = pkgs.lib.licenses.unfree;
          platforms = [ "x86_64-linux" ];
          mainProgram = "agy";
        };
      };
    };

  flake.homeManagerModules.antigravity =
    { config, pkgs, ... }:
    {
      home.packages = [ self.packages.${pkgs.stdenv.hostPlatform.system}.agy ];
      home.file = {
        ".gemini/config/AGENTS.md".source = ./AGENTS.md;
        ".gemini/config/skills".source =
          config.lib.file.mkOutOfStoreSymlink "${config.xdg.configHome}/agents/skills";
      };
    };
}
