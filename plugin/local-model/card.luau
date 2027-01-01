--!strict

local Badge = require("@ds/badge")
local IconButton = require("@ds/icon_button").IconButton
local Surface = require("@ds/surface")
local Tooltip = require("@ds/tooltip")
local place = require("./place")

-- The element the card is placed after, which decides what it draws over.
-- "#titlebar-island" is a child of the title bar's strip (Zeron's ui/ds/title_bar.luau): a box of no
-- height at the window's top left corner that lets what is in it overflow, passes the pointer through
-- and is drawn after the sidebar and the page. The card is an absolute box inside a box of no size
-- placed there, so it draws over the chat, the sidebar and pages, and only the card takes the pointer.
-- If the card doesn't show, or shows under the page, change this one line and try, in this order:
--   "#titlebar"          the whole title bar; the card then follows it inside #shell-chats.
--   "#titlebar-actions"  where the Model indicator is. That row drags the window, so pressing the
--                        card's header there may move the window instead of the card.
-- Nothing else needs changing: where the anchor lands in the window is measured (`measure` below).
local ANCHOR = "#titlebar-island"

local WIDTH = 300
local MARGIN = 8
local TOP = 48
local STEP, LONG_STEP = 16, 64
local SAVE_MS = 400
local SETTLE_MS = 2000
local EDGES = 2
local LEAST_BODY = 40
local NO_LIMIT = 100000
local FADE = 12

local DOT: { [string]: string } = { unknown = "neutral", stopped = "neutral", loading = "info", running = "success", unset = "warning" }

local STATE: { [string]: string } = {
	stopped = "Stopped",
	loading = "Loading…",
	ready = "Ready",
	not_answering = "Not answering",
	foreign = "Another server",
	remote = "Remote",
}

