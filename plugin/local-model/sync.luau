--!strict

local CONFIG_TIMEOUT = 20
local RETRIES = 3
local MAX_SHOWN = 100

-- `default` is the manifest's default: a setting still at it was never changed here.
type Setting = { id: string, key: string, kind: "text" | "number" | "switch", secret: boolean?, default: any }
type Status = { badge: string?, tone: string?, text: string? }

local SETTINGS: { Setting } = {
	{ id = "compact_at_percent", key = "agent.compact_at_percent", kind = "number", default = 75 },
	{ id = "max_tool_rounds", key = "agent.max_tool_rounds", kind = "number", default = 0 },
	{ id = "name", key = "provider.name", kind = "text", default = "local" },
	{ id = "base_url", key = "provider.base_url", kind = "text", default = "http://127.0.0.1:8080/v1" },
	{ id = "api_key", key = "provider.api_key", kind = "text", secret = true, default = "none" },
	{ id = "model", key = "provider.model", kind = "text", default = "" },
	{ id = "context_window", key = "provider.context_window", kind = "number", default = 65536 },
	{ id = "max_output_tokens", key = "provider.max_output_tokens", kind = "number", default = 16384 },
	{ id = "autostart", key = "server.autostart", kind = "switch", default = true },
}

local EMPTY: Status = { badge = "Empty", tone = "warning", text = "Nothing to hand to llamactl, so it keeps the value it had." }
local NOT_A_URL: Status = {
	badge = "Not saved",
	tone = "danger",
	text = "A Base URL starts with http:// or https://, like http://127.0.0.1:8080/v1. The config file keeps the address it had.",
}
local OVER: Status = {
	badge = "Too high",
	tone = "warning",
	text = "This is more than the context window, the most the model can hold at once. Lower it, or raise the context window.",
}

local function trimmed(value: string): string
	local text = string.gsub(value, "^%s+", "")
	text = string.gsub(text, "%s+$", "")
	return text
end

local function worded(setting: Setting, value: any): string?
	if setting.kind == "switch" then
		return if value == true then "true" else "false"
	elseif setting.kind == "number" then
		if type(value) ~= "number" or value ~= value then
			return nil
		end
		return string.format("%d", math.floor(value + 0.5))
	end
	if type(value) ~= "string" then
		return nil
	end
	local text = trimmed(value)
	return if text ~= "" then text else nil
end

local function reworded(setting: Setting, held: string): string
	if setting.kind == "switch" then
		return string.lower(trimmed(held))
	elseif setting.kind == "number" then
		return worded(setting, tonumber(held)) or trimmed(held)
	end
	return trimmed(held)
end

local function refused(setting: Setting, said: string): Status?
	if setting.id == "base_url" and string.match(said, "^[Hh][Tt][Tt][Pp][Ss]?://[^%s/]") == nil then
		return NOT_A_URL
	end
	return nil
end

local function brief(text: string): string
	if #text <= MAX_SHOWN then
		return text
	end
	local at = MAX_SHOWN
	while at > 0 do
		local following = string.byte(text, at + 1)
		if following == nil or following < 0x80 or following >= 0xC0 then
			break
		end
		at -= 1
	end
	return string.sub(text, 1, at) .. "…"
end

local function differs(setting: Setting, held: string, untouched: boolean): Status
	local has: string
	if setting.secret then
		has = "a different key"
	elseif setting.kind == "switch" then
		has = if held == "true" then "this turned on" else "this turned off"
	elseif held == "" then
		has = "nothing here"
	else
		has = brief(held)
	end
	if untouched and not setting.secret then
		-- Never changed here, so the config file's value (often chosen by setup on the
		-- Local model page) is simply the one in use.
		return { badge = "In use", tone = "neutral", text = `In use: {has}, from the config file. The Local model page sets it. Change this setting to replace it.` }
	end
	return { badge = "Differs", tone = "warning", text = `The config file has {has}. Change this setting to replace it.` }
end

