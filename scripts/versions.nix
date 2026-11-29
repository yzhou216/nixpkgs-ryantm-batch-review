# SPDX-FileCopyrightText: 2026 Yiyu Zhou <yiyu@yiyuzhou.io>
#
# SPDX-License-Identifier: 0BSD OR CC0-1.0

# Version and availability of attribute paths on a nixpkgs checkout
{
  path,
  attrsFile,
  system,
}:
let
  pkgs = import path {
    inherit system;
    config = {
      allowUnfree = true;
      allowBroken = false;
      allowInsecurePredicate = _: true;
    };
    overlays = [ ];
  };
  inherit (pkgs) lib;
  attrs = builtins.fromJSON (builtins.readFile attrsFile);
  get =
    a:
    let
      v = builtins.tryEval (lib.attrByPath (lib.splitString "." a) null pkgs);
      pkg = v.value;
      ok = v.success && builtins.isAttrs pkg;
      version = builtins.tryEval (
        if pkg ? version && builtins.isString pkg.version then pkg.version else null
      );
      available = builtins.tryEval (pkg.meta.available or false);
    in
    if !ok then
      { found = false; }
    else
      {
        found = true;
        version = if version.success then version.value else null;
        available = available.success && available.value == true;
      };
in
lib.genAttrs attrs get
