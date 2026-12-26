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
		if group == "account" or group == "project" then
            local label = if group == "project" then m.project else provider .. "  " .. (m.account or "Unreported")
            label = label or "Earlier"
            if not providers[label] then
                providers[label] = {label = label, input = 0, output = 0}
                table.insert(rows, providers[label])
            end
            providers[label].input += m.input
            providers[label].output += m.output
        elseif group == "model" then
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

local budget = ui.persist("moon_usage_limit", "0")
local in_rate = ui.persist("moon_usage_input_rate", "0")
local out_rate = ui.persist("moon_usage_output_rate", "0")
local rates = { {value="0", label="Off"} }
for _, rate in {0.25, 0.5, 1, 2, 3, 5, 10, 15, 20, 25, 30, 60, 75, 100} do
    table.insert(rates, {value=tostring(rate), label="$" .. tostring(rate)})
end

local function performance(u: any): string
    if not u then return "" end
    local speed = if u.tps then string.format("%.1f tok/s", u.tps) else "Speed unavailable"
    local first = if u.firstMs then string.format("%.2f s to first text", u.firstMs/1000) else "First text unavailable"
    return speed .. "    ·    " .. first
end

function M.view(): Node
	local data = ui.use_state(nil :: any)
	local failed = ui.use_state(false)
	local group = ui.use_state("model")
	local period = ui.use_state("0")
    local now = ui.use_state(os.time())
    local seq = 0
    local function load()
        seq += 1
        local request = seq
        local days = period:peek()
        ui.call("sessions.usage", {days = days}):after(function(report: any)
            if seq ~= request then return end
            failed:set(false)
            data:set(report)
            now:set(os.time())
        end, function()
            if seq ~= request then return end
            failed:set(true)
            data:set(nil)
        end)
    end
    ui.on_mount(load)
    ui.every(30000, function()
        now:set(os.time())
        return true
    end)
    local rows = ui.computed(function(): {any}
		local report = data:get()
		local kind = group:get()
        local detail = kind == "account" or kind == "project"
        return M.breakdown(if report then (if detail then report.groups else report.models) or {} else {}, kind)
	end)
	return ds.Settings.Page {
		title = M.TITLE,
		description = "Local token reports. Earlier totals appear only in Lifetime. Dates use local time. Account tags and project names stay on this device.",
		ds.Settings.Section {
			title = "All providers",
            trail = ds.Select { value = period, name = "Time range", size = "sm", w = 146,
                options = { {value="1",label="Today"},{value="7",label="Last 7 days"},{value="30",label="Last 30 days"},{value="0",label="Lifetime"} },
                on_change = function(v: string) period:set(v) data:set(nil) load() end,
            },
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
			title = "Performance and limits",
            ds.Settings.Group {
                ds.Settings.Row {
                    label = function() return performance(data:get()) end,
                    description = "Reported output over elapsed reply time, including tool waits. First text is measured from the start of the reply segment.",
                },
                ds.Settings.Row {
                    label = function()
                        local u = data:get()
                        local n = tonumber(budget:get()) or 0
                        if u and n > 0 and u.input + u.output >= n then return "Token warning · selected period exceeds " .. number(n) end
                        return "Warn in Usage for this period"
                    end,
                    control = ds.Select {value = budget, name="Token warning", w=120,
                        options={{value="0",label="Off"},{value="10000",label="10K"},{value="100000",label="100K"},{value="1000000",label="1M"},{value="10000000",label="10M"}}},
                },
                ds.Settings.Row {
                    label = function()
                        local u = data:get()
                        local i,o = tonumber(in_rate:get()) or 0, tonumber(out_rate:get()) or 0
                        if not u or (i == 0 and o == 0) then return "Cost estimate off" end
                        return string.format("Estimated cost  $%.2f", (u.input*i + u.output*o)/1000000)
                    end,
                    description = "Set blended USD rates per million tokens across models. Off counts as zero. No billing data or cache discounts.",
                },
                ds.Settings.Row {label="Input rate", control=ds.Select {value=in_rate, name="Input rate",w=120,options=rates}},
                ds.Settings.Row {label="Output rate", control=ds.Select {value=out_rate, name="Output rate",w=120,options=rates}},
                ds.Settings.Row {
                    label = "Active account limits",
                    description = function()
                        local list = {}
                        local u = data:get()
                        for _, w in (u and u.limits) or {} do
                            local left = if w.reset then math.ceil((w.reset-now:get())/60) else nil
                            local suffix = if not left then "" elseif left <= 0 then " · refresh to check reset" else string.format(" · resets in %dh %02dm", math.floor(left/60), left%60)
                            table.insert(list, (names[w.name] or w.name) .. " " .. (w.label or "") .. " · " .. tostring(w.left) .. "% left" .. suffix)
                        end
                        return if #list == 0 then "No limits reported" else table.concat(list, "\n")
                    end,
                },
            },
        },
        ds.Settings.Section {
            title = "Breakdown",
			trail = ds.Select {
				value = group, name = "Group usage", size = "sm", w = 146,
				options = { {value = "model", label = "By model"}, {value = "provider", label = "By provider"}, {value="account",label="By account"}, {value="project",label="By project"} },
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
