# Data viewer · Iced + wgpu

Отдельный бинарник на Iced 0.14, `iced_plot` 0.6 и wgpu 27. Старый `data-viewer` остаётся в `numass-viewers`. Вычисления и загрузка точек у них общие (`numass-viewer-core`). Команды ниже запускаются из корня workspace.

## iced_plot

Временно используем [локальную копию `iced_plot` 0.6.0](../vendor/iced_plot/PATCHES.md). При замене графиков `Pipeline::trim` освобождает рендереры старых виджетов вместе с их GPU-буферами и MSAA-текстурами.

Когда разработчики выпустят это исправление на crates.io, замените `path` в `numass-viewer-wgpu/Cargo.toml` на версию официального крейта, сохранив фичу `canvas`. На машине с адаптером wgpu проверьте замену графиков:

```sh
cargo test -p numass-viewer-wgpu replacing_batch_releases_gpu_resources -- --ignored --test-threads=1
```

Если тест проходит на официальной версии, удалите `vendor/iced_plot` и соответствующий `exclude` из корневого `Cargo.toml`, затем зафиксируйте обновлённый `Cargo.lock`.

## Native

```sh
cargo run -p numass-viewer-wgpu -- --directory numass-processing/resources/test
```

`--printmode` включает светлую тему и утолщённые линии. Можно передать файл вместо каталога. Нужен графический сеанс. По умолчанию графики используют шейдер wgpu. Если Iced запустился на программном рендерере и видна только легенда, включите **Canvas fallback**.

### WebDAV (native)

```sh
cargo run -p numass-viewer-wgpu -- --webdav http://127.0.0.1:8085/files/
```

Передайте URL каталога вместо `--directory`. Для Basic-аутентификации задайте `NUMASS_WEBDAV_PASSWORD` в окружении процесса и передайте `--webdav https://example.org/dav/ --webdav-user alice`. Без `--webdav-user` доступ анонимный. Пароль в URL, query-параметры и аутентификация по HTTP не поддерживаются.

OpenDAL читает дерево и данные точек только по запросу. Обработка и предпросмотр выполняются на клиенте, серверу достаточно WebDAV без NUMASS API. **Reload** сохраняет подключение. **WebDAV → Open local** переключает на локальную папку; для возврата к WebDAV перезапустите viewer.

## Web

Нужны `wasm32-unknown-unknown` и Trunk. В двух терминалах:

```sh
cargo run -p numass-server --bin data-viewer-web -- numass-processing/resources/test --address 127.0.0.1:8085
```

```sh
trunk serve --config numass-viewer-wgpu/Trunk.toml --address 127.0.0.1 --port 18080
```

Откройте `http://127.0.0.1:18080`. Trunk проксирует `/files` и `/api` на локальный сервер. Для WebGPU нужен поддерживаемый браузер и защищённый контекст (localhost или HTTPS). Если `wgpu` не находит браузерный адаптер, включается Canvas из `iced_plot`. Это не тест производительности GPU.

## Проверка на данных

Перетаскивайте вертикальные разделители по краям графика, чтобы независимо менять ширину дерева и настроек.

1. Раскройте папки, отметьте файлы или нажмите **Select visible**. Дерево загружается по мере раскрытия, фильтр работает по видимым путям. **Reload** сбрасывает выбор и результаты.
2. В **Preprocessing** выберите пресет или соберите цепочку через **+ Add preprocessing step**. Нажмите на название шага для настройки FIR, baseline (head, point или константы семи каналов) или Luau. **Up / Down** меняют порядок шагов, **Remove** удаляет шаг. Пресет заменяет всю цепочку и настройки времени. Нажмите **Apply**. Правки справа меняют черновик. Повторный запуск заменяет результаты; ошибки отдельных файлов не скрывают успешные точки.
3. **Histogram** показывает каналы одной точки или сумму каналов каждого файла. **PPT** (время UTC) и **PPV** (напряжение) показывают скорость счёта без повторной обработки. Клик по маркеру выбирает точку. **Sample frame** показывает один сырой многоканальный кадр для единственной или выбранной точки, без запуска скрипта. Вернуться можно любой вкладкой графика.
4. **Export TSV** сохраняет последнюю применённую выборку, а не черновик. Для нескольких совместимых гистограмм это суммарная гистограмма, для PPT/PPV — строки по точкам. Скорость учитывает исключённые блоки, если применён `DropBadBlocks`.

Браузерной версии нужен обновлённый `data-viewer-web`: дерево, гистограмма и кадр загружаются через Leptos `server_fn` (JSON POST `/api/viewer/list`, `/api/viewer/histogram`, `/api/viewer/sample_frame`). Путь относителен корню сервера. При **Apply** на сервер передаются параметры, включая исходники Luau; обработка выполняется там. Для локального native тот же `numass-viewer-api` вызывает Rust-функции напрямую, без HTTP. Старый `data-viewer` продолжает использовать прежние маршруты. Отдельные просмотрщики не входят в прототип.

## Подсказки Luau (native)

Для шага **Script** можно использовать [luau-lsp 1.71.0](https://github.com/JohnnyMorganz/luau-lsp/releases/tag/1.71.0). Поместите доверенный исполняемый файл в `PATH` или задайте `NUMASS_LUAU_LSP` с абсолютным путём к нему. Viewer ничего не скачивает. Без сервера и в браузере остаётся встроенная проверка **Check Luau**.

- **Complete** (`Ctrl+Space`) предлагает дополнения в позиции курсора. Клик вставляет выбранный вариант в черновик этого шага.
- **Hover** показывает тип, **Signature** — сигнатуру внутри вызова. **Definition** предлагает переход к локальному определению в том же скрипте. **Diagnostics** показывает ошибки с переходом к строке.
- Запросы явные, не на каждое нажатие. Клиент передаёт текущий скрипт локальному процессу по stdio, использует общие `defs.d.luau` и останавливает сервер через 60 секунд простоя. Ответы LSP не заменяют проверку `ulua` и не меняют уже применённые настройки.

## Проверки без окна

```sh
cargo test -p numass-viewer-core -p numass-viewer-wgpu -- --test-threads=1
cargo test -p numass-viewer-api --features server
cargo test -p numass-viewer-wgpu render_real_point_with_wgpu -- --ignored
cargo test -p numass-viewer-wgpu stress_construction -- --ignored --nocapture
trunk build --config numass-viewer-wgpu/Trunk.toml
```

`render_real_point_with_wgpu` требует адаптер wgpu и проверяет пиксели трёх графиков. `stress_construction` измеряет только построение серии на CPU (100 тысяч и миллион отсчётов), не время отрисовки или загрузки на GPU. Для проверок с настоящим Luau LSP задайте `NUMASS_LUAU_LSP` и выполните `cargo test -p numass-viewer-wgpu live_ -- --ignored --test-threads=1`.
