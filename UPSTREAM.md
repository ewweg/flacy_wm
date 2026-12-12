# Upstream

The initial backend and Wayland protocol implementation is adapted from Smithay's Anvil example at commit `0eee9828df7e036d9235caf445ff68b286b3fb6a`.

Source repository https://github.com/Smithay/smithay

Smithay and smithay-drm-extras are pinned Cargo dependencies. Anvil source files in `src/` and cursor resources were copied under the MIT license. The original copyright and permission notice is preserved in `LICENSE`.

Flacy adds the world-coordinate scene, configurable commands, runtime IPC, output capture, GPU effects, virtual output, macro integration and NixOS packaging.
