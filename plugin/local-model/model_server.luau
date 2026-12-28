--!strict

local STATUS_TIMEOUT = 15
local ACTION_TIMEOUT = 290
local LOG_TIMEOUT = 20
local LOG_LINES = 200
local LOG_MAX_BYTES = 400000
local STALLED_SECONDS = 120
local HEARD_SECONDS = 5

export type Phase = "unknown" | "stopped" | "loading" | "running"
export type Said = { title: string, body: string }
export type Notice = { tone: string, title: string, body: string, log: boolean? }
export type Gpu = { name: string?, used_mb: number, total_mb: number }

local WORDS: { [string]: string } = {
	stopped = "Stopped",
	loading = "Loading model…",
	running = "Running",
}

local ACTING: { [string]: string } = { start = "Starting…", stop = "Stopping…", restart = "Restarting…" }
local DONE: { [string]: string } = {
	start = "The server is starting.",
	stop = "The server was stopped.",
	restart = "The server is restarting.",
}
local FAILED: { [string]: string } = {
	start = "Couldn't start the server",
	stop = "Couldn't stop the server",
	restart = "Couldn't restart the server",
}
local COULDNT_RUN = "llamactl couldn't be run"

local function phase_of(status: any): Phase
	if type(status) ~= "table" then
		return "unknown"
	elseif status.healthy == true then
		return "running"
	elseif status.running == true or status.loading == true then
		return "loading"
	end
	return "stopped"
end

