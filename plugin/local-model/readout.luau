--!strict

local Badge = require("@ds/badge")
local Button = require("@ds/button")
local IconButton = require("@ds/icon_button").IconButton
local Tooltip = require("@ds/tooltip")
local progress = require("@ds/progress")
local format = require("./format")
local readings = require("./reading")

local STALE_OPACITY = 0.5
local CPU_W, MEMORY_W = 44, 56

local function words(value: any, color: string, more: { [string]: any }?): Node
	local props: { [any]: any } = {
		value,
		literal = true,
		text_size = "$font.size.xs",
		line_height = "$font.line.xs",
		color = color,
	}
	for key, given in more or {} do
		props[key] = given
	end
	return ui.text(props)
end

local function line(said: any, color: string?): Node
	return ui.row {
		w_full = true,
		items = "center",
		words(said, color or "$text.secondary", { grow = 1, min_w = 0, truncate = true, tabular = true }),
	}
end

local function pair(name: string, said: () -> string): Node
	return ui.row {
		w_full = true,
		gap = "$space.2",
		items = "center",
		words(name, "$text.secondary", { shrink = 0 }),
		words(said, "$text.primary", { grow = 1, min_w = 0, truncate = true, tabular = true, align = "right" }),
	}
end

local function meter(name: string, said: () -> string, share: () -> number): Node
	return ui.column {
		w_full = true,
		gap = "$space.1",
		pair(name, said),
		progress.ProgressBar {
			value = function(): number?
				return share()
			end,
			tone = function(): any
				return readings.tone(share())
			end,
			size = "thin",
			w_full = true,
			label = name,
		},
	}
end

local function rule(): Node
	return ui.div { w_full = true, h = 1, shrink = 0, bg = "$border.subtle" }
end

local function joined(parts: { string }, otherwise: string): string
	return if #parts > 0 then table.concat(parts, " · ") else otherwise
end

