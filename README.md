# Flacy

面向 NixOS 的实验性 Wayland 合成器，使用 Rust 和 Smithay 构建。所有窗口位于同一平面上，视口可以自由平移和缩放。DRM、设备管理和 Wayland 协议的基础实现来自 Smithay 的 Anvil，固定于提交 `0eee9828`。

## 在 niri 中运行

```sh
./scripts/test-nested
```

该脚本会构建项目，打开 Flacy 窗口，并在其中启动 `foot`。测试会话使用 **Alt** 作为 `Mod`，以便 niri 继续使用主要的 Super 快捷键。测试会话拥有独立的 D-Bus 会话。正常启动时使用 Super。测试脚本读取 `config/default.toml`；也可以直接传入自定义参数：`./scripts/test-nested --config ~/.config/flacy/config.toml --command ghostty`。

```sh
./flacy run
./flacy --name test ctl spawn foot
./flacy --name test theme macos
./flacy --name test screenshot /tmp/flacy.png
./flacy --name test ctl quit
```

首次启动时会通过 Nix 下载 Rust 和依赖项。后续开发时，可以先进入 `nix develop`，执行 `cargo build`，然后运行 `target/debug/flacy`。`cargo build --release` 会启用优化、thin LTO，并使用一个代码生成单元。已安装的软件包可以通过 `nix run . -- run` 启动，也可以先执行 `nix build`，再运行 `./result/bin/flacy`。

## 操作

| 快捷键或操作 | 功能 |
| --- | --- |
| Mod + 鼠标左键拖动 | 移动窗口及其所在窗口组；在空白区域拖动时平移视口 |
| Mod + 鼠标中键拖动 | 平移视口 |
| Mod + 鼠标滚轮 | 以指针位置为中心缩放 |
| 将指针移至左上角 | 恢复为 `default_zoom`，同时保持指针下方的世界坐标点不变 |
| Mod + 方向键 | 平移视口 |
| Mod + `-` / `=` / BackSpace | 缩小 / 放大 / 恢复默认缩放 |
| Mod + A/D/W/S | 聚焦相邻窗口，并将视口居中于该窗口 |
| Mod + Shift + A/D/W/S | 连接到指定方向上最近的窗口组 |
| Mod + B | 将当前窗口从窗口组中分离 |
| Mod + `[` / `]` | 切换到窗口组中的上一个 / 下一个窗口 |
| Mod + Shift + 鼠标滚轮 | 在窗口组内切换窗口 |
| Mod + F | 切换全屏模式 |
| Mod + V | 将视口居中于选中的窗口 |
| Mod + N | 关闭窗口 |
| Mod + Q / Return | 启动 Ghostty / foot |
| Mod + R | 启动 fuzzel |
| Mod + 1…0 | 跳转到视口书签 |
| Mod + Shift + 1…3 | 保存视口书签 |
| Mod + Shift + R | 重新加载配置和着色器 |
| Alt + Shift | 切换 us/ru 键盘布局 |
| Mod + Ctrl + Escape | 退出 Flacy |

将窗口拖到另一个窗口的边缘时，两个窗口会以 `gap` 指定的间距连接。四个方向均可连接。这些连接形成可以整体移动的窗口组。形成环路的连接会被拒绝。调整窗口大小会重新排列其所在窗口组。

世界坐标使用 `f64`，视口将可见区域投影到屏幕坐标。平面允许沿两条坐标轴向正负方向移动，但仍受数值精度和计算机资源限制。目前，书签和窗口布局仅在当前实例运行期间保留。

## 配置

```sh
./flacy init
./flacy check
./flacy ctl reload
```

默认配置路径为 `~/.config/flacy/config.toml`，也可以传入 `--config /path/to/config.toml`。完整示例位于 `config/default.toml`。未知字段和无效数值会导致错误。重新加载失败时会保留之前的配置。显式指定的配置文件不存在时也会报错。

```toml
[input]
modifier = "Super"
layouts = "us,ru"
options = "grp:alt_shift_toggle,caps:hyper"

[desktop]
default_zoom = 1.0
min_zoom = 0.05
max_zoom = 8.0
snap_distance = 24.0

[binds]
"Mod+Q" = "spawn ghostty"
"Mod+A" = "focus left"
"Mod+Shift+D" = "attach right"
"Mod+F" = "fullscreen"

[hooks]
open = "play /home/ken/Sounds/open.wav"
```

