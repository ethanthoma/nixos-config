{ pkgs, username, ... }:
{
  home.username = username;
  home.homeDirectory = "/home/${username}";
  home.packages = [ pkgs.bottom ];
  home.stateVersion = "25.05";

  programs.home-manager.enable = true;
}
