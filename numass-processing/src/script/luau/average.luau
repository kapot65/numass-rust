-- Оцениваем базовую линию по первым отсчётам и инвертируем сигнал.
-- В открытом кадре показываем уровень каждого канала горизонтальной линией.
local HEAD_BINS: number = 30

return function(frame: Frame, trace: DebugTrace?)
    for id, channel in frame do
        local samples: {number} = channel.samples
        local count: number = math.min(HEAD_BINS, #samples)
        local sum: number = 0
        for index = 1, count do
            sum += samples[index]
        end
        local baseline: number = if count > 0 then sum / count else 0

        host.hline(trace, {
            y = baseline,
            name = string.format("baseline ch #%d", id + 1),
            channel = id,
        })

        for index = 1, #samples do
            samples[index] = baseline - samples[index]
        end
    end
end