各配置表中省略的字段使用默认值。如果存在 `[binds]` 表，它会定义完整的快捷键集合。通过 `--mod-key Alt` 启动时，`Mod` 会替换为 Alt。命令按照程序参数的常规引号规则解析。需要管道或 Shell 展开时，请显式使用 `spawn sh -c '...'`。

`open`、`close`、`focus`、`move`、`zoom`、`attach`、`detach`、`theme`、`fullscreen` 钩子会异步启动进程。环境中提供 `FLACY_EVENT`、`FLACY_WINDOW`、`FLACY_SOCKET`、`WAYLAND_DISPLAY` 和 `DISPLAY`。频繁触发的事件可能启动大量进程，因此耗时较长的处理逻辑更适合放在一个独立的外部进程中。

示例中的 `HDMI-A-2` 显示器配置为 1920×1080，并选择最接近 71.910 Hz 的可用刷新率。`[outputs.NAME]` 支持 `width`、`height`、`refresh`、`scale`、`x` 和 `y`。DRM 显示模式在启动或连接显示器时选择。`[headless]` 设置虚拟输出的尺寸和刷新率。

## 视觉效果与 GLSL

```sh
./flacy theme minimal
./flacy theme glass
./flacy theme macos
./flacy theme neon
./flacy theme ./themes/my-theme.toml
```

`macos` 是演示预设 `glass` 的别名。预设可以更改背景、边框、窗口标题栏、透明度、圆角和 GLSL 程序。设置会立即生效，应用程序继续运行。

玻璃效果会采样窗口后方的帧缓冲区内容，通过九次采样进行模糊，在边缘附近偏移采样坐标，并添加明亮的边缘。玻璃的可见程度由窗口的 `opacity` 控制。`aurora` 背景演示像素着色器，`ripple` 演示事件响应。`minimal` 会关闭玻璃效果和圆角。

```toml
# 视觉预设文件，或主配置中 [visual] 下的字段
background = [0.03, 0.04, 0.06, 1.0]
opacity = 0.9
radius = 16.0
shader = "./surface.frag"
background_shader = "builtin:aurora"
overlay_shader = "builtin:ripple"
animated = true

[event_shaders]
focus = "./focus.frag"
zoom = "./zoom.frag"
```

主配置中的事件表名为 `[visual.event_shaders]`。路径相对于配置文件或预设文件解析。`shader` 应用于窗口表面，`background_shader` 在窗口后方绘制，`overlay_shader` 在场景上方绘制。事件着色器会临时替换表面着色器，持续 250 毫秒。`close` 效果显示在场景中剩余的表面上，目前不会保存已关闭窗口的快照。

表面着色器使用 Smithay GLES 接口，包括 `tex`、`v_coords`、`alpha` 和 `//_DEFINES_` 行。可以从 `shaders/rounded.frag` 或 `shaders/neon.frag` 开始。像素着色器使用 `size`、`v_coords` 和 `alpha`，不包含 `#version`。额外的 uniform 变量包括 `u_size`、`u_radius`、`u_time`、`u_event`、`u_progress` 和 `u_zoom`。在表面着色器中，`u_size` 和 `u_radius` 已按输出缩放和视口缩放换算为最终物理像素，因此无需再次将半径乘以 `u_zoom`。`u_event` 的取值依次对应 `open=1`、`close=2`、`focus=3`、`move=4`、`zoom=5`、`attach=6`、`detach=7`、`theme=8` 和 `fullscreen=9`。

`animated = true` 会逐帧更新效果。静态效果使用损伤区域跟踪。内置的不透明圆角处理保留客户端的局部更新和被遮挡区域剔除；自定义 GLSL 则采用保守处理方式。玻璃效果仅复制窗口的可见部分，因此放大时不会创建覆盖整个放大窗口的纹理。GLSL 编译错误可通过 `flacy ctl status` 和日志查看，之前成功编译的程序会继续使用。全屏表面使用独立的渲染路径，允许 DRM 直接扫描输出（direct scanout）。

