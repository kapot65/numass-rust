-- Канал, которого нет в таблице после скрипта, не возвращается в кадр.
-- `host.remove` — то же, что `frame[id] = nil`, но проходит тайпчек:
-- индексатор Frame не принимает nil.
return function(frame: Frame)
	host.remove(frame, 1)
	for _, channel in frame do
		channel.samples[1] = 9
	end
end
