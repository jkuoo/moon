-- Settings for the bundled account-switch plugin. Use the same local account
-- snapshot as the model picker. Only opaque slot IDs enter plugin preferences.
local ds = require("@ds")
local agents = require("@account/agents")
local search = require("@app/screens/settings/search")
local M = {}
local plugin = "account-switch"

local function read(raw)
	if not raw or raw == "" then return {} end
	local ok, value = pcall(ui.json.decode, raw)
	if ok and type(value) == "table" then return value end
	return nil
end

local function label(a, i, hidden)
	local text = if a.email and a.email ~= "" then a.email else "Saved account"
	if hidden and string.find(text, "@", 1, true) then text = "Account " .. i end
	if a.plan and a.plan ~= "" then text ..= " · " .. a.plan end
	if a.group then text ..= " · " .. a.group end
	return text
end

local function labels(accounts, hidden)
	local counts, out = {}, {}
	for i, a in accounts do
		local name = label(a, i, hidden)
		counts[name] = (counts[name] or 0) + 1
		out[a.id] = name
	end
	for i, a in accounts do
		if counts[out[a.id]] > 1 then out[a.id] ..= " (" .. i .. ")" end
	end
	return out
end

function M.options(accounts, names, source, saved)
	local out = {
		{value = "auto", label = "Automatic", description = "Prefer the most remaining quota"},
		{value = "stay", label = "Stay on this account", description = "Stop switching here"},
	}
	local found = saved == nil or saved == "stay"
	for _, a in accounts do
		if a.provider == source.provider and a.id ~= source.id and a.can_switch then
			if a.id == saved then found = true end
			table.insert(out, {value = a.id, label = names[a.id]})
		end
	end
	if not found then
		table.insert(out, {value = saved, label = "Backup unavailable", disabled = true})
	end
	return out
end

local Backup = ui.component(function(props)
	local source, id = props.source, props.id
	local key = "next-" .. id
	local function routes()
		local entry = props.settings.of(plugin)
		return read(entry and entry.values[key])
	end
	local function current()
		local all = routes()
		if not all then return "stay" end
		return all[source.id] or "auto"
	end
	local target = ui.use_state(current())
	ui.effect(function()
		local value = current()
		if value ~= target:peek() then target:set(value) end
	end)
	local function change(value)
		local all = routes()
		if not all then target:set("stay") return end
		all[source.id] = if value == "auto" then nil else value
		local encoded = if next(all) == nil then "" else ui.json.encode(all)
		-- The plugin host truncates text settings at 2,000 characters.
		if #encoded > 2000 then
			target:set(current())
			props.error:set("Too many saved choices. Set another account to Automatic first.")
			return
		end
		props.error:set("")
		props.settings.set(plugin, key, encoded)
	end
	return ds.Settings.Row {
		label = props.names[source.id], truncate = true,
		description = if source.active then "In use · Next account" else "Next account",
		control = ds.Select {
			name = "Next account", value = target, w = 198,
			options = function() return M.options(props.accounts, props.names, source, current()) end,
			on_change = change,
		},
	}
end)

local Provider = ui.component(function(props)
	local settings, id = props.settings, props.setting.id
	local key = "next-" .. id
	local function saved()
		local e = settings.of(plugin)
		return e and e.values[id] == true
	end
	local on = ui.use_state(saved())
	local edit = ui.use_state(false)
	local errorText = ui.use_state("")
	ui.effect(function()
		local value = saved()
		if value ~= on:peek() then on:set(value) end
	end)
	local function accounts()
		return (agents.on_device:get()[""] or {})[id] or {}
	end
	local function shape()
		if not on:get() and not edit:get() then return "" end
		local e = settings.of(plugin)
		local valid = read(e and e.values[key]) ~= nil
		-- Quota refreshes shouldn't close a dropdown mid-selection.
		local options = {}
		for i, a in accounts() do
			table.insert(options, {id = a.id, label = label(a, i, props.hidden()), active = a.active,
				provider = a.provider, switchable = a.can_switch})
		end
		return ui.json.encode({accounts = options, valid = valid})
	end
	return search.anchor(id, ui.column {
		w_full = true, gap = "$space.1",
		ds.Settings.Group {
			ds.Settings.Row {
				label = props.setting.label,
				control = ui.row {
					items = "center", gap = "$space.3",
					ui.show(function() return not on:get() and #accounts() > 1 end,
						ds.Button {function() return if edit:get() then "Done" else "Choose backups" end,
							size = "sm", tone = "secondary", on_click = function() edit:toggle() end}),
					ds.Switch {value = on, label = props.setting.label,
						on_change = function(value)
							edit:set(false)
							settings.set(plugin, id, value)
						end},
				},
			},
		},
		ui.presence(shape, function(token)
			if token == "" then return ui.div {} end
			local entry = settings.of(plugin)
			if not read(entry and entry.values[key]) then
				return ds.Settings.Group {ds.Settings.Row {
					label = "Saved choices could not be read", description = "Switching is paused.",
					control = ds.Button { "Reset choices", on_click = function() settings.set(plugin, key, "") end },
				}}
			end
			local list = accounts()
			local names = labels(list, props.hidden())
			local rows = {}
			for _, a in list do
				if a.active or a.can_switch then
					table.insert(rows, Backup {
						id = id, source = a, accounts = list, names = names, settings = settings, error = errorText,
					})
				end
			end
			if #rows < 2 then
				table.insert(rows, ds.Settings.Row {label = "Add another login in Providers to switch accounts."})
			end
			return search.anchor(key, ds.Settings.Group(rows))
		end, {w_full = true}),
		ui.show(function() return errorText:get() ~= "" end, ui.text {errorText, wrap = true}),
	})
end)

function M.view(settings)
	ui.on_mount(function() agents.watch_device("") end)
	local reveal = ui.use_state(false)
	local function hidden() return ds.PrivateText.hidden:get() and not reveal:get() end
	local rows = {}
	local entry = settings.of(plugin)
	if entry then
		for _, s in entry.settings do
			if s.kind == "switch" then table.insert(rows, Provider {settings = settings, setting = s, hidden = hidden}) end
		end
	end
	return ds.Settings.Page {
		title = "Account switching",
		trail = ui.show(function() return ds.PrivateText.hidden:get() end,
			ds.Button {function() return if reveal:get() then "Hide emails" else "Show emails" end,
				size = "sm", tone = "secondary", on_click = function() reveal:toggle() end}),
		description = "Choose what happens when each login reaches its limit. Automatic prefers the most remaining quota. A named backup is the only account Moon will try.",
		ds.Settings.Section {
			title = "Switch at the usage limit",
			description = "Moon waits for running chats to finish before changing this device’s default. Retry interrupted messages yourself.",
			ui.column {w_full = true, gap = "$space.2", table.unpack(rows)},
		},
	}
end
return M
