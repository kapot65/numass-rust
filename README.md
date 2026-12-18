# numass-rust

Монорепозиторий Rust-проектов для обработки numass-данных.

## Подпроекты

| Каталог | Назначение |
| --- | --- |
| [`dataforge-parser-rust`](dataforge-parser-rust/README.md) | Парсер протокола DataForge envelope |
| [`dataforge-parser-numass`](dataforge-parser-numass/README.md) | Типы numass-данных для DataForge |
| [`numass-processing`](numass-processing/README.md) | Общие алгоритмы обработки numass-точек |
| [`numass-analysis`](numass-analysis/README.md) | Скрипты обработки данных numass |
| [`numass-server`](numass-server/README.md) | Сервер (кросс-компиляция) |
| [`numass-viewers`](numass-viewers/README.md) | Визуализация (wasm) |
| [`numass-viewer-wgpu`](numass-viewer-wgpu/README.md) | Просмотрщик на Iced (native и web) |
| [`tqdc-controller-rust`](tqdc-controller-rust/README.md) | Контроллер TQDC (`frame-viewer`) |

Подробности — в `README.md` соответствующего подпроекта.

**Временная зависимость:** [локальная копия `iced_plot` 0.6.0](vendor/iced_plot/PATCHES.md) освобождает GPU-ресурсы удалённых графиков. Когда в crates.io выйдет версия с этим исправлением, [верните просмотрщик на официальный крейт](numass-viewer-wgpu/README.md#iced_plot).

## Системные требования

### Общие (Rust-крейты)

- Rust (cargo)

### `numass-server` (дополнительно)

Для сборки `numass-server` нужны:

- Rust (rustup) и WASM-таргет `wasm32-unknown-unknown`
- [Trunk](https://trunkrs.dev/) — сборка WASM-фронтенда (`cargo install trunk`)
- [Nushell](https://www.nushell.sh/) — для скрипта деплоя `update-web-viewer.nu`

Для кросс-компиляции (деплой на удалённую машину) дополнительно:

- [cross](https://github.com/cross-rs/cross) — кросс-компиляция (`cargo install cross`)
- Podman — контейнерный рантайм для `cross` (`sudo apt install podman`)

Обновить весь стек целиком одной командой:

```shell
rustup update && rustup target add wasm32-unknown-unknown && cargo install trunk
```

## Деплой `data-viewer-web`

Сборку и деплой выполняет скрипт [`update-web-viewer.nu`](update-web-viewer.nu):

- **Нативно** (на этой машине): сборка в `target/`, установка бинаря в `/usr/local/bin` и перезапуск systemd-сервиса `data-viewer-web`:

    ```shell
    nu update-web-viewer.nu
    ```

- **На удалённую машину** (кросс-компиляция под `x86_64-unknown-linux-gnu`): сборка в `target-cross/`, копирование бинаря по `scp` и перезапуск сервиса по `ssh`:

    ```shell
    nu update-web-viewer.nu 192.168.111.1
    ```
