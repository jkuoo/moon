--!strict

local Text = require("@ds/text")
local Button = require("@ds/button")
local IconButton = require("@ds/icon_button").IconButton
local Icon = require("@ds/icon")
local Settings = require("@ds/settings")
local EmptyState = require("@ds/empty_state")
local banner = require("@ds/banner")
local progress = require("@ds/progress")
local skeleton = require("@ds/skeleton")
local format = require("./format")

local POLL_MS = 5000
local LOG_HEIGHT = 320
local MEASURE = 720

local GLYPH: { [string]: { icon: string, tone: string? } } = {
	unknown = { icon = "info-circle" },
	stopped = { icon = "stop" },
	loading = { icon = "clock-circle", tone = "info" },
	running = { icon = "check-circle", tone = "success" },
}

local LOG_EMPTY: { [string]: string } = {
	unknown = "Refresh to look again.",
	stopped = "Start the server and its log shows here.",
	loading = "The server is starting. Its first lines show here in a moment.",
	running = "The server is running but hasn't written anything. Refresh to look again.",
}

local function glyph(phase: string): Node
	local look = GLYPH[phase] or GLYPH.unknown
	return ui.row {
		w = 32,
		h = 32,
		shrink = 0,
		items = "center",
		justify = "center",
		rounded = "$radius.full",
		bg = if look.tone then `$zeron.tone.{look.tone}.wash` else "$zeron.secondary.bg",
		color = if look.tone then `$zeron.tone.{look.tone}.ink` else "$text.secondary",
		aria_hidden = true,
		Icon { name = look.icon :: any, size = 16 },
	}
end

