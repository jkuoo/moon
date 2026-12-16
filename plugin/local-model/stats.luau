--!strict

local readings = require("./reading")

local STATS_TIMEOUT = 10
local EVERY_MS = 2000
local STALE_SECONDS = 10
local WAIT_TICKS = 4

export type Trouble = { kind: "missing" | "outdated" | "failed", title: string, body: string }

return function(zeron: any, llamactl: any, server: any)
	local M = {}

	local latest = ui.state("local_model.stats", false :: any)
	local got_at = ui.state("local_model.stats_at", 0)
	local clock = ui.state("local_model.stats_clock", 0)
	local trouble = ui.state("local_model.stats_trouble", false :: any)

	local function problem(answer: any): Trouble
		local why = llamactl.problem(answer)
		if answer.missing then
			return { kind = "missing", title = server.COULDNT_RUN, body = why or "" }
		end
		local said = llamactl.message(answer) or why
		if readings.outdated(said) then
			return {
				kind = "outdated",
				title = "llamactl needs updating",
				body = "The llamactl on this PC is an older one with no stats command. Install this app again (or, when building it yourself, run scripts\\install.ps1), then open this card again.",
			}
		end
		return { kind = "failed", title = "llamactl stats failed", body = said or "llamactl stats printed JSON with no readings in it." }
	end

	local asking = false
	function M.refresh()
		if asking then
			return
		end
		asking = true
		local mark = server.mark()
		llamactl.read({ "stats", "--json" }, STATS_TIMEOUT, function(answer: any)
			asking = false
			local now = os.time()
			clock:set(now)
			local read = if llamactl.problem(answer) == nil then readings.from(answer.json) else nil
			if read == nil then
				trouble:set(problem(answer))
				return
			end
			latest:set(read)
			got_at:set(now)
			trouble:set(false)
			server.heard(answer.json.server, mark)
		end)
	end

	local waited = 0
	local function tick(at_once: boolean?)
		llamactl.reap()
		clock:set(os.time())
		local now = trouble:peek()
		local kind = if type(now) == "table" then now.kind else nil
		local wait = not at_once and (kind == "missing" or kind == "outdated") and waited < WAIT_TICKS
		waited = if wait then waited + 1 else 0
		if kind ~= nil and not (wait and kind == "missing") and not server.asking() then
			server.refresh()
		end
		if not wait then
			M.refresh()
		end
	end

	function M.watch(wanted: () -> boolean)
		local on = ui.computed(function(): boolean
			return wanted() and zeron.window().shown
		end)
		ui.effect(function()
			if on:get() then
				tick(true)
				ui.every(EVERY_MS, function()
					tick()
				end)
			end
		end)
	end

	function M.reading(): readings.Reading?
		local now = latest:get()
		return if type(now) == "table" then now else nil
	end

	function M.trouble(): Trouble?
		local now = trouble:get()
		return if type(now) == "table" then now else nil
	end

	function M.stale(): boolean
		return readings.stale(clock:get(), got_at:get(), STALE_SECONDS)
	end

	return M
end
