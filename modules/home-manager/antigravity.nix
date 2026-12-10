{ self, ... }:
{
  perSystem =
    { pkgs, ... }:
    {
      packages.agy = pkgs.stdenv.mkDerivation {
        pname = "antigravity-cli";
        version = "1.5.27";
        src = pkgs.fetchurl {
          url = "https://storage.googleapis.com/antigravity-public/antigravity-cli/1.5.27-6126849739325440/linux-x64/cli_linux_x64.tar.gz";
          hash = "sha512-EOS2gcOI4CDVbyXgfBg41d7iojpXss02vDVMAqWNIStsvDsLfnE8is1pesHnQxervWCu67Y1GuIcOhWMfs74vg==";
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
