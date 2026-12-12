# Flacy

Экспериментальный Wayland-композитор на Rust и Smithay для NixOS. Окна находятся на общей плоскости, камера свободно перемещается и меняет масштаб. За основу DRM, управления устройствами и Wayland-протоколов взят Anvil из Smithay, зафиксированный на коммите `0eee9828`.

## Запуск внутри niri

```sh
./scripts/test-nested
```

Скрипт собирает проект, открывает окно Flacy и запускает в нём `foot`. Тестовая сессия использует **Alt** как `Mod`, чтобы основные бинды Super оставались доступны в niri. У неё отдельная D-Bus-сессия. Обычный запуск использует Super. Тестовые скрипты берут `config/default.toml`; свои параметры можно передать напрямую: `./scripts/test-nested --config ~/.config/flacy/config.toml --command ghostty`.

```sh
./flacy run
./flacy --name test ctl spawn foot
./flacy --name test theme macos
./flacy --name test screenshot /tmp/flacy.png
./flacy --name test ctl quit
```

Первый запуск скачивает Rust и зависимости через Nix. Для дальнейшей разработки удобно один раз войти в `nix develop`, выполнить `cargo build`, а затем запускать `target/debug/flacy`. `cargo build --release` включает оптимизацию, thin LTO и одну единицу генерации кода. Установленный пакет запускается через `nix run . -- run` или `nix build` и `./result/bin/flacy`.

## Управление

| Сочетание | Действие |
| --- | --- |
| Mod + ЛКМ и движение | Перемещение окна вместе с группой. На пустом месте перемещает камеру |
| Mod + средняя кнопка и движение | Перемещение камеры |
| Mod + колесо | Масштаб относительно указателя |
| Указатель в верхнем левом углу | Возврат к `default_zoom` с сохранением точки под указателем |
| Mod + стрелки | Перемещение камеры |
| Mod + `-` / `=` / BackSpace | Отдаление / приближение / стандартный масштаб |
| Mod + A/D/W/S | Фокус на соседнее окно и центрирование камеры |
| Mod + Shift + A/D/W/S | Присоединение к ближайшей группе в указанном направлении |
| Mod + B | Отсоединение текущего окна |
| Mod + `[` / `]` | Предыдущее / следующее окно группы |
| Mod + Shift + колесо | Пролистывание группы |
| Mod + F | Полноэкранный режим |
| Mod + V | Центрирование выбранного окна |
| Mod + N | Закрытие окна |
| Mod + Q / Return | Ghostty / foot |
| Mod + R | fuzzel |
| Mod + 1…0 | Переход к закладке камеры |
| Mod + Shift + 1…3 | Запись закладки камеры |
| Mod + Shift + R | Перечитать конфиг и шейдеры |
| Alt + Shift | Переключение us/ru |
| Mod + Ctrl + Escape | Завершение Flacy |

При перетаскивании окна к краю другого окна они соединяются с зазором `gap`. Все четыре стороны доступны. Связи образуют группы, которые можно перемещать целиком. Циклические связи отклоняются. Изменение размеров окна перестраивает расположение его группы.

Координаты мира имеют тип `f64`, а камера проецирует видимую область в экранные координаты. Плоскость допускает движение в обе стороны по обеим осям. Ограничения точности чисел и ресурсов компьютера сохраняются. Закладки и расположение окон пока живут до завершения экземпляра.

## Конфиг

```sh
./flacy init
./flacy check
./flacy ctl reload
```

Основной путь — `~/.config/flacy/config.toml`. Можно передать `--config /путь/config.toml`. Полный пример находится в `config/default.toml`. Неизвестные поля и некорректные числовые значения вызывают ошибку. Неудачная перезагрузка сохраняет предыдущий конфиг. Явно указанный отсутствующий файл вызывает ошибку.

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

Таблицы используют значения по умолчанию для пропущенных полей. `[binds]` задаёт полный набор биндов, если таблица присутствует. При запуске через `--mod-key Alt` подстановка `Mod` берёт Alt. Команды разбираются с обычными кавычками, как аргументы программы. Для конвейеров и shell-подстановок явно используйте `spawn sh -c '...'`.

Хуки `open`, `close`, `focus`, `move`, `zoom`, `attach`, `detach`, `theme`, `fullscreen` запускают процессы асинхронно. В окружении доступны `FLACY_EVENT`, `FLACY_WINDOW`, `FLACY_SOCKET`, `WAYLAND_DISPLAY`, `DISPLAY`. Часто возникающие события могут запустить много процессов, поэтому длительные обработчики удобнее держать в одном внешнем процессе.

Монитор `HDMI-A-2` в примере настроен на 1920×1080 и ближайшую доступную частоту к 71.910 Гц. `[outputs.ИМЯ]` поддерживает `width`, `height`, `refresh`, `scale`, `x`, `y`. Режимы DRM выбираются при запуске или подключении монитора. `[headless]` задаёт размеры и частоту виртуального выхода.