return function(zeron: any, server: any, llamactl: any, setup: any, studio: any): (props: { [string]: any }) -> Node
	local setup_view = require("./setup_view")(setup, server)
	local view = require("./studio_view")(studio, server)
	local model_set = zeron.setting("model")
	local url_set = zeron.setting("base_url")

	local function set(box: any): string?
		local value = box:get()
		return if type(value) == "string" and value ~= "" then value else nil
	end

	local function where(): string
		local parts: { string } = {studio.engine_name(server.text("engine") or studio.profile:get().active_engine)}
		local model = server.text("model") or server.text("configured_model") or set(model_set)
		local url = server.text("base_url") or set(url_set)
		local pid = server.number("pid")
		if model then
			table.insert(parts, model)
		end
		if url then
			table.insert(parts, url)
		end
		if pid then
			table.insert(parts, "pid " .. string.format("%d", pid))
		end
		return table.concat(parts, " · ")
	end

	local function action(verb: string, label: string): Node
		return Button {
			function(): string
				return if server.acting() == verb then server.ACTING[verb] else label
			end,
			tone = "secondary",
			size = "sm",
			disabled = function(): boolean
				return server.acting() ~= "" or not server.may(verb)
			end,
			on_click = function()
				server.act(verb)
			end,
		}
	end

	local function reading(value: () -> string): Node
		return Text { value, style = "body", tone = "secondary", tabular = true }
	end

	local function head(): Node
		return ui.row {
			w_full = true,
			gap = "$space.3",
			items = "center",
			Text { "Local model", style = "title", heading = 1, grow = 1, min_w = 0 },
			IconButton {
				icon = "refresh",
				label = "Check the server now",
				tone = "quiet",
				on_click = function()
					server.refresh()
					studio.refresh(studio.engine:peek())
					studio.list()
					studio.poll()
				end,
			},
		}
	end

	local function trouble(): Node
		return ui.show(
			function(): boolean
				return server.trouble() ~= nil
			end,
			banner.Callout {
				tone = "danger",
				title = function(): string
					local now = server.trouble()
					return if now then now.title else ""
				end,
				body = function(): string
					local now = server.trouble()
					return if now then now.body else ""
				end,
				action = {
					label = "Try again",
					on_click = function()
						server.refresh()
					end,
				},
			}
		)
	end

	local function notice(): Node
		local function title(): string
			local now = server.notice()
			return if now then now.title else ""
		end
		return ui.show(
			function(): boolean
				return server.notice() ~= nil
			end,
			ui.presence(function(): string
				local now = server.notice()
				return if now then now.tone else "none"
			end, function(tone: string): Node
				if tone == "danger" then
					return banner.Callout {
						tone = "danger",
						title = title,
						body = function(): string
							local now = server.notice()
							if now == nil then
								return ""
							end
							return if now.log then "The server log below says why." else now.body
						end,
						on_dismiss = server.dismiss,
					}
				elseif tone == "success" then
					return banner.Callout { tone = "success", title = title, on_dismiss = server.dismiss }
				end
				return ui.div {}
			end, { w_full = true })
		)
	end

	local function stalled(): Node
		return ui.show(
			function(): boolean
				return server.stalled()
			end,
			banner.Callout {
				tone = "warning",
				title = function(): string
					local url = server.text("base_url") or set(url_set)
					return if url then `The model hasn't answered at {url}` else "The model hasn't answered yet"
				end,
				body = "The server has been up for over two minutes without answering. Check the server log below, and that the port in the Base URL setting is the one the server uses.",
			}
		)
	end

	local function standing(): Node
		return Settings.Group {
			Settings.Row {
				lead = ui.presence(function(): string
					return server.phase()
				end, glyph),
				label = function(): string
					return server.word()
				end,
				description = where,
				detail = function(): string?
					return server.text("message")
				end,
				stacked = true,
				control = ui.row {
					gap = "$space.2",
					items = "center",
					action("start", "Start"),
					action("stop", "Stop"),
					action("restart", "Restart"),
				},
			},
		}
	end

	local function readings(): Node
		local function used(): number
			local gpu = server.gpu()
			return if gpu and gpu.total_mb > 0 then math.clamp(gpu.used_mb / gpu.total_mb, 0, 1) else 0
		end
		return ui.show(
			function(): boolean
				return server.status() ~= nil
			end,
			Settings.Section {
				title = "Readings",
				Settings.Group {
					Settings.Row {
						label = "GPU memory",
						description = function(): string
							local gpu = server.gpu()
							return if gpu then (gpu.name or "Used of total") else "llamactl reports no GPU"
						end,
						control = ui.row {
							gap = "$space.3",
							items = "center",
							reading(function(): string
								local gpu = server.gpu()
								return if gpu then `{format.memory(gpu.used_mb)} / {format.memory(gpu.total_mb)}` else "—"
							end),
							ui.show(
								function(): boolean
									local gpu = server.gpu()
									return gpu ~= nil and gpu.total_mb > 0
								end,
								progress.ProgressBar {
									value = function(): number?
										return used()
									end,
									tone = function(): any
										local share = used()
										return if share >= 0.95 then "danger" elseif share >= 0.85 then "warning" else "accent"
									end,
									w = 80,
									label = "GPU memory used",
								}
							),
						},
					},
					Settings.Row {
						label = "Server RAM",
						control = reading(function(): string
							local mb = server.number("server_ram_mb")
							return if mb then format.memory(mb) else "—"
						end),
					},
					Settings.Row {
						label = "Uptime",
						control = reading(function(): string
							local seconds = server.number("uptime_secs")
							return if seconds then format.uptime(seconds) else "—"
						end),
					},
					Settings.Row {
						label = "Context window",
						control = reading(function(): string
							local tokens = server.number("context_window")
							return if tokens then `{format.grouped(tokens)} tokens` else "—"
						end),
					},
				},
			}
		)
	end

	return ui.component(function(_props: { [string]: any }): Node
		local log_offset = ui.use_state(0)
		local log_height = 0

		server.refresh()
		studio.start_page()
		server.read_log()
		setup.check(function(json: any)
			if json.needed == true and studio.engine:peek() ~= "strata" then
				setup.scan()
			end
		end)
		ui.every(POLL_MS, function()
			llamactl.reap()
			if zeron.window(true).shown then
				server.poll()
				if server.phase_now() == "loading" then
					server.read_log(true)
				end
			end
		end)

		local function log_well(): Node
			return ui.presence(function(): string
				return server.log_kind()
			end, function(kind: string): Node
				if kind == "failed" then
					return ui.column {
						w_full = true,
						p = "$space.3",
						banner.Callout {
							tone = "danger",
							title = "Couldn't read the log",
							body = function(): string
								return server.log_trouble()
							end,
							action = {
								label = "Try again",
								on_click = function()
									server.read_log()
								end,
							},
						},
					}
				elseif kind == "empty" then
					return EmptyState {
						icon = "terminal",
						size = "sm",
						title = "Nothing in the log yet",
						body = function(): string
							return LOG_EMPTY[server.phase()] or LOG_EMPTY.unknown
						end,
					}
				elseif kind ~= "ready" then
					return ui.column {
						w_full = true,
						gap = "$space.2",
						p = "$space.3",
						skeleton.Bar { w_full = true, h = 14 },
						skeleton.Bar { w = 220, h = 14 },
						skeleton.Bar { w = 260, h = 14 },
					}
				end
				return ui.scroll {
					id = "local-model-log",
					w_full = true,
					h = ui.raw(LOG_HEIGHT, "a bounded, scrollable log well"),
					offset = log_offset,
					fade = { 14, 14 },
					fade_overflow = true,
					ui.column {
						w_full = true,
						py = "$space.2",
						on_resize = function(size: { w: number, h: number })
							if math.abs(size.h - log_height) >= 1 then
								log_height = size.h
								log_offset:set(math.max(0, size.h - LOG_HEIGHT))
							end
						end,
						ui.scroll_x {
							w_full = true,
							fade_x = { 16, 32 },
							fade_overflow = true,
							ui.text {
								function(): string
									return server.log()
								end,
								literal = true,
								px = "$space.3",
								font = "$font.mono",
								text_size = "$font.size.sm",
								line_height = "$font.line.sm",
								color = "$text.secondary",
							},
						},
					},
				}
			end, { w_full = true })
		end

		local function log_section(): Node
			return Settings.Section {
				title = "Server log",
				trail = Button {
					function(): string
						return if server.log_busy() then "Refreshing…" else "Refresh"
					end,
					tone = "ghost",
					size = "sm",
					disabled = function(): boolean
						return server.log_busy()
					end,
					on_click = function()
						server.read_log()
					end,
				},
				Settings.Group { log_well() },
			}
		end

		local function tab(key: string): () -> boolean
			return function() return studio.tab:get() == key end
		end
		return ui.column {
			class = "local-model-page",
			w_full = true,
			h_full = true,
			selectable = true,
			ui.show(function() return studio.confirm:get() ~= false or studio.notice:get() ~= false or studio.busy:get() ~= "" end,
				ui.column {w_full=true, items="center", px="$space.6", pt="$space.3",
					ui.div {w_full=true,max_w=ui.raw(MEASURE,"align with local settings"),view.notifications()},
				}),
			ui.scroll {
				w_full = true,
				grow = 1,
				min_h = 0,
				fade = { 16, 16 },
				fade_overflow = true,
				ui.column {
					w_full = true,
					min_h = "100%",
					items = "center",
					px = "$space.6",
					pt = "$space.6",
					pb = "$space.6",
					ui.column {
						w_full = true,
						max_w = ui.raw(MEASURE, "a settings page's measure, widened for the log"),
						gap = "$space.5",
						head(),
						view.engine(),
						setup_view.saved(),
						trouble(),
						notice(),
						stalled(),
						standing(),
						view.download_progress(),
						view.tabs(),
						ui.show(tab("models"),ui.column {w_full=true,gap="$space.4",
							view.models(),
							ui.show(function(): boolean
								return studio.engine:get()=="llama.cpp" and setup.showing()
							end, setup_view.form()),
							ui.show(function(): boolean
								return studio.engine:get()=="llama.cpp" and setup.known() and not setup.needed() and not setup.editing()
							end, setup_view.current()),
						}),
						ui.show(tab("settings"),view.settings()),
						ui.show(tab("benchmark"),ui.column {w_full=true,gap="$space.4",view.benchmark(),readings()}),
						ui.show(tab("logs"),log_section()),
					},
				},
			},
		}
	end)
end
