local ds = require("@ds")
local search = require("@app/screens/settings/search")
local M = { ID = "instructions", TITLE = "AI Instructions" }
search.index(M.ID, M.TITLE, "system prompt preferences rules global provider model project folder", {})

local scopes = {
	{value = "global", label = "Global"},
	{value = "provider", label = "Provider"},
	{value = "project", label = "Project"},
}

local names = { ["acp.own.local-model"] = "Local model", ["claude-code"] = "Claude Code" }

-- Match the engine's UTF-16 limit even for emoji and supplementary characters.
local function units(text: string): number
	local n = 0
	for _, code in utf8.codes(text) do
		n += if code > 0xffff then 2 else 1
	end
	return n
end

-- Keep saved targets in the menu even if a provider or folder is no longer available.
local function choices(data: any, providers: boolean, extra: string): {any}
	local labels = {}
	if providers then
		for _, agent in data.agents or {} do labels[agent.id] = names[agent.id] or agent.name end
	else
		for _, path in data.folders or {} do labels[path] = path end
		if extra ~= "" then labels[extra] = extra end
	end
	local saved = if providers then data.providers else data.projects
	for key in saved or {} do labels[key] = labels[key] or names[key] or key end
	local list = {}
	for key, name in labels do
		table.insert(list, {value = key, label = name .. (if saved and saved[key] then "  ·  Custom" else "")})
	end
	table.sort(list, function(a, b) return string.lower(a.label) < string.lower(b.label) end)
	return list
end

function M.view(): Node
	local data = ui.use_state(nil :: any)
	local scope = ui.use_state("global")
	local provider = ui.use_state("")
	local project = ui.use_state("")
	local agents = ui.use_state({} :: {any})
	local folders = ui.use_state({} :: {any})
	local body = ui.use_state("")
	local original = ui.use_state("")
	local busy = ui.use_state(false)
	local notice = ui.use_state("")

	local function key(): string
		if scope:get() == "provider" then return provider:get() end
		if scope:get() == "project" then return project:get() end
		return ""
	end
	local function dirty(): boolean return original:get() ~= body:get() end
	local function locked(): boolean return busy:get() or dirty() end
	local function selected(): boolean return scope:get() == "global" or key() ~= "" end
	local function reset()
		local d = data:peek()
		local text = ""
		if d then
			if scope:peek() == "global" then text = d.global or ""
			elseif scope:peek() == "provider" then text = (d.providers or {})[provider:peek()] or ""
			else text = (d.projects or {})[project:peek()] or "" end
		end
		original:set(text)
		body:set(text)
		notice:set("")
	end
	local function fail(err: any)
		busy:set(false)
		notice:set(if type(err) == "table" then err.message or "Could not access instructions." else tostring(err))
	end
	local function request(op: string)
		if busy:peek() then return end
		local submitted = body:peek()
		local target = key()
		busy:set(true)
		notice:set("")
		ui.call("sessions.instructions", {
			op = op, scope = scope:peek(), key = target, text = submitted,
		}):after(function(result: any)
			if not result then fail("Could not open instructions.") return end
			data:set(result)
			local a = choices(result, true, "")
			local f = choices(result, false, project:peek())
			agents:set(a)
			folders:set(f)
			if provider:peek() == "" and a[1] then provider:set(a[1].value) end
			if project:peek() == "" and f[1] then project:set(f[1].value) end
			local latest = body:peek()
			reset()
			if op == "save" then
				if latest ~= submitted then body:set(latest) end
				notice:set("Saved. Applies on the next turn.")
			end
			busy:set(false)
		end, fail)
	end
	ui.on_mount(function() request("load") end)
	local function browse()
		busy:set(true)
		ui.call("sessions.instruction_folder", {}):after(function(path: any)
			busy:set(false)
			if type(path) ~= "string" or path == "" then return end
			folders:set(choices(data:peek(), false, path))
			project:set(path)
			reset()
		end, fail)
	end
	return ds.Settings.Page {
		title = M.TITLE,
		description = "Set how the AI works in Moon. Project instructions take priority over provider instructions, then global instructions.",
		ds.Settings.Section {
			title = "Apply to",
			ui.column {
				w_full = true, gap = "$space.3",
				ds.Select { value = scope, name = "Instruction scope", options = scopes, w_full = true,
					disabled = locked, on_change = reset },
				ui.show(function() return scope:get() == "provider" end, ds.Select {
					value = provider, name = "Provider", w_full = true, placeholder = "Choose a provider",
					options = function() return agents:get() end, disabled = locked, on_change = reset,
				}),
				ui.show(function() return scope:get() == "project" end, ui.column {
					w_full = true, gap = "$space.2",
					ds.Select { value = project, name = "Project folder", w_full = true,
						placeholder = "Choose a project folder", options = function() return folders:get() end,
						disabled = locked, on_change = reset },
					ds.Button { "Browse for folder…", tone = "secondary", size = "sm",
						disabled = function() return locked() or not data:get() end, on_click = browse },
				}),
				ui.text { function()
					if scope:get() == "project" then return "Includes subfolders. The closest folder with saved instructions wins." end
					if scope:get() == "provider" then return "Applies to all models and accounts for this provider." end
					return "Applies to every provider, including local models."
				end, text_size = "$font.size.sm", wrap = true, w_full = true, color = "$text.secondary" },
			},
		},
		ui.show(function() return data:get() ~= nil and selected() end, ds.Settings.Section {
			title = "Instructions",
			ds.TextArea {
				value = body, name = "Instructions", w_full = true, rows = 6, max_rows = 14,
				placeholder = "For example, run the relevant tests after editing code and summarize the results.",
			},
			ui.text { "Saved on this device and sent to matching providers. Leave blank and save to clear. Keep secrets out of instructions.",
				w_full = true, wrap = true, text_size = "$font.size.sm", color = "$text.secondary" },
			ui.row {
				w_full = true, gap = "$space.2", items = "center",
				ds.Button { "Save instructions", disabled = function() return busy:get() or not dirty() or units(body:get()) > 4000 end,
					on_click = function() request("save") end },
				ds.Button { "Revert", tone = "secondary", disabled = function() return busy:get() or not dirty() end, on_click = reset },
				ui.text { function() return tostring(units(body:get())) .. " / 4000" end,
					text_size = "$font.size.sm", color = "$text.tertiary" },
			},
		}),
		ui.text { function()
			if busy:get() then return "Working…" end
			if units(body:get()) > 4000 then return "Shorten the instructions to save them." end
			if dirty() and (notice:get() == "" or notice:get() == "Saved. Applies on the next turn.") then return "Save or revert before switching scope." end
			return notice:get()
		end, w_full = true, wrap = true, color = "$text.secondary", text_size = "$font.size.sm" },
		ui.show(function() return not data:get() and not busy:get() end,
			ds.Button { "Try again", tone = "secondary", on_click = function() request("load") end }),
	}
end
return M
