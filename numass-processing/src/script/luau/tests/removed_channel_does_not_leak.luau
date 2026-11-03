-- Удаление живёт один кадр: scratch переиспользуется, но к началу следующего
-- кадра ключ канала снова на месте.
return function(frame: Frame)
	if frame[1].samples[1] == 1 then
		host.remove(frame, 1)
	end
end
