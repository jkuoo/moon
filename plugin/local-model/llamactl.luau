--!strict

local PROGRAM = "llamactl"
local GRACE = 5
local MAX_SAID = 600

export type Answer = {
	ok: boolean,
	json: any?,
	stdout: string,
	text: string,
	errors: string,
	why: string,
	missing: boolean,
}

type Job = {
	args: { string },
	timeout: number,
	done: (answer: Answer) -> (),
	deadline: number,
	settled: boolean,
}

local function trimmed(value: any): string
	local text = if type(value) == "string" then value else ""
	text = string.gsub(text, "^%s+", "")
	text = string.gsub(text, "%s+$", "")
	return text
end

local function clipped(text: string): string
	if #text <= MAX_SAID then
		return text
	end
	local at = MAX_SAID
	while at > 0 do
		local following = string.byte(text, at + 1)
		if following == nil or following < 0x80 or following >= 0xC0 then
			break
		end
		at -= 1
	end
	return string.sub(text, 1, at) .. "…"
end

local function decoded(text: string): any
	if text == "" then
		return nil
	end
	local ok, value = pcall(ui.json.decode, text)
	if ok and type(value) == "table" then
		return value
	end
	local last = string.match(text, "([^\r\n]+)$")
	if last and last ~= text then
		ok, value = pcall(ui.json.decode, last)
		if ok and type(value) == "table" then
			return value
		end
	end
	return nil
end

local function said(err: any): string
	return if type(err) == "table" and err.message then tostring(err.message) else tostring(err)
end

local function never_ran(why: string): Answer
	return { ok = false, json = nil, stdout = "", text = "", errors = "", why = why, missing = true }
end

local function never_answered(why: string): Answer
	return { ok = false, json = nil, stdout = "", text = "", errors = "", why = why, missing = false }
end

local function read(args: { string }, ran: any): Answer
	if type(ran) ~= "table" then
		return never_ran("llamactl didn't answer.")
	end
	local stdout = if type(ran.stdout) == "string" then ran.stdout else ""
	local out, err = trimmed(stdout), trimmed(ran.stderr)
	local json = decoded(out)
	if ran.status == 0 then
		return { ok = true, json = json, stdout = stdout, text = out, errors = err, why = "", missing = false }
	end
	local message = if type(json) == "table" then trimmed(json.message) else ""
	local why: string
	if message ~= "" then
		why = clipped(message)
	else
		local what = "llamactl " .. (args[1] or "")
		local head = if ran.status == -1 then `{what} ran past its time limit and was stopped.` else `{what} exited with status {tostring(ran.status)}.`
		local parts: { string } = {}
		if out ~= "" then
			table.insert(parts, out)
		end
		if err ~= "" then
			table.insert(parts, err)
		end
		local detail = table.concat(parts, "\n")
		why = if detail ~= "" then `{head}\n{clipped(detail)}` else head
	end
	return { ok = false, json = json, stdout = stdout, text = out, errors = err, why = why, missing = false }
end

return function(zeron: any)
	local M = {}

	local function lane()
		local waiting: { Job } = {}
		local running: Job? = nil
		local L = {}

		local function settle(job: Job, answer: Answer)
			if job.settled then
				return
			end
			job.settled = true
			if running == job then
				running = nil
			end
			local ok, why = pcall(job.done, answer)
			if not ok then
				print("local-model: after llamactl " .. (job.args[1] or "") .. ": " .. tostring(why))
			end
			L.next()
		end

		function L.next()
			if running ~= nil or #waiting == 0 then
				return
			end
			local job = table.remove(waiting, 1) :: Job
			running = job
			job.deadline = os.time() + job.timeout + GRACE
			local ok, promise = pcall(zeron.run, PROGRAM, job.args, { timeout = job.timeout })
			if not ok then
				settle(job, never_ran(said(promise)))
				return
			end
			promise:after(function(ran: any)
				settle(job, read(job.args, ran))
			end, function(err: any)
				settle(job, never_ran(said(err)))
			end)
		end

		function L.reap()
			local job = running
			if job and os.time() > job.deadline then
				settle(job, never_answered("llamactl " .. (job.args[1] or "") .. " didn't answer within " .. tostring(job.timeout) .. " seconds."))
			end
		end

		function L.add(args: { string }, timeout: number, done: (answer: Answer) -> ())
			table.insert(waiting, { args = args, timeout = timeout, done = done, deadline = math.huge, settled = false })
			L.reap()
			L.next()
		end

		return L
	end

	-- The file dialog waits for the person, so it has a lane of its own.
	local reads, writes, dialogs, catalog, measurements = lane(), lane(), lane(), lane(), lane()
	-- Neither network lookup nor a benchmark may block status probes or Stop.
	M.catalog = catalog.add
	M.measure = measurements.add

	function M.read(args: { string }, timeout: number, done: (answer: Answer) -> ())
		reads.add(args, timeout, done)
	end

	function M.write(args: { string }, timeout: number, done: (answer: Answer) -> ())
		writes.add(args, timeout, done)
	end

	function M.dialog(args: { string }, timeout: number, done: (answer: Answer) -> ())
		dialogs.add(args, timeout, done)
	end

	function M.reap()
		reads.reap()
		writes.reap()
		dialogs.reap()
		catalog.reap()
		measurements.reap()
	end

	function M.await(args: { string }, timeout: number): Answer
		local ok, ran = pcall(function(): any
			return zeron.run(PROGRAM, args, { timeout = timeout }):await()
		end)
		if not ok then
			return never_ran(said(ran))
		end
		return read(args, ran)
	end

	function M.problem(answer: Answer): string?
		if not answer.ok then
			return answer.why
		end
		if type(answer.json) ~= "table" then
			local head = if answer.text == "" then "llamactl printed nothing where its JSON was expected." else "llamactl printed something that isn't JSON."
			local parts: { string } = {}
			if answer.text ~= "" then
				table.insert(parts, answer.text)
			end
			if answer.errors ~= "" then
				table.insert(parts, answer.errors)
			end
			local detail = table.concat(parts, "\n")
			return if detail ~= "" then `{head}\n{clipped(detail)}` else head
		end
		return nil
	end

	function M.message(answer: Answer): string?
		local json = answer.json
		if type(json) == "table" and type(json.message) == "string" and json.message ~= "" then
			return clipped(json.message)
		end
		return nil
	end

	return M
end
