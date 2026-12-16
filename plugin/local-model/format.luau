--!strict

local M = {}

function M.whole(n: number): string
	return string.format("%d", math.floor(n + 0.5))
end

function M.grouped(n: number): string
	local digits = string.reverse(M.whole(n))
	digits = string.gsub(digits, "(%d%d%d)", "%1,")
	digits = string.reverse(digits)
	digits = string.gsub(digits, "^,", "")
	return digits
end

function M.count(n: number): string
	local v = math.max(0, n)
	if v < 999.5 then
		return M.whole(v)
	elseif v < 999950 then
		return string.format("%.1fk", v / 1000)
	end
	return string.format("%.1fM", v / 1000000)
end

function M.percent(p: number, tenths: boolean?): string
	local v = math.max(0, p)
	if tenths then
		return string.format("%.1f%%", v)
	end
	return M.whole(v) .. "%"
end

function M.gb(mb: number): string
	return string.format("%.1f", math.max(0, mb) / 1024)
end

function M.memory(mb: number): string
	if mb >= 1024 then
		return M.gb(mb) .. " GB"
	end
	return M.whole(math.max(0, mb)) .. " MB"
end

function M.gb_of(used_mb: number, total_mb: number): string
	return `{M.gb(used_mb)} / {M.gb(total_mb)} GB`
end

function M.count_of(used: number, total: number): string
	local said = `{M.count(used)} / {M.count(total)}`
	if total > 0 then
		return `{said} ({M.percent(used / total * 100)})`
	end
	return said
end

function M.uptime(seconds: number): string
	local s = math.max(0, math.floor(seconds))
	local days, hours, minutes = s // 86400, (s % 86400) // 3600, (s % 3600) // 60
	if days > 0 then
		return `{days} d {hours} h`
	elseif hours > 0 then
		return `{hours} h {minutes} min`
	elseif minutes > 0 then
		return `{minutes} min {s % 60} s`
	end
	return `{s} s`
end

function M.speed(per_second: number): string
	return M.whole(math.max(0, per_second)) .. " tok/s"
end

function M.reply(input: number, output: number): string
	return `{M.count(input)} in → {M.count(output)} out`
end

function M.tokens(input: number, output: number, requests: number): string
	local asked = math.max(0, math.floor(requests + 0.5))
	local word = if asked == 1 then "request" else "requests"
	return `{M.count(input)} in · {M.count(output)} out · {M.count(asked)} {word}`
end

function M.program(name: string, count: number): string
	if count > 1 then
		return `{name} ×{M.whole(count)}`
	end
	return name
end

return M