## IPC

```sh
./flacy ctl status
./flacy ctl windows
./flacy ctl scene
./flacy ctl focus 2
./flacy ctl move 400 -200
./flacy ctl pan 200 0
./flacy ctl zoom 0.5
./flacy ctl attach left 1
./flacy ctl detach
./flacy ctl ribbon next
./flacy ctl bookmark save work
./flacy ctl bookmark go work
```

`attach left 1` 会将当前窗口连接到位于其左侧的窗口 1 的右边缘。其他方向的行为类似。窗口标识符可通过 `windows` 获取。

每个实例都有一个权限为 `0600` 的套接字 `$XDG_RUNTIME_DIR/flacy-NAME.sock`。可以通过 `--name NAME`、`--socket PATH` 或环境变量 `FLACY_SOCKET` 选择实例。向套接字发送以换行符结尾的 JSON 字符串数组；响应包含 `ok` 和 `result`，或包含 `error`。

## 基于图像分析的宏

```sh
./scripts/test-macro
./flacy --name macro screenshot /tmp/macro.png
./flacy --name macro ctl quit
```

该脚本会在 GPU 上启动虚拟合成器，使用独立的 Wayland 套接字、XWayland 和输入席位（seat），打开终端，并运行执行后退出的示例 `macros/vision_example.py`。示例会输入文本、获取屏幕图像、检查视觉条件并保存截图。主会话的物理键盘和鼠标仍用于操作日常应用程序。

通过 `--command` 指定自己的程序，通过 `--macro-script` 指定宏脚本。如果需要在窗口中观察运行过程，可以选择 `--backend nested --isolated`。带有 `--isolated` 的进程通过自身的 IPC 接收输入。

```sh
./flacy --name bot run --backend headless --isolated \
  --command 'my-application' \
  --macro-script 'python3 /home/ken/macros/my_macro.py'
```

```python
from flacy_macro import Desktop

desktop = Desktop()
window = desktop.wait_window()
desktop.click(300, 200)
with desktop.hold("w"):
    desktop.wait_image(lambda image: image.getpixel((300, 200))[0] > 180)
desktop.press("Return")
desktop.relative(20, -5)  # 相对输入，也适用于游戏捕获鼠标时
```

可以将 `macros/flacy_macro.py` 放在自己的脚本旁边，或将 `macros` 目录加入 `PYTHONPATH`。`wait_image` 的判断函数接收 Pillow Image 对象，可在其中使用 OpenCV、OCR 或自己的识别模型。Python 在独立进程中运行。`type()` 支持长文本和 Unicode：库会将较长的字符串拆分为多个 IPC 请求，合成器通过定时器分批发送输入事件。文本发送完成后才返回响应；如果焦点发生变化，输入会中断并报错。Python 和命令行截图使用所选实例的 Wayland 套接字，即使调用进程使用不同的运行时目录也不受影响；`move(x, y)` 设置绝对位置，`relative(dx, dy)` 执行相对移动。两种方式都会遵守应用程序的指针锁定和范围限制。

独立宏所操作的应用程序必须在对应实例中启动。目前无法在合成器之间迁移已经打开的 Wayland 客户端。具体游戏的兼容性取决于其输入处理、后台运行行为和反作弊机制。多个实例共享计算机的 GPU 和 CPU。

## NixOS、屏幕共享与游戏

Flake 导出 `nixosModules.default` 和软件包。将该 flake 添加到系统配置的 inputs，导入模块，并启用 `programs.flacy.enable = true`。模块会为显示管理器安装 Flacy 会话，同时安装 XWayland 和用于 ScreenCast、Screenshot 的 `wlr` 门户后端。文件选择对话框由 GTK 提供。

```nix
# 添加到 inputs
flacy.url = "path:/home/ken/Projects/code/flacy_wm";
flacy.inputs.nixpkgs.follows = "nixpkgs";

# 添加到 nixosSystem 的 modules
flacy.nixosModules.default
{ programs.flacy.enable = true; }
```

