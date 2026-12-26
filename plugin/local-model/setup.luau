--!strict

-- First-run setup: whether the server program and model are chosen, what was found
-- on this PC, the person's choice, and saving it. All of it through llamactl
-- (`setup`, `pick`, `setup apply`), which also picks launch settings for the model.

local CHECK_TIMEOUT = 15
local SCAN_TIMEOUT = 30
local PICK_TIMEOUT = 290
local SAVE_TIMEOUT = 30

export type Kind = "server" | "model" | "mmproj"
export type Said = { title: string, body: string }
export type Option = { value: string, label: string, description: string? }

local KINDS: { Kind } = { "server", "model", "mmproj" }

local function text(value: any): string
	return if type(value) == "string" then value else ""
end

local function folder(path: string): string
	return string.match(path, "^(.*)[\\/][^\\/]*$") or ""
end

local function file_name(path: string): string
	return string.match(path, "([^\\/]+)$") or path
end

local function size(mb: any): string?
	if type(mb) ~= "number" then
		return nil
	end
	if mb >= 1024 then
		return string.format("%.1f GB", mb / 1024)
	end
	return string.format("%d MB", math.floor(mb))
end

return function(zeron: any, llamactl: any, server: any, sync: any)
	local M = {}
	M.KINDS = KINDS

	local report = ui.state("local_model.setup", false :: any)
	local found = ui.state("local_model.setup_found", false :: any)
	local scanning = ui.state("local_model.setup_scanning", false)
	local trouble = ui.state("local_model.setup_trouble", false :: any)
	local picking = ui.state("local_model.setup_picking", "")
	local saving = ui.state("local_model.setup_saving", false)
	local refused = ui.state("local_model.setup_refused", false :: any)
	local saved = ui.state("local_model.setup_saved", false :: any)
	local editing = ui.state("local_model.setup_editing", false)
	local chosen: { [string]: any } = {
		server = ui.state("local_model.setup_server", ""),
		model = ui.state("local_model.setup_model", ""),
		mmproj = ui.state("local_model.setup_mmproj", ""),
	}

	for _, busy in { scanning, saving } do
		if busy:peek() then
			busy:set(false)
		end
	end
	if picking:peek() ~= "" then
		picking:set("")
	end

	local function failed(answer: any, what: string): Said
		local why = llamactl.problem(answer) or llamactl.message(answer)
		if why == nil and type(answer.json) ~= "table" then
			why = "llamactl printed something that isn't the JSON expected."
		end
		why = why or "llamactl didn't say why."
		return { title = if answer.missing then server.COULDNT_RUN else `llamactl {what} failed`, body = why }
	end

	-- An older llamactl has no setup command; then nothing here is shown.
	local function outdated(answer: any): boolean
		local said = string.lower(llamactl.message(answer) or answer.why or "")
		return string.find(said, "unknown command", 1, true) ~= nil
	end

	local function took(json: any)
		report:set(json)
		server.set_unset(json.needed == true)
	end

	local function same_path(a: string, b: string): boolean
		return a ~= "" and string.lower(a) == string.lower(b)
	end

	-- The image file follows the model. `auto_image` is the one filled in here ("" for
	-- none); anything else in the box was chosen by the person, for `hand_for`'s model.
	local auto_image = chosen.mmproj:peek()
	local hand_for: string? = nil
	local last_model = chosen.model:peek()

	-- While the configured model is the one chosen, its configured image file (or none,
	-- if it has none); else the first one found in the chosen model's own folder.
	local function suggest_image()
		local model = chosen.model:peek()
		local pick = ""
		local now = report:peek()
		local files = if type(now) == "table" and type(now.files) == "table" then now.files else {}
		local configured_model = if type(files.model) == "table" then text(files.model.path) else ""
		local image = if type(files.mmproj) == "table" then files.mmproj else {}
		local configured_image = text(image.path)
		local same_model = same_path(model, configured_model)
		if same_model and configured_image == "" then
			-- The configured model runs without pictures; keep it that way.
			pick = ""
		elseif same_model and image.found == true then
			pick = configured_image
		else
			local list = found:peek()
			local beside = folder(model)
			if type(list) == "table" and type(list.mmproj) == "table" and beside ~= "" then
				for _, i in list.mmproj do
					if same_path(folder(text(i.path)), beside) then
						pick = text(i.path)
						break
					end
				end
			end
		end
		auto_image = pick
		chosen.mmproj:set(pick)
	end

	ui.effect(function()
		local image = chosen.mmproj:get()
		if image ~= auto_image then
			hand_for = chosen.model:peek()
			auto_image = "\0"
		end
	end)

	ui.effect(function()
		local model = chosen.model:get()
		if model == last_model then
			return
		end
		last_model = model
		if hand_for == nil or not same_path(hand_for, model) then
			hand_for = nil
			suggest_image()
		end
	end)

	-- Fills in what isn't chosen yet: the configured file when it exists, else the
	-- first one found; the image file as `suggest_image` says.
	local function suggest()
		local now = report:peek()
		local files = if type(now) == "table" and type(now.files) == "table" then now.files else {}
		local list = found:peek()
		list = if type(list) == "table" then list else {}
		for _, kind in { "server", "model" } do
			local box = chosen[kind]
			if box:peek() == "" then
				local configured = files[kind]
				if type(configured) == "table" and configured.found == true and text(configured.path) ~= "" then
					box:set(configured.path)
				elseif kind == "server" and type(list.servers) == "table" and list.servers[1] then
					box:set(text(list.servers[1].path))
				elseif kind == "model" and type(list.models) == "table" then
					for _, m in list.models do
						if m.complete == true then
							box:set(text(m.path))
							break
						end
					end
				end
			end
		end
		last_model = chosen.model:peek()
		if hand_for == nil or not same_path(hand_for, last_model) then
			hand_for = nil
			suggest_image()
		end
	end

	function M.check(done: ((json: any) -> ())?)
		llamactl.read({ "setup", "--json", "--no-scan" }, CHECK_TIMEOUT, function(answer: any)
			if llamactl.problem(answer) == nil and type(answer.json) == "table" then
				took(answer.json)
				if done then
					done(answer.json)
				end
			elseif outdated(answer) then
				report:set(false)
				server.set_unset(false)
			end
		end)
	end

	function M.scan()
		if scanning:peek() then
			return
		end
		scanning:set(true)
		llamactl.read({ "setup", "--json" }, SCAN_TIMEOUT, function(answer: any)
			scanning:set(false)
			if llamactl.problem(answer) ~= nil or type(answer.json) ~= "table" then
				if not outdated(answer) then
					trouble:set(failed(answer, "setup"))
				end
				return
			end
			trouble:set(false)
			took(answer.json)
			found:set(if type(answer.json.found) == "table" then answer.json.found else false)
			suggest()
		end)
	end

	function M.pick(kind: Kind)
		if picking:peek() ~= "" then
			return
		end
		picking:set(kind)
		llamactl.dialog({ "pick", kind, "--json" }, PICK_TIMEOUT, function(answer: any)
			picking:set("")
			if llamactl.problem(answer) ~= nil or type(answer.json) ~= "table" then
				trouble:set(failed(answer, "pick"))
				return
			end
			if answer.json.cancelled == true then
				return
			end
			local path = text(answer.json.path)
			if path == "" then
				trouble:set({ title = "llamactl pick failed", body = "It answered without a file and without saying the dialog was cancelled." })
				return
			end
			trouble:set(false)
			refused:set(false)
			chosen[kind]:set(path)
		end)
	end

	function M.save()
		if saving:peek() then
			return
		end
		local args = { "setup", "apply", "--server", chosen.server:peek(), "--model", chosen.model:peek() }
		if chosen.mmproj:peek() ~= "" then
			table.insert(args, "--mmproj")
			table.insert(args, chosen.mmproj:peek())
		end
		table.insert(args, "--json")
		saving:set(true)
		refused:set(false)
		saved:set(false)
		llamactl.write(args, SAVE_TIMEOUT, function(answer: any)
			saving:set(false)
			if llamactl.problem(answer) ~= nil or type(answer.json) ~= "table" or answer.json.ok ~= true then
				refused:set(failed(answer, "setup apply"))
				return
			end
			saved:set(answer.json)
			editing:set(false)
			M.check()
			sync.recheck()
		end)
	end

	function M.edit(on: boolean)
		editing:set(on)
		refused:set(false)
		if on then
			hand_for = nil
			auto_image = ""
			for _, kind in KINDS do
				chosen[kind]:set("")
			end
			last_model = ""
			M.scan()
		end
	end

	-- Unknown and remote setups also have no local server to control.
	function M.configured(): boolean
		local now = report:get()
		return type(now) == "table" and now["local"] == true and now.needed == false
	end

	function M.needed(): boolean
		local now = report:get()
		return type(now) == "table" and now.needed == true
	end

	function M.known(): boolean
		return type(report:get()) == "table"
	end

	function M.showing(): boolean
		return M.needed() or editing:get() == true
	end

	function M.editing(): boolean
		return editing:get() == true
	end

	function M.message(): string
		local now = report:get()
		return if type(now) == "table" then text(now.message) else ""
	end

	function M.file(kind: Kind): (string, boolean)
		local now = report:get()
		local f = if type(now) == "table" and type(now.files) == "table" then now.files[kind] else nil
		if type(f) ~= "table" then
			return "", false
		end
		return text(f.path), f.found == true
	end

	function M.chosen(kind: Kind): any
		return chosen[kind]
	end

	function M.scanning(): boolean
		return scanning:get() == true
	end

	function M.picking(): string
		return picking:get()
	end

	function M.saving(): boolean
		return saving:get() == true
	end

	function M.ready_to_save(): boolean
		return chosen.server:get() ~= "" and chosen.model:get() ~= ""
	end

	function M.trouble(): Said?
		local now = trouble:get()
		return if type(now) == "table" then now else nil
	end

	function M.refused(): Said?
		local now = refused:get()
		return if type(now) == "table" then now else nil
	end

	function M.saved(): any
		local now = saved:get()
		return if type(now) == "table" then now else nil
	end

	function M.dismiss_saved()
		saved:set(false)
	end

	-- How many files of a kind were found, for the row's description.
	function M.count(kind: Kind): number?
		local list = found:get()
		if type(list) ~= "table" then
			return nil
		end
		local key = if kind == "server" then "servers" elseif kind == "model" then "models" else "mmproj"
		return if type(list[key]) == "table" then #list[key] else 0
	end

	function M.complete(): boolean
		local list = found:get()
		return type(list) ~= "table" or list.complete ~= false
	end

	-- The choices for a kind: what was found, the configured file and the current
	-- choice (so it always shows), and "None" for the image file.
	function M.options(kind: Kind): { Option }
		local out: { Option } = {}
		local seen: { [string]: boolean } = {}
		local function add(value: string, label: string, description: string?)
			local key = string.lower(value)
			if value ~= "" and not seen[key] then
				seen[key] = true
				table.insert(out, { value = value, label = label, description = description })
			end
		end
		if kind == "mmproj" then
			table.insert(out, { value = "", label = "None (no pictures)" })
		end
		local list = found:get()
		list = if type(list) == "table" then list else {}
		if kind == "server" and type(list.servers) == "table" then
			for _, s in list.servers do
				add(text(s.path), text(s.path))
			end
		elseif kind == "model" and type(list.models) == "table" then
			for _, m in list.models do
				local parts: { string } = {}
				local about = size(m.size_mb)
				if about then
					table.insert(parts, about)
				end
				if type(m.parts) == "number" and m.parts > 1 then
					if m.complete == true then
						table.insert(parts, `{m.parts} parts`)
					else
						table.insert(parts, `{m.parts_found} of {m.parts} parts: the rest are missing`)
					end
				end
				table.insert(parts, folder(text(m.path)))
				add(text(m.path), text(m.name), table.concat(parts, " · "))
			end
		elseif kind == "mmproj" and type(list.mmproj) == "table" then
			for _, i in list.mmproj do
				local about = size(i.size_mb)
				add(text(i.path), file_name(text(i.path)), if about then `{about} · {folder(text(i.path))}` else folder(text(i.path)))
			end
		end
		local configured, exists = M.file(kind)
		if exists then
			add(configured, file_name(configured), folder(configured))
		end
		local now = chosen[kind]:get()
		add(now, file_name(now), folder(now))
		return out
	end

	return M
end
