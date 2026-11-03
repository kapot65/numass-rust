-- Аналог PreprocessParams::average: вычитает среднее первых HEAD_BINS
-- отсчётов и инвертирует сигнал. Арифметика выполняется в Luau, без
-- отдельной обвязки на каждую операцию.
--
-- Общая структура скрипта (сигнатура, формат кадра, глобалы, статические
-- локалы) — в подсказке редактора скриптов (widgets.rs) и в defs.d.luau.

-- HEAD_BINS совпадает с константой Rust. Если отсчётов в кадре меньше
-- HEAD_BINS, среднее считается по всем отсчётам.
local HEAD_BINS: number = 30

-- Второй аргумент — след открытого кадра или nil (пакетный прогон).
return function(frame: Frame, trace: DebugTrace?)
    for id, channel in frame do
        local samples: {number} = channel.samples
        local count: number = math.min(HEAD_BINS, #samples)
        local sum: number = 0
        for index = 1, count do
            sum += samples[index]
        end
        local baseline: number = if count > 0 then sum / count else 0

        -- Уровень, который вычли: на графике открытого кадра виден горизонталью.
        -- Номер канала в кадре — с нуля, в имени — с единицы, как у остальных следов.
        host.hline(trace, {
            y = baseline,
            name = string.format("baseline ch #%d", id + 1),
            channel = id,
        })

        -- Вычесть голову и инвертировать: -(sample - baseline).
        for index = 1, #samples do
            samples[index] = baseline - samples[index]
        end
    end
end