return function(zeron: any, llamactl: any)
	local M = {}

	local boxes: { [string]: any } = {}
	local by_id: { [string]: Setting } = {}
	for _, setting in SETTINGS do
		boxes[setting.id] = zeron.setting(setting.id)
		by_id[setting.id] = setting
	end

	local seen: { [string]: any } = {}
	local latest: { [string]: number } = {}
	local unreached: { [string]: number } = {}
	local comparing: { [string]: boolean } = {}
	local showing: { [string]: string } = {}

	local function show(setting: Setting, what: string?, status: Status?)
		showing[setting.id] = what :: any
		zeron.set_status(setting.id, status)
	end

	local function over(): boolean
		local window, most = boxes.context_window:peek(), boxes.max_output_tokens:peek()
		return type(window) == "number" and type(most) == "number" and most > window
	end

	local function settled(setting: Setting)
		if setting.id == "max_output_tokens" and over() then
			show(setting, "over", OVER)
		else
			show(setting, nil, nil)
		end
	end

	local function failed(setting: Setting, answer: any, why: string, badge: string, tone: string)
		if answer.missing then
			unreached[setting.id] = unreached[setting.id] or 0
		else
			unreached[setting.id] = nil
		end
		show(setting, "failed", { badge = badge, tone = tone, text = why })
	end

	local function begin(setting: Setting, value: any, to_compare: boolean): (number, string?)
		local turn = (latest[setting.id] or 0) + 1
		latest[setting.id] = turn
		comparing[setting.id] = to_compare
		local said = worded(setting, value)
		if said == nil then
			show(setting, "empty", EMPTY)
			return turn, nil
		end
		local no = refused(setting, said)
		if no then
			show(setting, "refused", no)
			return turn, nil
		end
		return turn, said
	end

	local function push(setting: Setting, value: any)
		local turn, said = begin(setting, value, false)
		if said == nil then
			return
		end
		show(setting, "saving", { badge = "Saving…", tone = "neutral" })
		llamactl.write({ "config", "set", setting.key, said }, CONFIG_TIMEOUT, function(answer: any)
			if latest[setting.id] ~= turn then
				return
			end
			local why = llamactl.problem(answer)
			if why == nil and answer.json.ok ~= true then
				why = llamactl.message(answer) or "llamactl didn't take it, and didn't say why."
			end
			if why then
				failed(setting, answer, why, "Not saved", "danger")
			else
				unreached[setting.id] = nil
				settled(setting)
			end
		end)
	end

	local function compare(setting: Setting, value: any)
		local turn, said = begin(setting, value, true)
		if said == nil then
			return
		end
		llamactl.write({ "config", "get", setting.key }, CONFIG_TIMEOUT, function(answer: any)
			if latest[setting.id] ~= turn then
				return
			end
			local why = llamactl.problem(answer)
			if why == nil and answer.json.ok ~= true then
				why = llamactl.message(answer) or "llamactl couldn't read it, and didn't say why."
			elseif why == nil and type(answer.json.value) ~= "string" then
				why = "llamactl config get printed JSON with no \"value\" in it."
			end
			if why then
				failed(setting, answer, why, "Not checked", "warning")
				return
			end
			unreached[setting.id] = nil
			local held = reworded(setting, answer.json.value)
			if held == said then
				settled(setting)
			else
				show(setting, "differs", differs(setting, held, said == worded(setting, setting.default)))
			end
		end)
	end

	ui.effect(function()
		for _, setting in SETTINGS do
			local value = boxes[setting.id]:get()
			local was = seen[setting.id]
			if value ~= nil and value ~= was then
				seen[setting.id] = value
				unreached[setting.id] = nil
				if was ~= nil then
					push(setting, value)
				else
					compare(setting, value)
				end
			end
		end
		local most = by_id.max_output_tokens
		local what = showing[most.id]
		if (what == nil and over()) or (what == "over" and not over()) then
			settled(most)
		end
	end)

	-- After setup has written the config file: compare every setting again.
	function M.recheck()
		for _, setting in SETTINGS do
			local value = seen[setting.id]
			if value ~= nil then
				unreached[setting.id] = nil
				compare(setting, value)
			end
		end
	end

	function M.retry()
		for _, setting in SETTINGS do
			local tried = unreached[setting.id]
			if tried ~= nil and tried < RETRIES then
				unreached[setting.id] = tried + 1
				if comparing[setting.id] then
					compare(setting, seen[setting.id])
				else
					push(setting, seen[setting.id])
				end
			end
		end
	end

	return M
end
