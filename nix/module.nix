{ self }:
{ config, lib, pkgs, ... }:
let
  cfg = config.programs.flacy;
in {
  options.programs.flacy = {
    enable = lib.mkEnableOption "Flacy infinite Wayland desktop";
    package = lib.mkOption {
      type = lib.types.package;
      default = self.packages.${pkgs.stdenv.hostPlatform.system}.default;
      description = "Flacy package to install as a display-manager session.";
    };
  };
  config = lib.mkIf cfg.enable {
    environment.systemPackages = [ cfg.package pkgs.xwayland pkgs.grim ];
    services.displayManager.sessionPackages = [ cfg.package ];
    systemd.packages = [ cfg.package ];
    services.graphical-desktop.enable = true;
    services.xserver.desktopManager.runXdgAutostartIfNone = lib.mkDefault true;
    hardware.graphics.enable = true;
    security.polkit.enable = true;
    programs.dconf.enable = true;
    services.pipewire.enable = true;
    xdg.portal = {
      enable = true;
      extraPortals = [ pkgs.xdg-desktop-portal-wlr pkgs.xdg-desktop-portal-gtk ];
      config.flacy = {
        default = [ "gtk" ];
        "org.freedesktop.impl.portal.ScreenCast" = [ "wlr" ];
        "org.freedesktop.impl.portal.Screenshot" = [ "wlr" ];
      };
    };
  };
}
