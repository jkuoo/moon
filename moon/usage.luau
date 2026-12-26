-- Counts come from provider usage reports, independently of the chat list.
local ds = require("@ds")
local search = require("@app/screens/settings/search")
local M = { ID = "usage", TITLE = "Usage" }
search.index(M.ID, M.TITLE, "tokens input output models providers", {})

local number = ds.context_usage.grouped
local names = { ["claude-code"] = "Claude Code", codex = "Codex", devin = "Devin",
	["acp.own.local-model"] = "Local model", opencode = "OpenCode", pi = "Pi", cursor = "Cursor" }

local function split(row: any): string
	return number(row.input) .. " input   ·   " .. number(row.output) .. " output"
end

function M.breakdown(models: {any}, group: string): {any}
	local rows, providers = {}, {}
	for _, m in models do
		local provider = names[m.provider] or m.provider
		if group == "model" then
			local model = if m.model == "" then "Default model" else m.model
			table.insert(rows, { label = provider .. "  /  " .. model, input = m.input, output = m.output })
		else
			if not providers[m.provider] then
				providers[m.provider] = { label = provider, input = 0, output = 0 }
				table.insert(rows, providers[m.provider])
			end
			local row = providers[m.provider]
			row.input += m.input
			row.output += m.output
		end
	end
	table.sort(rows, function(a: any, b: any)
		local x, y = a.input + a.output, b.input + b.output
		return if x == y then a.label < b.label else x > y
	end)
	return rows
end

function M.view(): Node
	local data = ui.use_state(nil :: any)
	local failed = ui.use_state(false)
	local group = ui.use_state("model")
	local busy = false
	local function load()
		if busy then return end
		busy = true
		ui.call("sessions.usage", {}):after(function(report: any)
			busy = false
			failed:set(false)
			data:set(report)
		end, function()
			busy = false
			failed:set(true)
		end)
	end
	ui.on_mount(load)
	ui.every(10000, function()
		load()
		return true
	end)
	local rows = ui.computed(function(): {any}
		local report = data:get()
		return M.breakdown(if report then report.models or {} else {}, group:get())
	end)
	return ds.Settings.Page {
		title = M.TITLE,
		description = "Tokens reported by your providers for Moon chats on this device. Tracking starts with this version. Imports and earlier replies are excluded.",
		ds.Settings.Section {
			title = "All providers",
			ds.Settings.Group {
				ds.Settings.Row {
					label = function()
						local u = data:get()
						if u then return number(u.input + u.output) .. " tokens" end
						return if failed:get() then "Usage unavailable" else "Loading usage…"
					end,
					description = function()
						if failed:get() then return "Couldn’t refresh token counts. Try again." end
						local u = data:get()
						return if u then split(u) else ""
					end,
					control = ds.Button { "Refresh", size = "sm", tone = "secondary", on_click = load },
				},
			},
		},
		ds.Settings.Section {
			title = "Breakdown",
			trail = ds.Select {
				value = group, name = "Group usage", size = "sm", w = 146,
				options = { {value = "model", label = "By model"}, {value = "provider", label = "By provider"} },
			},
			ds.Settings.Group {
				ui.column {
					w_full = true,
					ui.show(function() return #rows:get() == 0 end, ds.Settings.Row {
						label = function()
							if failed:get() then return "No data available" end
							return if data:get() then "No token reports yet" else "Waiting for counts…"
						end,
						description = "A provider appears here after it reports input or output tokens.",
					}),
					ui.each(rows, function(_row: any, index: number, row: State<any>)
						return ui.column {
							w_full = true,
							if index > 1 then ds.Settings.Rule() else nil,
							ds.Settings.Row {
								label = function() return row:get().label end,
								truncate = true,
								description = function() return split(row:get()) end,
								control = ui.text {
									function()
										local r = row:get()
										return number(r.input + r.output)
									end,
									tabular = true, color = "$text.primary", weight = "$font.weight.medium",
									text_size = "$font.size.md",
								},
							},
						}
					end, { w_full = true, direction = "column" }),
				},
			},
			ui.text { "Input can include cached tokens. Some providers report only part of their usage.",
				w_full = true, wrap = true, color = "$text.tertiary", text_size = "$font.size.sm" },
		},
	}
end
return M