## Визуал и GLSL

```sh
./flacy theme minimal
./flacy theme glass
./flacy theme macos
./flacy theme neon
./flacy theme ./themes/my-theme.toml
```

`macos` — псевдоним демонстрационного `glass`. Пресет меняет фон, рамки, заголовки окон, прозрачность, скругление и программы GLSL. Настройка применяется сразу, приложения продолжают работать.

Стекло снимает содержимое framebuffer позади окна, размывает его девятью выборками, смещает координаты выборки около краёв и добавляет светлую кромку. Степень видимости стекла задаётся `opacity` окна. Фон `aurora` демонстрирует пиксельный шейдер, `ripple` — реакцию на события. `minimal` отключает стекло и скругление.

```toml
# Файл визуального пресета, либо поля внутри [visual] основного конфига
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

В основном конфиге таблица событий называется `[visual.event_shaders]`. Пути разрешаются относительно файла конфига или пресета. `shader` применяется к поверхностям окон, `background_shader` рисует за окнами, `overlay_shader` — над сценой. Событийный шейдер временно подменяет поверхностный на 250 мс. `close` виден на оставшихся поверхностях сцены, снимок закрытого окна пока не сохраняется.

Поверхностный шейдер использует интерфейс Smithay GLES с `tex`, `v_coords`, `alpha` и строкой `//_DEFINES_`. Начните с `shaders/rounded.frag` или `shaders/neon.frag`. Пиксельный шейдер использует `size`, `v_coords`, `alpha` и пишется без `#version`. Дополнительные uniforms — `u_size`, `u_radius`, `u_time`, `u_event`, `u_progress`, `u_zoom`. В поверхностных шейдерах `u_size` и `u_radius` заданы в итоговых физических пикселях с учётом масштаба выхода и камеры; повторно умножать радиус на `u_zoom` не нужно. Значения `u_event` соответствуют порядку `open=1`, `close=2`, `focus=3`, `move=4`, `zoom=5`, `attach=6`, `detach=7`, `theme=8`, `fullscreen=9`.

`animated = true` обновляет эффект каждый кадр. Статические эффекты используют отслеживание повреждённых областей. Встроенное непрозрачное скругление сохраняет частичные обновления клиента и отсечение перекрытых областей; пользовательские GLSL обрабатываются консервативно. Стекло копирует только видимую часть окна, поэтому приближение не создаёт текстуру размером со всё увеличенное окно. Ошибки компиляции GLSL доступны через `flacy ctl status` и журнал, предыдущая успешно скомпилированная программа продолжает использоваться. Полноэкранные поверхности используют отдельный путь отрисовки, позволяющий DRM direct scanout.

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

`attach left 1` присоединяет текущее окно к правой стороне окна 1, которое находится слева от него. Аналогично работают остальные направления. Идентификаторы выдаёт `windows`.

Каждый экземпляр имеет сокет `$XDG_RUNTIME_DIR/flacy-ИМЯ.sock` с правами `0600`. Выбор экземпляра — `--name ИМЯ`, `--socket ПУТЬ` или переменная `FLACY_SOCKET`. В сокет отправляется JSON-массив строк с переводом строки, ответ содержит `ok` и `result` либо `error`.

## Макросы с анализом изображения

```sh
./scripts/test-macro
./flacy --name macro screenshot /tmp/macro.png
./flacy --name macro ctl quit
```

Скрипт запускает виртуальный композитор на GPU с собственным Wayland-сокетом, XWayland и seat, открывает терминал и выполняет конечный пример `macros/vision_example.py`. Он вводит текст, получает изображение экрана, проверяет визуальное условие и сохраняет снимок. Физическая клавиатура и мышь основной сессии управляют вашими обычными приложениями.

