-- Owns the local engine editor and library independently of the lifetime of a page.
-- A profile can be inspected without switching the model that serves a chat.
local function engine_name(id)
	if id == "image" then return "Image generation" end
	return if id == "strata" then "Strata" else "llama.cpp"
end

local function text(value)
	return if type(value) == "string" then value else ""
end

return function(zeron, ctl, server, setup, sync)
	local M = { engine_name = engine_name }
	local function state(key, initial)
		return ui.state("local_model.studio." .. key, initial)
	end
	M.tab = state("tab", "models")
	M.profile = state("profile", {})
	M.models = state("models", {})
	M.catalog = state("catalog", {})
	M.release = state("release", {})
	M.progress = state("transfer", {})
	M.bench = state("bench", {})
	M.busy = state("working", "")
	M.notice = state("notice", false)
	M.confirm = state("confirm", false)
	M.engine = state("engine", "")
	M.busy:set("")
	M.confirm:set(false)
	local pending
	local copied = 0
	local requested = 0
	local polling = false
	local dirty = false
	local mounted = 0
	local observed

	local function fail(message)
		M.notice:set({ tone = "danger", text = message })
	end
	M.fail = fail

	local function problem(answer)
		if type(answer.json) == "table" and answer.json.ok == false then
			return ctl.message(answer) or ctl.problem(answer) or "Moon couldn't complete this request."
		end
		return ctl.problem(answer)
	end

	function M.disabled()
		return M.busy:get() ~= "" or M.confirm:get() ~= false
	end

	function M.dismiss()
		M.confirm:set(false)
		pending = nil
	end

	function M.ask(title, body, label, action)
		pending = action
		M.confirm:set({title = title, body = body, label = label})
	end

	function M.accept()
		local action = pending
		M.dismiss()
		if action then action() end
	end

	local function status(info)
		local current = info.active_engine or info.engine
		local desired = zeron.setting("inference_engine"):peek()
		zeron.set_status("inference_engine", {
			badge = engine_name(current),
			tone = "neutral",
			text = if current == desired then "Current engine" else "Load a model on the Local model page to change the running engine.",
		})
	end

	-- Generation numbers protect a newly selected engine from old async responses.
	function M.refresh(engine)
		requested += 1
		local mark = requested
		local args = { "profile", "--json" }
		if engine and engine ~= "" then
			args = { "profile", "--engine", engine, "--json" }
		end
		ctl.catalog(args, 45, function(answer)
			if mark ~= requested then return end
			local why = problem(answer)
			if why then
				fail(why)
				M.engine:set(M.profile:peek().engine or "")
				return
			end
			local info = answer.json
			M.engine:set(info.engine)
			M.profile:set(info)
			status(info)
		end)
	end

	function M.list()
		copied += 1
		local mark = copied
		ctl.catalog({"library", "list"}, 45, function(answer)
			if mark ~= copied then return end
			local why = problem(answer)
			if why then fail(why) else M.models:set(answer.json.models or {}) end
		end)
	end

	function M.request(label, args, done, lane)
		if M.busy:peek() ~= "" then return end
		M.notice:set(false)
		M.busy:set(label)
		local run = lane or ctl.write
		run(args, 290, function(answer)
			M.busy:set("")
			local why = problem(answer)
			if why and not (type(answer.json) == "table" and answer.json.needs_confirmation == true) then
				fail(why)
				return
			end
			if done then done(answer.json) end
		end)
	end

	local function success(json, fallback)
		local body = text(json.message)
		M.notice:set({ tone = "success", text = if body ~= "" then body else fallback })
	end

	local function changed()
		M.refresh()
		M.list()
		server.refresh()
		server.read_log(true)
		setup.check()
		sync.recheck()
	end

	function M.image(verb)
		local labels = {load="Loading",unload="Unloading",restart="Restarting",stop="Stopping"}
		M.request(labels[verb] .. " image model…", {"profile","image",verb,"--json"}, function(json)
			success(json, "Image model updated.")
			changed()
		end)
	end

	function M.choose(engine)
		if engine == M.engine:peek() or M.disabled() then return end
		M.engine:set(engine)
		M.notice:set(false)
		M.refresh(engine)
	end

	function M.apply(settings)
		M.request("Saving profile…", {"profile", "apply", ui.json.encode(settings), "--json"}, function(json)
			success(json, "Profile saved.")
			M.refresh(settings.engine)
			setup.check()
			sync.recheck()
			server.refresh()
		end)
	end

	zeron.on_setting(function(key, value)
		if key ~= "inference_engine" or (value ~= "llama.cpp" and value ~= "strata") then return end
		if M.busy:peek() ~= "" then
			zeron.set_status(key, {badge="Busy", tone="warning", text="Wait for the current operation and choose the engine again."})
			return
		end
		zeron.set_status(key, {badge="Saving…", tone="neutral"})
		ctl.write({"profile", "apply", ui.json.encode({engine=value}), "--json"}, 30, function(answer)
			local why = problem(answer)
			if why then
				zeron.set_status(key, {badge="Couldn't change engine", tone="warning", text=why})
				return
			end
			M.refresh(value)
			setup.check()
			server.refresh()
		end)
	end)

	function M.switch(engine, path, confirmed)
		local args = {"profile", "switch", engine, path}
		if confirmed then table.insert(args, "--confirm") end
		table.insert(args, "--json")
		M.request("Loading model…", args, function(json)
			if json.needs_confirmation then
				local msg = text(json.message)
				if confirmed then
					fail(if msg ~= "" then msg else "Stop active work or wait for it to finish before switching.")
				else
					M.ask("Switch model?", if msg ~= "" then msg else "Wait for active work to finish or press Stop in chat before switching.",
						"Switch", function() M.switch(engine, path, true) end)
				end
				return
			end
			success(json, "Model loaded.")
			changed()
		end)
	end

	function M.file(kind, done)
		ctl.dialog({"pick", kind, "--json"}, 290, function(answer)
			local why = problem(answer)
			if why then fail(why) return end
			if not answer.json.cancelled and text(answer.json.path) ~= "" then done(answer.json.path) end
		end)
	end

	function M.manage(verb, path)
		local args = {"library", verb, path}
		if verb == "remove" then table.insert(args, "--confirm") end
		M.request("Updating library…", args, function(json)
			if verb ~= "favorite" then success(json, "Library updated.") end
			M.list()
			M.refresh(M.engine:peek())
			if verb == "remove" then
				setup.check()
				server.refresh()
			end
		end)
	end

	function M.search(repo)
		M.catalog:set({})
		M.request("Checking repository…", {"library", "search", repo}, function(json)
			M.catalog:set(json)
			if type(json.variants) ~= "table" or #json.variants == 0 then
				fail("No compatible model files found in this repository.")
			end
		end, ctl.catalog)
	end

	function M.check_release()
		M.request("Checking Strata releases…", {"library", "release"}, function(json)
			M.release:set(json)
		end, ctl.catalog)
	end

	function M.poll()
		if polling then return end
		polling = true
		ctl.read({"library", "progress"}, 12, function(answer)
			polling = false
			local why = problem(answer)
			if why then
				if M.progress:peek().state == "running" then fail(why) end
				return
			end
			local now = answer.json
			local was = M.progress:peek().state
			M.progress:set(now)
			if now.state == "done" and was ~= "done" then
				dirty = false
				M.list()
				M.refresh(M.engine:peek())
				M.release:set({})
				setup.check()
			end
		end)
	end

	function M.transfer(args)
		M.request("Updating download…", args, function(json)
			dirty = true
			M.poll()
			if text(json.message) ~= "" then success(json, "") end
		end)
	end

	function M.open(tab)
		M.tab:set(tab)
		if tab == "logs" then server.read_log() end
		zeron.open({plugin="local-model", page="server"})
	end

	function M.start_page()
		mounted += 1
		ui.on_cleanup(function() mounted -= 1 end)
		M.refresh()
		M.list()
		M.poll()
		ui.every(1400, function()
			if zeron.window(true).shown and (M.progress:peek().state == "running" or dirty) then
				dirty = false
				M.poll()
			end
		end)
	end

	server.on_status(function(answer)
		local data = answer.json
		if type(data) ~= "table" or type(data.running) ~= "boolean" then return end
		local signature = table.concat({text(data.engine), text(data.model), text(data.configured_model), tostring(data.healthy), tostring(data.running)}, "/")
		if observed and signature ~= observed and mounted > 0 and M.busy:peek() == "" and M.tab:peek()=="models" then
			M.refresh(M.engine:peek())
			M.list()
		end
		observed = signature
	end)

	function M.benchmark(contexts)
		M.bench:set({})
		M.request("Benchmark running…", {"benchmark", "--contexts", contexts, "--json"}, function(json)
			M.bench:set(json)
			server.refresh()
		end, ctl.measure)
	end
	function M.cancel_benchmark()
		ctl.write({"benchmark", "cancel", "--json"}, 10, function(answer)
			local why = problem(answer)
			if why then fail(why) end
		end)
	end
	return M
end
