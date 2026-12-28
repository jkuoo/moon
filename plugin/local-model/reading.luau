--!strict

local WORKING_FOR_MS = 180000
local AHEAD_MS = 60000
local MOST_PROGRAMS = 5

export type Meter = { used: number, total: number }
export type Totals = { input: number, output: number, requests: number }
export type Program = { name: string, count: number, cpu: number?, ram_mb: number? }
export type Gpu = { name: string?, memory: Meter, load: number?, temp: number?, watts: number? }
export type Chat = {
	title: string?,
	context: Meter?,
	last_in: number?,
	last_out: number?,
	speed: number?,
	prompt_speed: number?,
	working: boolean,
}
export type Reading = {
	at_ms: number?,
	cpu: number?,
	cores: number?,
	ram: Meter?,
	gpu: Gpu?,
	server_ram_mb: number?,
	server_cpu: number?,
	active_requests: number?,
	loading_percent: number?,
	acceptance_rate: number?,
	generation_tps: number?,
	prompt_tps: number?,
	slots: Meter?,
	chat: Chat?,
	today: Totals?,
	all_time: Totals?,
	programs: { Program },
}

local M = {}

local function number(value: any): number?
	return if type(value) == "number" and value == value then value else nil
end

local function text(value: any): string?
	return if type(value) == "string" and value ~= "" then value else nil
end

local function record(value: any): any
	return if type(value) == "table" then value else nil
end

local function meter(used: any, total: any): Meter?
	local u, t = number(used), number(total)
	if u == nil or t == nil or t <= 0 then
		return nil
	end
	return { used = math.max(0, u), total = t }
end

local function totals(value: any): Totals?
	local t = record(value)
	if t == nil then
		return nil
	end
	local input, output, requests = number(t.input_tokens), number(t.output_tokens), number(t.requests)
	if input == nil and output == nil and requests == nil then
		return nil
	end
	return { input = input or 0, output = output or 0, requests = requests or 0 }
end

function M.working(working: any, updated_ms: any, now_ms: any): boolean
	local updated, now = number(updated_ms), number(now_ms)
	if working ~= true or updated == nil or now == nil then
		return false
	end
	return now - updated <= WORKING_FOR_MS and updated - now <= AHEAD_MS
end

local function gpu(value: any): Gpu?
	local g = record(value)
	local memory = if g then meter(g.used_mb, g.total_mb) else nil
	if g == nil or memory == nil then
		return nil
	end
	return { name = text(g.name), memory = memory, load = number(g.util_percent), temp = number(g.temp_c), watts = number(g.power_w) }
end

local function chat(value: any, now_ms: any): Chat?
	local c = record(value)
	if c == nil or (text(c.id) == nil and text(c.title) == nil and number(c.context_used) == nil) then
		return nil
	end
	local last = record(c.last)
	return {
		title = text(c.title),
		context = meter(c.context_used, c.context_window),
		last_in = if last then number(last.input_tokens) else nil,
		last_out = if last then number(last.output_tokens) else nil,
		speed = if last then number(last.output_per_second) else nil,
		prompt_speed = if last then number(last.prompt_per_second) else nil,
		working = M.working(c.working, c.updated_ms, now_ms),
	}
end

local function programs(value: any): { Program }
	local out: { Program } = {}
	for _, item in record(value) or {} do
		local p = record(item)
		local name = if p then text(p.name) else nil
		if p and name then
			table.insert(out, { name = name, count = math.max(1, number(p.count) or 1), cpu = number(p.cpu_percent), ram_mb = number(p.ram_mb) })
			if #out >= MOST_PROGRAMS then
				break
			end
		end
	end
	return out
end

function M.from(json: any): Reading?
	local top = record(json)
	local system = if top then record(top.system) else nil
	if top == nil or top.ok ~= true or system == nil then
		return nil
	end
	local server = record(top.server) or {}
	local usage = record(top.usage) or {}
	local telemetry = record(server.telemetry) or {}
	local rates = record(telemetry.rates) or {}
	local work = record(telemetry.work) or {}
	return {
		at_ms = number(top.at_ms),
		cpu = number(system.cpu_percent),
		cores = number(system.cpu_cores),
		ram = meter(system.ram_used_mb, system.ram_total_mb),
		gpu = gpu(top.gpu),
		server_ram_mb = number(server.server_ram_mb),
		server_cpu = number(server.cpu_percent),
		active_requests = number(top.active_requests) or number(server.active_requests) or number(work.active) or number(server.slots_busy),
		loading_percent = number(top.loading_percent) or number(server.loading_percent),
		acceptance_rate = number(top.acceptance_rate) or number(server.acceptance_rate),
		generation_tps = number(top.generation_tps) or number(server.generation_tps) or number(rates.answer_tok_s),
		prompt_tps = number(top.prompt_tps) or number(server.prompt_tps) or number(rates.prefill_tok_s),
		slots = meter(server.slots_busy, server.slots_total),
		chat = chat(usage.latest, top.at_ms),
		today = totals(usage.today),
		all_time = totals(usage.all_time),
		programs = programs(top.processes),
	}
end

function M.share(of: Meter?): number
	if of == nil or of.total <= 0 then
		return 0
	end
	return math.clamp(of.used / of.total, 0, 1)
end

function M.tone(share: number): string
	if share > 0.95 then
		return "danger"
	elseif share > 0.85 then
		return "warning"
	end
	return "accent"
end

function M.stale(now: number, got: number, limit: number): boolean
	return got <= 0 or now - got > limit
end

function M.outdated(why: string?): boolean
	return why ~= nil and string.find(string.lower(why), "unknown command", 1, true) ~= nil
end

return M