return function(zeron: any, server: any, stats: any, studio: any)
	local M = {}
	M.words = words

	local model_set = zeron.setting("model")

	local function reading(): readings.Reading?
		return stats.reading()
	end

	local function trouble(): any
		local now = stats.trouble()
		if now and (now.kind ~= "failed" or reading() == nil) then
			return now
		end
		return nil
	end

	local function faded(): number
		return if stats.stale() then STALE_OPACITY else 1
	end

	local function action(verb: string, label: string): Node
		return ui.div {
			grow = 1,
			min_w = 0,
			Button {
				function(): string
					if server.acting() == verb then return server.ACTING[verb] end
					if verb == "start" and server.phase() == "stopped" then return "Load model" end
					if verb == "stop" and server.phase() == "running" then return "Unload" end
					return label
				end,
				tone = "secondary",
				size = "xs",
				w_full = true,
				disabled = function(): boolean
					return server.acting() ~= "" or not server.may(verb)
				end,
				on_click = function()
					server.act(verb)
				end,
			},
		}
	end

	local function jump(tab: string, label: string): Node
		return ui.div {
			grow = 1, min_w = 0,
			Button {
				label, size = "xs", tone = "ghost", w_full = true,
				on_click = function() studio.open(tab) end,
			},
		}
	end

	local function standing(): Node
		return ui.column {
			w_full = true,
			gap = "$space.2",
			ui.row {
				w_full = true,
				gap = "$space.2",
				items = "center",
				words(function(): string
					local model = server.text("model") or server.text("configured_model") or model_set:get()
					local engine = studio.engine_name(server.text("engine") or studio.profile:get().active_engine)
					return if type(model) == "string" and model ~= "" then engine .. " · " .. model else engine
				end, "$text.primary", { grow = 1, min_w = 0, truncate = true }),
				words(function(): string
					local seconds = server.number("uptime_secs")
					return if seconds then "up " .. format.uptime(seconds) else ""
				end, "$text.secondary", { shrink = 0, tabular = true }),
			},
			ui.row {
				w_full = true,
				gap = "$space.1",
				items = "center",
				action("start", "Start"),
				action("stop", "Stop"),
				action("restart", "Restart"),
			},
			ui.row {
				w_full=true, gap="$space.1", items="center",
				jump("models", "Switch model"), jump("settings", "Settings"), jump("logs", "Log"),
			},
			ui.show(function() return server.phase() == "loading" end,
				progress.ProgressBar {
					w_full=true, label="Model loading progress",
					value=function(): number?
						local r = reading()
						local n = server.number("loading_percent") or (if r then r.loading_percent else nil)
						return if n then math.clamp(n / 100,0,1) else nil
					end,
				}),
			ui.show(
				function(): boolean
					local phase = server.phase()
					return server.unset() and phase ~= "running" and phase ~= "loading"
				end,
				words(
					"Open Local model to choose an engine and model.",
					"$text.secondary",
					{ wrap = true }
				)
			),
		}
	end

	local function refused(): Node
		return ui.show(
			function(): boolean
				local now = server.notice()
				return now ~= nil and now.tone == "danger"
			end,
			ui.row {
				w_full = true,
				gap = "$space.1",
				items = "start",
				role = "alert",
				words(function(): string
					local now = server.notice()
					if now == nil then
						return ""
					end
					local body = if now.log then "The server log on the Local model page says why." else now.body
					return if body ~= "" then `{now.title}: {body}` else now.title
				end, "$danger", { grow = 1, min_w = 0, wrap = true }),
				IconButton { icon = "close", label = "Dismiss", size = "sm", tone = "quiet", on_click = server.dismiss },
			}
		)
	end

	local function unread(): Node
		return ui.show(
			function(): boolean
				return trouble() ~= nil
			end,
			ui.presence(function(): string
				local now = trouble()
				return if now then now.kind else "none"
			end, function(kind: string): Node
				local tone = if kind == "outdated" then "warning" else "danger"
				return ui.column {
					w_full = true,
					gap = "$space.1",
					p = "$space.2",
					rounded = "$radius.md",
					role = "alert",
					bg = `$zeron.tone.{tone}.wash`,
					border = 1,
					border_color = `$zeron.tone.{tone}.edge`,
					words(function(): string
						local now = trouble()
						return if now then now.title else ""
					end, "$text.primary", { weight = "$font.weight.medium", wrap = true }),
					words(function(): string
						local now = trouble()
						return if now then now.body else ""
					end, "$text.secondary", { wrap = true }),
				}
			end, { w_full = true })
		)
	end

	local function missed(): Node
		local function why(): string
			local now = stats.trouble()
			return if now then `{now.title}: {now.body}` else ""
		end
		return ui.show(
			function(): boolean
				return stats.trouble() ~= nil and trouble() == nil
			end,
			ui.row {
				w_full = true,
				items = "center",
				role = "status",
				tooltip = Tooltip { why },
				words("Last reading failed", "$zeron.tone.warning.ink", { grow = 1, min_w = 0, truncate = true }),
			}
		)
	end

	local function waiting(): Node
		return ui.show(function(): boolean
			return reading() == nil and stats.trouble() == nil
		end, line("Reading…", "$text.tertiary"))
	end

	local function system(): Node
		return ui.column {
			w_full = true,
			gap = "$space.2",
			meter("CPU", function(): string
				local now = reading()
				if now == nil or now.cpu == nil then
					return "—"
				end
				local used = format.percent(now.cpu)
				if now.cores == nil then
					return used
				end
				local cores = if now.cores == 1 then "core" else "cores"
				return `{used} · {format.whole(now.cores)} {cores}`
			end, function(): number
				local now = reading()
				return if now and now.cpu then math.clamp(now.cpu / 100, 0, 1) else 0
			end),
			meter("RAM", function(): string
				local now = reading()
				return if now and now.ram then format.gb_of(now.ram.used, now.ram.total) else "—"
			end, function(): number
				local now = reading()
				return readings.share(if now then now.ram else nil)
			end),
		}
	end

	local function gpu(): Node
		local function now(): readings.Gpu?
			local all = reading()
			return if all then all.gpu else nil
		end
		local function load(): string
			local g = now()
			local parts: { string } = {}
			if g and g.load then
				table.insert(parts, format.percent(g.load) .. " load")
			end
			if g and g.temp then
				table.insert(parts, format.whole(g.temp) .. " °C")
			end
			if g and g.watts then
				table.insert(parts, format.whole(g.watts) .. " W")
			end
			return joined(parts, "")
		end
		return ui.column {
			w_full = true,
			gap = "$space.2",
			ui.show(
				function(): boolean
					return now() ~= nil
				end,
				meter("GPU memory", function(): string
					local g = now()
					return if g then format.gb_of(g.memory.used, g.memory.total) else "—"
				end, function(): number
					local g = now()
					return readings.share(if g then g.memory else nil)
				end)
			),
			ui.show(function(): boolean
				return load() ~= ""
			end, line(load)),
			ui.show(function(): boolean
				return now() == nil
			end, line("No GPU reading: llamactl found no NVIDIA tool.", "$text.tertiary")),
		}
	end

	local function model_server(): Node
		return ui.column {
			w_full = true,
			gap = "$space.1",
			pair("Model server", function(): string
				local now = reading()
				local parts: { string } = {}
				if now and now.server_ram_mb then
					table.insert(parts, format.memory(now.server_ram_mb))
				end
				if now and now.server_cpu then
					table.insert(parts, format.percent(now.server_cpu, true) .. " CPU")
				end
				return joined(parts, "—")
			end),
			ui.show(function()
				local r = reading()
				return r ~= nil and r.active_requests ~= nil
			end, pair("Active requests",function()
				local r = reading()
				return if r and r.active_requests then format.whole(r.active_requests) else "—"
			end)),
			ui.show(function()
				local r = reading()
				return r ~= nil and r.acceptance_rate ~= nil
			end, pair("Draft acceptance",function()
				local r = reading()
				return if r and r.acceptance_rate then format.percent(r.acceptance_rate,true) else "—"
			end)),
			ui.show(function()
				local r = reading()
				return r ~= nil and (r.prompt_tps ~= nil or r.generation_tps ~= nil)
			end, pair("Prompt / generation",function()
				local r = reading()
				return (if r and r.prompt_tps then format.speed(r.prompt_tps) else "—") .. " / " ..
					(if r and r.generation_tps then format.speed(r.generation_tps) else "—")
			end)),
			ui.show(
				function(): boolean
					local now = reading()
					return now ~= nil and now.slots ~= nil
				end,
				pair("Slots", function(): string
					local now = reading()
					local slots = if now then now.slots else nil
					return if slots then `{format.whole(slots.used)} / {format.whole(slots.total)} busy` else "—"
				end)
			),
		}
	end

	local function chat(): Node
		local function now(): readings.Chat?
			local all = reading()
			return if all then all.chat else nil
		end
		return ui.column {
			w_full = true,
			gap = "$space.1",
			ui.row {
				w_full = true,
				gap = "$space.2",
				items = "center",
				words("Chat", "$text.tertiary", { weight = "$font.weight.medium", grow = 1, min_w = 0 }),
				ui.show(
					function(): boolean
						local c = now()
						return c ~= nil and c.working
					end,
					ui.row {
						gap = "$space.1",
						items = "center",
						shrink = 0,
						role = "status",
						Badge.Dot { tone = "info", size = 6, pulse = true },
						words("working", "$text.secondary"),
					}
				),
			},
			ui.show(function(): boolean
				return now() == nil
			end, line("No chats yet", "$text.tertiary")),
			ui.show(
				function(): boolean
					return now() ~= nil
				end,
				ui.column {
					w_full = true,
					gap = "$space.1",
					line(function(): string
						local c = now()
						return if c then (c.title or "Untitled chat") else ""
					end, "$text.primary"),
					meter("Context", function(): string
						local c = now()
						return if c and c.context then format.count_of(c.context.used, c.context.total) else "—"
					end, function(): number
						local c = now()
						return readings.share(if c then c.context else nil)
					end),
					line(function(): string
						local c = now()
						local parts: { string } = {}
						if c and c.last_in and c.last_out then
							table.insert(parts, "Last reply " .. format.reply(c.last_in, c.last_out))
						end
						return joined(parts, "No reply yet")
					end),
					pair("Last prompt",function()
						local c = now()
						return if c and c.prompt_speed then format.speed(c.prompt_speed) else "—"
					end),
					pair("Last generation",function()
						local c = now()
						return if c and c.speed then format.speed(c.speed) else "—"
					end),
				}
			),
		}
	end

	local function totals(): Node
		local function sum(of: readings.Totals?): string
			return if of then format.tokens(of.input, of.output, of.requests) else "—"
		end
		return ui.column {
			w_full = true,
			gap = "$space.1",
			pair("Today", function(): string
				local now = reading()
				return sum(if now then now.today else nil)
			end),
			pair("All time", function(): string
				local now = reading()
				return sum(if now then now.all_time else nil)
			end),
		}
	end

	local function program(at: number): Node
		local function now(): readings.Program?
			local all = reading()
			return if all then all.programs[at] else nil
		end
		return ui.show(
			function(): boolean
				return now() ~= nil
			end,
			ui.row {
				w_full = true,
				gap = "$space.2",
				items = "center",
				words(function(): string
					local p = now()
					return if p then format.program(p.name, p.count) else ""
				end, "$text.secondary", { grow = 1, min_w = 0, truncate = true }),
				words(function(): string
					local p = now()
					return if p and p.cpu then format.percent(p.cpu, true) else "—"
				end, "$text.primary", { w = CPU_W, shrink = 0, align = "right", tabular = true }),
				words(function(): string
					local p = now()
					return if p and p.ram_mb then format.memory(p.ram_mb) else "—"
				end, "$text.primary", { w = MEMORY_W, shrink = 0, align = "right", tabular = true }),
			}
		)
	end

	local function programs(): Node
		return ui.show(
			function(): boolean
				local now = reading()
				return now ~= nil and #now.programs > 0
			end,
			ui.column {
				w_full = true,
				gap = "$space.1",
				rule(),
				ui.row {
					w_full = true,
					gap = "$space.2",
					items = "center",
					words("Top programs", "$text.tertiary", { weight = "$font.weight.medium", grow = 1, min_w = 0, truncate = true }),
					words("CPU", "$text.tertiary", { w = CPU_W, shrink = 0, align = "right" }),
					words("Memory", "$text.tertiary", { w = MEMORY_W, shrink = 0, align = "right" }),
				},
				program(1),
				program(2),
				program(3),
				program(4),
				program(5),
			}
		)
	end

	function M.whole(): Node
		return ui.column {
			w_full = true,
			gap = "$space.2",
			px = "$space.3",
			pb = "$space.3",
			standing(),
			refused(),
			unread(),
			missed(),
			waiting(),
			ui.show(
				function(): boolean
					return reading() ~= nil
				end,
				ui.column {
					w_full = true,
					gap = "$space.2",
					opacity = faded,
					rule(),
					system(),
					rule(),
					gpu(),
					model_server(),
					rule(),
					chat(),
					rule(),
					totals(),
					programs(),
				}
			),
		}
	end

	function M.dense(): Node
		return ui.column {
			w_full = true,
			px = "$space.3",
			pb = "$space.2",
			opacity = function(): number
				return if trouble() == nil and reading() ~= nil then faded() else 1
			end,
			line(function(): string
				local problem = trouble()
				if problem then
					return problem.title
				end
				local now = reading()
				if now == nil then
					return "Reading…"
				end
				local parts: { string } = {}
				if now.cpu then
					table.insert(parts, "CPU " .. format.percent(now.cpu))
				end
				if now.ram then
					table.insert(parts, "RAM " .. format.percent(readings.share(now.ram) * 100))
				end
				if now.gpu then
					table.insert(parts, "GPU " .. format.percent(readings.share(now.gpu.memory) * 100))
				end
				if now.chat and now.chat.speed then
					table.insert(parts, format.speed(now.chat.speed))
				end
				return joined(parts, "—")
			end),
		}
	end

	return M
end
