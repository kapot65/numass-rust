-- `host.log`: `message` принимает значение любого типа, рантайм рендерит его
-- в читаемую строку (таблицы — без адресов `table: 0x…`).
-- Локали с аннотацией `any` не для рантайма: гетерогенный литерал и курсор
-- обхода чекер выводит однородно ({1} -> {number}, {} без поля next).
return function(frame: Frame, trace: DebugTrace?)
	host.log(trace, { message = "kept" })
	host.log(trace, { message = 14.5, timestamp = "120" })
	local mixed: {any} = { 1, "two", true, { nested = "x" } }
	host.log(trace, { message = mixed })
	host.log(trace, { message = { b = 1, a = 2 } })
	local self_ref = { tag = "cycle" }
	self_ref.self = self_ref
	host.log(trace, { message = self_ref })
	local deep: any = {}
	local cursor: any = deep
	for _ = 1, 8 do
		cursor.next = {}
		cursor = cursor.next
	end
	host.log(trace, { message = deep })
end