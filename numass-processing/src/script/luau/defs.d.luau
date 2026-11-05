-- Definitions API скриптов preprocess-шага: типы static_params, host, кадра
-- и канала.
--
-- Единственный источник истины для тайпчека (script::check_script) и слов
-- автодополнения редактора (script::completion_words): ручного словаря имён
-- нет, имена берутся отсюда. Синхронизацию с рантаймом держат тесты
-- defs_cover_host_functions (интроспекция host-таблицы VM) и
-- defs_cover_point_fields (сериализация StaticPointParams).
--
-- Формат — definitions-синтаксис Luau (declare), принимаемый тайпчекером
-- ulua.
export type Channel = {
    samples: {number},
    delay: number,
}

export type Frame = {
    [number]: Channel,
}

declare static_params: {
    hv: number,
    start_time: string,
    acquisition_time: number,
    frame_len: number,
    bad_blocks: {number},
}

-- След кадра, зеркало `DebugTrace`. Второй аргумент скрипта — таблица
-- или nil: nil (пакетный прогон, вызов без следа) ничего не пишет. Поля с `?` можно
-- не задавать. Стиль и форма — юнионы фиксированных строк ниже (чекер
-- ловит опечатки литералов на месте вызова); 0..=255 для channel держит
-- рантайм.
export type TraceColor = {
    r: number,
    g: number,
    b: number,
}

export type TraceCurve = {
    points: {{number}},
    name: string?,
    channel: number?,
    style: ("solid" | "dashed" | "dotted")?,
    color: TraceColor?,
}

export type TraceHLine = {
    y: number,
    name: string?,
    channel: number?,
    style: ("solid" | "dashed" | "dotted")?,
    color: TraceColor?,
}

export type TraceVLine = {
    x: number,
    name: string?,
    channel: number?,
    style: ("solid" | "dashed" | "dotted")?,
    color: TraceColor?,
}

export type TraceMarkers = {
    points: {{number}},
    name: string?,
    channel: number?,
    shape: ("diamond" | "circle" | "square")?,
    filled: boolean?,
    color: TraceColor?,
}

-- `message` — значение любого типа: рантайм рендерит его в читаемую строку
-- (таблицы — `{a = 1}`, без адресов `table: 0x…`).
export type TraceLog = {
    message: any,
    timestamp: string?,
}

export type DebugTrace = {
    curves: {TraceCurve}?,
    hlines: {TraceHLine}?,
    vlines: {TraceVLine}?,
    markers: {TraceMarkers}?,
    stdout: {TraceLog}?,
}

declare host: {
    fir: (channel: Channel, left: number, center: number, right: number) -> (),
    lpf: (channel: Channel, width: number) -> (),
    hpf: (channel: Channel, width: number) -> (),
    refresh: (channel: Channel) -> (),
    remove: (frame: Frame, id: number) -> (),
    curve: (trace: DebugTrace?, curve: TraceCurve) -> (),
    hline: (trace: DebugTrace?, line: TraceHLine) -> (),
    vline: (trace: DebugTrace?, line: TraceVLine) -> (),
    markers: (trace: DebugTrace?, markers: TraceMarkers) -> (),
    log: (trace: DebugTrace?, entry: TraceLog) -> (),
}