local function log_text(raw: string): string
	local text = raw
	if #text > LOG_MAX_BYTES then
		text = string.sub(text, #text - LOG_MAX_BYTES + 1)
		local first = string.find(text, "\n", 1, true)
		if first then
			text = string.sub(text, first + 1)
		end
	end
	text = string.gsub(text, "\27%[[%d;?]*%a", "")
	text = string.gsub(text, "\r\n", "\n")
	text = string.gsub(text, "\r", "\n")
	text = string.gsub(text, "\t", "    ")
	text = string.gsub(text, "[^%C\n]", "")
	text = string.gsub(text, "%s+$", "")
	local lines: { string } = {}
	for line in string.gmatch(text .. "\n", "([^\n]*)\n") do
		table.insert(lines, line)
	end
	if #lines > LOG_LINES then
		text = table.concat(lines, "\n", #lines - LOG_LINES + 1, #lines)
	end
	return text
end

return function(llamactl: any)
	local M = {}
	M.ACTING = ACTING
	M.COULDNT_RUN = COULDNT_RUN

	local status = ui.state("local_model.status", false :: any)
	local trouble = ui.state("local_model.trouble", false :: any)
	local acting = ui.state("local_model.acting", "")
	local notice = ui.state("local_model.notice", false :: any)
	local stalled = ui.state("local_model.stalled", false)
	local log = ui.state("local_model.log", "")
	local log_kind = ui.state("local_model.log_kind", "idle")
	local log_trouble = ui.state("local_model.log_trouble", "")
	local log_busy = ui.state("local_model.log_busy", false)
	local unset = ui.state("local_model.unset", false)

	if acting:peek() ~= "" then
		acting:set("")
	end
	if log_busy:peek() then
		log_busy:set(false)
	end
	if log_kind:peek() == "loading" then
		log_kind:set("idle")
	end

	local function status_problem(answer: any): Said?
		local why = llamactl.problem(answer)
		if why == nil and type(answer.json.running) ~= "boolean" then
			why = "llamactl status printed JSON with no \"running\" in it."
		end
		if why == nil then
			return nil
		end
		return { title = if answer.missing then COULDNT_RUN else "llamactl status failed", body = why }
	end

	local listeners: { (answer: any) -> () } = {}
	function M.on_status(listen: (answer: any) -> ())
		table.insert(listeners, listen)
	end

	local asking, again = false, false
	local acted = 0
	local heard_at = 0
	local loading_since: number? = nil

	local function took(answer: any)
		local before = phase_of(status:peek())
		local problem = status_problem(answer)
		if problem then
			trouble:set(problem)
			status:set(false)
		else
			trouble:set(false)
			status:set(answer.json)
		end
		local now = phase_of(status:peek())
		if now == "loading" then
			local since = loading_since or os.time()
			loading_since = since
			local up = answer.json.uptime_secs
			stalled:set((if type(up) == "number" then up else os.time() - since) > STALLED_SECONDS)
		else
			loading_since = nil
			stalled:set(false)
		end
		if before == "loading" and now == "stopped" and acting:peek() == "" then
			notice:set({ tone = "danger", title = "The server stopped while the model was loading", body = "", log = true })
			M.read_log()
		elseif before == "loading" and now == "running" then
			M.read_log(true)
		end
		for _, listen in listeners do
			local ok, why = pcall(listen, answer)
			if not ok then
				print(`local-model: a status listener failed: {tostring(why)}`)
			end
		end
	end

	function M.refresh()
		if asking then
			again = true
			return
		end
		asking = true
		local asked_after = acted
		llamactl.read({ "status", "--json" }, STATUS_TIMEOUT, function(answer: any)
			asking = false
			if asked_after ~= acted then
				again = false
				M.refresh()
				return
			end
			took(answer)
			if again then
				again = false
				M.refresh()
			end
		end)
	end

	function M.asking(): boolean
		return asking
	end

	function M.poll()
		if os.time() - heard_at < HEARD_SECONDS then
			return
		end
		M.refresh()
	end

	function M.mark(): number
		return acted
	end

	function M.heard(json: any, mark: number)
		if mark ~= acted or type(json) ~= "table" or type(json.running) ~= "boolean" then
			return
		end
		heard_at = os.time()
		took({ ok = true, json = json, stdout = "", text = "", errors = "", why = "", missing = false })
	end

	function M.now(): any
		local answer = llamactl.await({ "status", "--json" }, STATUS_TIMEOUT)
		local problem = status_problem(answer)
		if problem then
			error(`{problem.title}: {problem.body}`, 0)
		end
		return answer.json
	end

	local log_asking = false
	function M.read_log(quietly: boolean?)
		if log_asking then
			return
		end
		log_asking = true
		if not quietly then
			log_busy:set(true)
		end
		if log_kind:peek() == "idle" then
			log_kind:set("loading")
		end
		llamactl.read({ "logs", "--json" }, LOG_TIMEOUT, function(answer: any)
			log_asking = false
			log_busy:set(false)
			if not answer.ok or type(answer.json) ~= "table" or type(answer.json.text) ~= "string" then
				log_trouble:set(llamactl.message(answer) or llamactl.problem(answer) or "The log was unavailable.")
				log_kind:set("failed")
				return
			end
			local text = log_text(answer.json.text)
			log:set(text)
			log_trouble:set("")
			log_kind:set(if text == "" then "empty" else "ready")
		end)
	end

	function M.act(verb: string)
		if FAILED[verb] == nil or acting:peek() ~= "" then
			return
		end
		acting:set(verb)
		notice:set(false)
		llamactl.write({ verb }, ACTION_TIMEOUT, function(answer: any)
			acting:set("")
			acted += 1
			local why = llamactl.problem(answer)
			local message = llamactl.message(answer)
			if why then
				notice:set({ tone = "danger", title = FAILED[verb], body = why })
			elseif answer.json.ok ~= true then
				notice:set({ tone = "danger", title = FAILED[verb], body = message or "llamactl said it didn't work, and not why." })
			else
				notice:set({ tone = "success", title = message or DONE[verb], body = "" })
				local known = status:peek()
				if type(known) == "table" then
					local expected = table.clone(known)
					local up = verb ~= "stop"
					expected.running, expected.healthy, expected.loading = up, false, up
					expected.message = nil
					status:set(expected)
				end
				loading_since = nil
				stalled:set(false)
			end
			M.refresh()
			M.read_log()
		end)
	end

	function M.dismiss()
		notice:set(false)
	end

	function M.status(): any
		local now = status:get()
		return if type(now) == "table" then now else nil
	end

	function M.phase(): Phase
		return phase_of(status:get())
	end

	function M.phase_now(): Phase
		return phase_of(status:peek())
	end

	function M.stalled(): boolean
		return stalled:get() == true
	end

	function M.trouble(): Said?
		local now = trouble:get()
		return if type(now) == "table" then now else nil
	end

	function M.acting(): string
		return acting:get()
	end

	-- Set from llamactl setup: the server program or model isn't chosen yet, so it can't start.
	function M.set_unset(value: boolean)
		if unset:peek() ~= value then
			unset:set(value)
		end
	end

	function M.unset(): boolean
		return unset:get() == true
	end

	function M.may(verb: string): boolean
		local phase = M.phase()
		if verb ~= "stop" and M.unset() and phase ~= "running" and phase ~= "loading" then
			return false
		end
		if phase == "unknown" then
			return M.trouble() ~= nil
		elseif verb == "start" then
			return phase == "stopped"
		end
		return phase ~= "stopped"
	end

	function M.notice(): Notice?
		local now = notice:get()
		return if type(now) == "table" then now else nil
	end

	function M.log(): string
		return log:get()
	end

	function M.log_kind(): string
		return log_kind:get()
	end

	function M.log_trouble(): string
		return log_trouble:get()
	end

	function M.log_busy(): boolean
		return log_busy:get() == true
	end

	function M.text(field: string): string?
		local now = M.status()
		local value = if now then now[field] else nil
		return if type(value) == "string" and value ~= "" then value else nil
	end

	function M.number(field: string): number?
		local now = M.status()
		local value = if now then now[field] else nil
		return if type(value) == "number" then value else nil
	end

	function M.gpu(): Gpu?
		local now = M.status()
		local gpu = if now then now.gpu else nil
		if type(gpu) ~= "table" or type(gpu.used_mb) ~= "number" or type(gpu.total_mb) ~= "number" then
			return nil
		end
		return { name = if type(gpu.name) == "string" and gpu.name ~= "" then gpu.name else nil, used_mb = gpu.used_mb, total_mb = gpu.total_mb }
	end

	function M.word(): string
		local phase = M.phase()
		if M.unset() and (phase == "stopped" or (phase == "unknown" and M.trouble() == nil)) then
			return "Not set up"
		end
		if phase == "unknown" then
			return if M.trouble() then "Unknown" else "Checking…"
		end
		return WORDS[phase]
	end

	function M.line(): string
		local parts: { string } = { M.word() }
		local model = M.text("model")
		if model then
			table.insert(parts, model)
		end
		return table.concat(parts, " · ")
	end

	return M
end