构建 NixOS 后，在显示管理器中选择 Flacy。也可以在空闲 TTY 中运行 `flacy-session` 手动启动。DRM 使用 libseat/logind，设备访问权限由用户会话授予。创建 Wayland 套接字后，受管理的会话会导入 D-Bus 激活环境并启动 `flacy-session.target`，退出时将其停止。`flacy-session` 要求已安装 NixOS 模块，并拒绝同时启动第二个主要图形会话。示例系统配置不会自动应用。

合成器实现了 wlroots screencopy v3 和 ext-image-copy-capture，用于获取输出图像。浏览器和 OBS 中的屏幕共享通过 `xdg-desktop-portal-wlr` 使用 PipeWire。此版本的捕获通过 GPU 回读写入共享内存（SHM），持续捕获会带来额外开销。纹理和损伤区域跟踪器会重复使用；`copy_with_damage` 等待图像变化，不会对静止帧执行回读。输出断开时，等待中的请求会以错误结束，捕获会话也会停止。在嵌套模式下，可以在 niri 现有的门户中选择 Flacy 窗口，并通过主会话中的 OBS 捕获。

每个实例都会单独启动 XWayland。请通过 `flacy ctl spawn ...` 启动 X11 应用程序，使其获得正确的 `DISPLAY`。支持全屏、DMA-BUF、相对指针、指针约束、DRM 租赁以及 DRM 显式同步。实际能否直接扫描输出取决于缓冲区格式、GPU 和连接的显示器。

## 测试与当前限制

```sh
nix develop -c cargo test
nix develop -c cargo fmt --check
nix develop -c cargo clippy --all-targets --features x11,libei,debug -- -D warnings
nix develop -c cargo check --no-default-features --features egl,winit
nix build
nix develop -c python3 scripts/smoke-test.py
nix develop -c python3 scripts/macro-test.py
nix develop -c python3 scripts/runtime-test.py
nix develop -c python3 scripts/shader-test.py
nix develop -c python3 scripts/virtual_keyboard_protocol.py
nix develop -c dbus-run-session -- python3 scripts/nested-test.py
nix develop -c dbus-run-session -- python3 scripts/nested-test.py --close-from-host
nix develop -c python3 scripts/portal-test.py --image /tmp/flacy-portal.png
```

冒烟测试使用 GPU 和真实的 Wayland/X11 输入。门户测试会创建独立的 D-Bus、PipeWire、WirePlumber 和虚拟合成器，打开 ScreenCast 会话，并通过门户提供的文件描述符获取持续变化的视频帧。运行该测试无需停止当前桌面。

`runtime-test.py` 检查显式指定的 IPC 套接字、长文本输入取消、命令响应性以及不使用 XWayland 的启动。`shader-test.py` 检查 GLSL 重新编译失败后的处理与恢复。`virtual_keyboard_protocol.py` 检查虚拟设备之间 XKB 状态的隔离、设备断开时释放按住的按键，以及恢复物理键盘布局。`--close-from-host` 会在 niri 中定向关闭嵌套测试进程的窗口。

另有专用脚本，用于可重复的 CPU 和内存测量：

```sh
nix build
nix develop -c env FLACY_BINARY="$PWD/result/bin/flacy" python3 scripts/benchmark.py --seconds 5
```

脚本会启动独立的 1280×720 虚拟输出和一个静止的终端，分别测量极简主题与动画玻璃主题，然后结束自身启动的进程。JSON 包含可执行文件路径、以单个 CPU 核心为基准的 CPU 使用百分比以及常驻内存（RSS）。测量对象是合成器进程，不包括 GPU 负载、输入延迟或游戏性能。

这是首个版本。在日常使用前，仍需要在自己的硬件上验证 DRM 会话、显示器热插拔、游戏负载和故障恢复。目前尚未测量与 niri 的性能差异。跨启动保存窗口布局、会话锁定、门户专用窗口选择器，以及仅捕获单个窗口的功能尚未实现。自定义 GLSL 可以在上述渲染阶段访问表面或场景。目前尚不支持独立的计算着色器处理链或任意渲染通道图。

本机已执行的检查记录在 `VALIDATION.md` 中。

采用 MIT 许可证。原始 Anvil 和 Smithay 实现的作者署名保留在 `LICENSE` 和 `UPSTREAM.md` 中。