Для своей программы задайте `--command`, для макроса — `--macro-script`. Для наблюдения в окне можно выбрать `--backend nested --isolated`. Процесс с `--isolated` получает ввод через свой IPC.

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
desktop.relative(20, -5)  # Относительный ввод, в том числе при захвате мыши игрой
```

Библиотеку `macros/flacy_macro.py` можно положить рядом с вашим скриптом или добавить каталог `macros` в `PYTHONPATH`. Предикат `wait_image` принимает Pillow Image. В нём можно использовать OpenCV, OCR или собственную модель распознавания. Python работает отдельным процессом. `type()` поддерживает длинный текст и Unicode: библиотека делит большие строки на IPC-запросы, а композитор отправляет события небольшими порциями через таймер. Ответ приходит после отправки текста; при смене фокуса ввод прерывается с ошибкой. Снимки Python и CLI используют Wayland-сокет выбранного экземпляра, даже если у вызывающего процесса другой runtime-каталог; `move(x, y)` задаёт абсолютную позицию, `relative(dx, dy)` — относительное движение. Блокировка и ограничение указателя приложением учитываются в обоих случаях.

Приложение для независимого макроса нужно запускать внутри этого экземпляра. Перенос уже открытого Wayland-клиента между композиторами отсутствует. Совместимость конкретной игры зависит от её обработки ввода, фоновой работы и античита. Несколько экземпляров делят GPU и CPU компьютера.

## NixOS, экран и игры

Flake экспортирует `nixosModules.default` и пакет. Добавьте flake в inputs своей конфигурации, импортируйте модуль и включите `programs.flacy.enable = true`. Модуль устанавливает сессию Flacy для дисплей-менеджера, XWayland и portal backend `wlr` для ScreenCast и Screenshot. Файловый диалог обслуживает GTK.

```nix
# В inputs
flacy.url = "path:/home/ken/Projects/code/flacy_wm";
flacy.inputs.nixpkgs.follows = "nixpkgs";

# В modules nixosSystem
flacy.nixosModules.default
{ programs.flacy.enable = true; }
```

После сборки NixOS выберите Flacy в дисплей-менеджере. Ручной запуск из свободной TTY — `flacy-session`. DRM использует libseat/logind, права на устройства выдаёт сессия пользователя. После создания Wayland-сокета управляемая сессия импортирует окружение активации D-Bus и запускает `flacy-session.target`; при выходе останавливает его. `flacy-session` требует установленного NixOS-модуля и отказывается запускать вторую основную графическую сессию одновременно. Пример конфигурации системы автоматически не применяется.

Композитор реализует wlroots screencopy v3 и ext-image-copy-capture для получения изображения выходов. Для демонстрации экрана в браузере и OBS используется PipeWire через `xdg-desktop-portal-wlr`. Захват в этой версии использует GPU readback в SHM. При постоянном захвате это даёт дополнительную нагрузку. Текстуры и damage tracker переиспользуются; `copy_with_damage` ждёт изменения изображения и не выполняет readback неподвижного кадра. При отключении выхода ожидающие запросы завершаются ошибкой, а сессии захвата останавливаются. Во вложенном режиме можно выбрать окно Flacy в существующем портале niri и захватить его в OBS основной сессии.

XWayland запускается отдельно для каждого экземпляра. Запускайте X11-приложения через `flacy ctl spawn ...`, чтобы они получили нужный `DISPLAY`. Поддерживаются fullscreen, DMA-BUF, relative pointer, pointer constraints, DRM leasing и explicit sync на DRM. Фактический direct scanout зависит от формата буфера, GPU и подключённого монитора.

## Проверки и текущие границы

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

Smoke-тест использует GPU и настоящий Wayland/X11-ввод. Тест портала создаёт отдельные D-Bus, PipeWire, WirePlumber и виртуальный композитор, открывает ScreenCast-сессию и получает меняющиеся видеокадры через выданный порталом файловый дескриптор. Для него не нужна остановка текущего рабочего стола.

`runtime-test.py` проверяет явный IPC-сокет, отмену длинного ввода, отзывчивость команд и запуск без XWayland. `shader-test.py` проверяет отклонённую перекомпиляцию и восстановление GLSL. `virtual_keyboard_protocol.py` проверяет разделение XKB-состояния виртуальных устройств, отпускание удерживаемых клавиш при отключении и возврат к физической раскладке. `--close-from-host` адресно закрывает окно вложенного тестового процесса в niri.

Для воспроизводимого замера CPU и памяти есть отдельный сценарий:

```sh
nix build
nix develop -c env FLACY_BINARY="$PWD/result/bin/flacy" python3 scripts/benchmark.py --seconds 5
```

Он запускает собственный виртуальный выход 1280×720 с одним неподвижным терминалом, отдельно измеряет минимальную тему и анимированное стекло, затем завершает свои процессы. JSON содержит путь к бинарнику, CPU в процентах одного ядра и RSS. Это измерение процесса композитора; оно не измеряет нагрузку GPU, задержку ввода или скорость игр.

Это первая версия. Полноценная ежедневная эксплуатация требует проверки DRM-сессии, горячего подключения мониторов, игровых нагрузок и восстановления после сбоев на вашем оборудовании. Скорость относительно niri ещё не измерялась. Сохранение раскладки окон между запусками, session-lock, отдельный picker окон для портала и захват исключительно одного окна пока отсутствуют. Пользовательские GLSL имеют доступ к поверхности или сцене в описанных точках рендера. Отдельная цепочка compute-шейдеров и произвольный граф render passes пока отсутствуют.

Проверки, выполненные на этой системе, записаны в `VALIDATION.md`.

Лицензия MIT. Исходная реализация Anvil и Smithay сохраняет авторство в `LICENSE` и `UPSTREAM.md`.