return function(zeron: any, server: any, readout: any, setup: any)
	local M = {}
	M.ANCHOR = ANCHOR

	local kept = zeron.store("card", false)
	local held = ui.state("local_model.card", false :: any)

	-- Only position and folding persist. Start each window with the popover closed.
	local visible = ui.state("local_model.card.visible", false)
	local closedAt = -1000
	local function look(track: boolean): any
		local now = if track then held:get() else held:peek()
		if type(now) ~= "table" then
			now = if track then kept:get() else kept:peek()
		end
		return if type(now) == "table" then now else {}
	end

	local saving: (() -> ())? = nil
	local function keep(change: { [string]: any }, soon: boolean?)
		local next = table.clone(look(false))
		for key, value in change do
			next[key] = value
		end
		held:set(next)
		if saving then
			saving()
			saving = nil
		end
		if soon then
			saving = ui.after(SAVE_MS, function()
				saving = nil
				kept:set(held:peek())
			end)
		else
			kept:set(next)
		end
	end

	function M.open(): boolean
		return setup.configured() and visible:get()
	end

	function M.collapsed(): boolean
		return look(true).collapsed == true
	end

	function M.toggle()
		-- An outside press on the indicator dismisses the panel before
		-- the corresponding click arrives. Don't reopen on that release.
		if ui.now() - closedAt < 250 then return end
		visible:set(not visible:peek())
	end

	local born = ui.now()
	local mounts = 0
	local mounted = ui.state("local_model.card.mounted", false :: any)

	function M.mounted(): boolean
		return mounted:get() == born
	end

	function M.showing(): boolean
		return M.open() and M.mounted()
	end

	local function window(track: boolean): (number?, number?)
		local ok, now = pcall(function(): any
			local size = (ui :: any).window.size
			return if track then size:get() else size:peek()
		end)
		if ok and type(now) == "table" and type(now.width) == "number" and type(now.height) == "number" and now.width > 0 and now.height > 0 then
			return now.width, now.height
		end
		return nil, nil
	end

	local function said(): string
		local problem = server.trouble()
		return if problem then `Local model: {problem.title}` else `Local model: {server.line()}`
	end

	local function state(): string
		local acting = server.acting()
		if acting ~= "" then
			return server.ACTING[acting] or server.word()
		end
		local phase = server.phase()
		if server.unset() and phase ~= "running" and phase ~= "loading" then
			return "Not set up"
		end
		return STATE[server.text("state") or ""] or server.word()
	end

	local function dot(size: number): Node
		return ui.presence(function(): string
			local phase = server.phase()
			if server.unset() and phase ~= "running" and phase ~= "loading" then
				return "unset"
			end
			return phase
		end, function(phase: string): Node
			return Badge.Dot { tone = (DOT[phase] or "neutral") :: any, size = size, pulse = phase == "loading" }
		end)
	end

	function M.indicator(): Node
		local settled = ui.use_state(false)
		ui.after(SETTLE_MS, function()
			settled:set(true)
		end)
		local function unplaced(): boolean
			return M.open() and settled:get() and not M.mounted()
		end
		local function standing(): string
			return if unplaced() then `{said()}. The card can't be shown in this layout of the app.` else said()
		end
		local function hint(): string
			if unplaced() then
				return `{said()}. The card can't be shown in this layout of the app. Click to turn it off.`
			end
			return if M.open() then `{said()}. Click to hide the card.` else `{said()}. Click to show the card.`
		end
		return ui.row {
			role = "status",
			live = "polite",
			label = standing,
			items = "center",
			shrink = 0,
			ui.button {
				id = "local-model-indicator",
				label = hint,
				tooltip = Tooltip { hint },
				h = "$zeron.island.control",
				px = "$space.2",
				gap = "$space.1",
				items = "center",
				shrink = 0,
				rounded = "$radius.full",
				cursor = "pointer",
				bg = "#00000000",
				hover = { bg = "$hover" },
				active = { bg = "$pressed" },
				on_click = function()
					M.toggle()
				end,
				dot(6),
				ui.text {
					function(): string
						local phase = server.phase()
						return if server.unset() and phase ~= "running" and phase ~= "loading" then "Not set up" else "Model"
					end,
					literal = true,
					text_size = "$font.size.sm",
					weight = "$font.weight.medium",
					color = "$text.secondary",
				},
			},
		}
	end

	function M.view(): Node
		local anchor = ui.ref()
		local origin = ui.use_state({ x = 0, y = 0 })
		local tall = ui.use_state(0)
		local head = ui.use_state(0)
		local ready = ui.use_state(false)
		local dragging = ui.use_state(false)
		local carried = ui.use_state(false :: any)
		local press: { from: place.Point, at: place.Point, moved: boolean }? = nil

		local function measure()
			local ok, x, y = pcall(function(): (any, any)
				local box = ui.window_rect(anchor:peek())
				return box.x, box.y
			end)
			if not ok or type(x) ~= "number" or type(y) ~= "number" then
				return
			end
			local was = origin:peek()
			if math.abs(was.x - x) >= 0.5 or math.abs(was.y - y) >= 0.5 then
				origin:set({ x = x, y = y })
			end
		end

		ui.effect(function()
			mounts += 1
			mounted:set(born)
			ui.on_cleanup(function()
				mounts -= 1
				if mounts <= 0 and mounted:peek() == born then
					mounted:set(false)
				end
			end)
		end)
		ui.after(0, function()
			ready:set(true)
		end)

		ui.effect(function()
			if M.open() then
				window(true)
				ui.after(0, measure)
			end
		end)

		local function room(track: boolean): place.Room
			local w, h = window(track)
			return { w = w, h = h, margin = MARGIN, top = TOP }
		end

		local function size(track: boolean): place.Size
			return { w = WIDTH, h = if track then tall:get() else tall:peek() }
		end

		local function spot(track: boolean): place.Point
			local now = if track then carried:get() else carried:peek()
			return place.shown(place.point(now) or place.point(look(track)), size(track), room(track))
		end

		local function nudge(dx: number, dy: number)
			local to = place.nudged(spot(false), dx, dy, size(false), room(false))
			keep({ x = to.x, y = to.y }, true)
		end

		local function fold(): string
			return if M.collapsed() then "Show everything" else "Show one line"
		end

		local function let_go()
			local pressed = press
			if pressed == nil then
				return
			end
			local to = place.point(carried:peek())
			press = nil
			dragging:set(false)
			if pressed.moved and to then
				keep({ x = to.x, y = to.y })
			end
			carried:set(false)
		end

		ui.effect(function()
			if not zeron.window().active then
				let_go()
			end
		end)

		local function most(): number
			local _, h = window(true)
			if h == nil then
				return NO_LIMIT
			end
			return math.max(LEAST_BODY, h - TOP - MARGIN - head:get() - EDGES)
		end

		local function handle(): Node
			return ui.row {
				grow = 1,
				min_w = 0,
				gap = "$space.2",
				items = "center",
				py = "$space.2",
				role = "button",
				label = "Move the Local model card: drag it, or use the arrow keys. Double-click puts it back in its corner.",
				focusable = true,
				cursor = function(): any
					return if dragging:get() then "grabbing" else "grab"
				end,
				on_key = function(e): boolean
					local step = if e.shift then LONG_STEP else STEP
					if e.key == "ArrowLeft" then
						nudge(-step, 0)
					elseif e.key == "ArrowRight" then
						nudge(step, 0)
					elseif e.key == "ArrowUp" then
						nudge(0, -step)
					elseif e.key == "ArrowDown" then
						nudge(0, step)
					else
						return false
					end
					return true
				end,
				on_press = function(e)
					if e.clicks == 2 then
						press = nil
						dragging:set(false)
						carried:set(false)
						keep({ x = false, y = false })
						return
					end
					measure()
					press = { from = spot(false), at = { x = e.x, y = e.y }, moved = false }
					dragging:set(true)
				end,
				on_pointer_move = function(e)
					local pressed = press
					if pressed == nil then
						return
					end
					local to = place.dragged(pressed.from, pressed.at, { x = e.x, y = e.y }, size(false), room(false))
					if not place.same(to, pressed.from) then
						pressed.moved = true
					end
					carried:set(to)
				end,
				on_release = function()
					let_go()
				end,
				dot(8),
				readout.words("Local model", "$text.primary", { weight = "$font.weight.medium", shrink = 0 }),
				readout.words(state, "$text.secondary", { grow = 1, min_w = 0, truncate = true }),
			}
		end

		local function card(): Node
			return Surface {
				kind = "overlay",
				id = "local-model-card",
				role = "group",
				label = "Local model",
				w = ui.raw(WIDTH, "a compact card over the window"),
				pointer_events = "auto",
				on_resize = function(box: { w: number, h: number })
					if math.abs(tall:peek() - box.h) >= 0.5 then
						tall:set(box.h)
					end
				end,
				ui.row {
					w_full = true,
					shrink = 0,
					gap = "$space.1",
					items = "center",
					pl = "$space.3",
					pr = "$space.1",
					on_resize = function(box: { w: number, h: number })
						if math.abs(head:peek() - box.h) >= 0.5 then
							head:set(box.h)
						end
					end,
					handle(),
					IconButton {
						icon = function(): any
							return if M.collapsed() then "alt-arrow-down" else "alt-arrow-up"
						end,
						label = fold,
						tooltip = fold,
						size = "sm",
						tone = "quiet",
						on_click = function()
							keep({ collapsed = look(false).collapsed ~= true })
						end,
					},
					IconButton {
						icon = "close",
						label = "Close the card",
						size = "sm",
						tone = "quiet",
						on_click = function()
							visible:set(false)
						end,
					},
				},
				ui.presence(function(): string
					return if M.collapsed() then "dense" else "whole"
				end, function(shape: string): Node
					if shape == "dense" then
						return readout.dense()
					end
					return ui.scroll {
						w_full = true,
						max_h = most,
						fade = { FADE, FADE },
						fade_overflow = true,
						readout.whole(),
					}
				end, { w_full = true }),
			}
		end

		return ui.div {
			ref = anchor,
			absolute = true,
			left = 0,
			top = 0,
			w = 0,
			h = 0,
			overflow = "visible",
			pointer_events = "none",
			-- Anchor at the movable card position. The native popover lets an
			-- outside press reach its intended target and handles Escape too.
			ui.popover {
				anchor = ui.div {
					absolute = true, w = 1, h = 1, pointer_events = "none",
					left = function() return spot(true).x - origin:get().x end,
					top = function() return spot(true).y - origin:get().y - 1 end,
				},
				open = function() return ready:get() and M.open() end,
				on_close = function()
					closedAt = ui.now()
					let_go()
					visible:set(false)
				end,
				label = "Local model", autofocus = false, dismiss_on_backdrop = true,
				placement = { side = "bottom", align = "start", offset = 0 },
				w = WIDTH, p = 0, border = 0, bg = "#00000000",
				-- The runtime's lazy build helper requires a writable state,
				-- while a controlled popup reports dismissals to on_close.
				ui.presence(function() return M.open() end, function(shown)
					return if shown then card() else ui.div {}
				end, { w_full = true }),
			},
		}
	end

	return M
end
