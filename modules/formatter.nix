{ inputs, ... }:
{
  imports = [ inputs.devshell.flakeModule ];
  perSystem =
    { pkgs, ... }:
    {
      formatter = pkgs.nixfmt;
      checks.formatting = pkgs.runCommand "nixfmt-check" { } ''
        find ${../flake.nix} ${./.} -name '*.nix' -exec ${pkgs.nixfmt}/bin/nixfmt --check {} +
        touch "$out"
      '';
      devshells.default.packages = [
        pkgs.ast-grep
        pkgs.nixfmt
        pkgs.statix
      ];
    };
}
