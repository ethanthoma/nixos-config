{ self, ... }:
{
  flake.homeManagerModules.agents =
    { config, lib, ... }:
    {
      imports = [
        ./_agent-cache
        ./_agent-skills
        self.homeManagerModules.agent-memory
        self.homeManagerModules.antigravity
        self.homeManagerModules.pi
      ];

      home.sessionPath = [ "${config.home.homeDirectory}/.local/bin" ];
      home.sessionVariables = {
        CLAUDE_CONFIG_DIR = "${config.xdg.configHome}/claude";
        CODEX_HOME = "${config.xdg.configHome}/codex";
        PI_CODING_AGENT_DIR = "${config.xdg.configHome}/pi";
      };
      systemd.user.sessionVariables.CLAUDE_CONFIG_DIR = "${config.xdg.configHome}/claude";
      programs.bash.initExtra = lib.mkAfter ''
        # Refresh the path even when the terminal inherits an old session.
        export CLAUDE_CONFIG_DIR="${config.xdg.configHome}/claude"
      '';
      xdg.configFile."codex/AGENTS.md".source = ./AGENTS.md;
    };
}
