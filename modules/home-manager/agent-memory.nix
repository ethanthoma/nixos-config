_: {
  flake.homeManagerModules.agent-memory =
    { pkgs, ... }:
    let
      agent_memory = pkgs.callPackage ../_packages/agent-memory { };
    in
    {
      home.packages = [ agent_memory ];
      home.file.".local/bin/agent-memory" = {
        source = "${agent_memory}/bin/agent-memory";
        force = true;
      };
      xdg.configFile."pi/extensions/agent-memory.ts" = {
        source = pkgs.writeText "pi-agent-memory.ts" (
          builtins.replaceStrings [ "@AGENT_MEMORY_BIN@" ] [ "${agent_memory}/bin/agent-memory" ] (
            builtins.readFile ./_agent-memory/pi-agent-memory.ts
          )
        );
        force = true;
      };
    };
}
