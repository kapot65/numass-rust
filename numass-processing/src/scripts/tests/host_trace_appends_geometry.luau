-- След — тот же словарь, что пришёл вторым аргументом. `host.*` дописывает
-- геометрию и не трогает уже лежащие там записи.
return function(frame: Frame, trace: DebugTrace?)
	host.curve(trace, {
		points = { { 0, 1 }, { 8, 2 } },
		name = "gate",
		channel = 0,
		style = "dashed",
		color = { r = 1, g = 0, b = 0 },
	})
	host.hline(trace, { y = 12, name = "TRIGGER" })
	host.vline(trace, { x = 40, name = "RESET", style = "dotted" })
	host.markers(trace, {
		points = { { 40, 3.5 } },
		name = "ev ch #1",
		channel = 0,
		shape = "diamond",
		filled = false,
	})
	host.log(trace, { message = "kept", timestamp = "120" })
end
