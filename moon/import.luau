-- Only read local history while the user is browsing this page.
local ds = require("@ds")
local search = require("@app/screens/settings/search")
local route = require("@app/screens/shell/route")
local M = { ID = "import", TITLE = "Import" }
search.index(M.ID, M.TITLE, "chat history conversations transcript file Claude Code Codex Devin", {})

local sources = { "claude", "codex", "devin" }
local names = { claude = "Claude Code", codex = "Codex", devin = "Devin" }
local options = { {value = "all", label = "All"} }
for _, source in sources do
	table.insert(options, {value = source, label = names[source]})
end
local PAGE = 6

-- Chat labels are ordinary text. Mask just email addresses during screen sharing.
local function display(text: string): string
	if ds.PrivateText.hidden:get() and string.find(text, "@", 1, true) then
		return (string.gsub(text, "[%w._%%+%-]+@[%w.%-]+%.[%a]+", "[email]"))
	end
	return text
end

function M.view(): Node
	local query = ui.use_state("")
	local provider = ui.use_state("all")
	local page = ui.use_state({provider = "all", query = "", count = PAGE})
	local function limit(): number
		local p = page:get()
		return if p.provider == provider:get() and p.query == query:get() then p.count else PAGE
	end
	local busy = ui.use_state(false)
	local pending = ui.use_state(0)
	local histories = ui.use_state({} :: {[string]: any})
	local function load()
		if pending:peek() > 0 then return end
		pending:set(#sources)
		histories:set({})
		for _, source in sources do
			local function done(rows: {any}?, errorText: string?)
				local result = table.clone(histories:peek())
				result[source] = { rows = rows or {}, errorText = errorText }
				histories:set(result)
				pending:set(pending:peek() - 1)
			end
			local method = if source == "devin" then "sessions.devin" else "sessions.history"
			ui.call(method, {provider = source}):after(function(rows: {any})
				done(rows, nil)
			end, function(e: any)
				local message = if type(e) == "table" then e.message else e
				local absent = source == "devin" and type(message) == "string" and string.find(message, "No local Devin CLI history", 1, true)
				done(nil, if absent then nil else names[source])
			end)
		end
	end
	ui.on_mount(load)
	local function transfer(selection: any)
		if busy:peek() then return end
		busy:set(true)
		ui.call("sessions.transfer", selection):after(function(chat: any)
			busy:set(false)
			if type(chat) == "table" then
				route.open_session(chat.id)
				local notes = {}
				if chat.fresh then table.insert(notes, "Opened in a new workspace because no local project was available.") end
				if chat.skipped and chat.skipped > 0 then
					table.insert(notes, "Skipped unreadable records (" .. tostring(chat.skipped) .. ").")
				end
				ds.toast.show { title = "Chat imported", body = table.concat(notes, " ") }
			elseif chat then
				route.open_session(chat)
			end
		end, function(e: any)
			busy:set(false)
			ds.toast.show { title = "Couldn’t import chat", tone = "danger",
				body = if type(e) == "string" then e else e.message or "Check the transcript and try again." }
		end)
	end
	local matches = ui.computed(function(): any
		local q, selected = string.lower(query:get()), provider:get()
		local items, errors, groups = {}, {}, {}
		local all = histories:get()
		for _, source in sources do
			local history = all[source]
			if not history or (selected ~= "all" and selected ~= source) then continue end
			if history.errorText then table.insert(errors, history.errorText) end
			local group = {}
			table.insert(groups, group)
			for _, item in history.rows do
				local detail = names[source] .. (if item.detail then "  ·  " .. item.detail else "")
				if q == "" or string.find(string.lower(item.title .. " " .. detail), q, 1, true) then
					table.insert(group, { source = source, id = item.id, title = item.title, detail = detail })
				end
			end
		end
		-- Keep recent results from every provider visible on the first page.
		local i = 1
		while true do
			local before = #items
			for _, group in groups do
				if group[i] then table.insert(items, group[i]) end
			end
			if #items == before then break end
			i += 1
		end
		return {items = items, errors = errors}
	end)
	local visible = ui.computed(function(): {any}
		local items = matches:get().items
		local rows = {}
		for i = 1, math.min(#items, limit()) do rows[i] = items[i] end
		return rows
	end)
	local function history_row(_item: any, _index: number, row: State<any>): Node
		return ds.Settings.Row {
			label = function() return display(row:get().title) end,
			description = function() return display(row:get().detail) end,
			truncate = true,
			disabled = busy,
			on_click = function()
				local item = row:peek()
				transfer(if item.source == "devin" then {devin = item.id} else {provider = item.source, id = item.id})
			end,
		}
	end
	local function status(): string
		local list = matches:get()
		if pending:get() > 0 then return "Looking for local chats…" end
		if #list.errors > 0 then return "Couldn’t read history from " .. table.concat(list.errors, ", ") .. ". Refresh or choose a transcript file." end
		if #list.items > 0 then return "" end
		if query:get() ~= "" then return "No matching chats. Try a different title or project." end
		return "No local chats found. You can still import a transcript file."
	end
	return ds.Settings.Page {
		title = M.TITLE,
		description = "Choose a chat to continue in Moon.",
		trail = ds.Button { "From file…", size = "sm", tone = "secondary", disabled = busy,
			on_click = function() transfer({}) end },
		ds.Settings.Section {
			ds.Segmented { label = "Provider", value = provider, options = options, fill = true },
			ui.row {
				w_full = true, gap = "$space.2", items = "center",
				ui.div { grow = 1, min_w = 0,
					ds.SearchField { value = query, w_full = true, name = "Search chats", placeholder = "Search chats…",
						results = function() return #matches:get().items end },
				},
				ds.IconButton { icon = "refresh", label = "Refresh chats", size = "sm", on_click = load,
					disabled = function() return pending:get() > 0 or busy:get() end },
			},
			ui.show(function() return status() ~= "" end, ui.text { status, w_full = true, wrap = true,
				text_size = "$font.size.md", color = "$text.secondary" }),
			ui.show(function() return #visible:get() > 0 end, ds.Settings.Group {
				ui.each(visible, history_row, { w_full = true, direction = "column",
					key = function(item: any) return item.source .. ":" .. item.id end }),
			}),
			ui.show(function() return #matches:get().items > limit() end,
				ds.Button { "Show more", tone = "ghost", on_click = function()
					page:set({provider = provider:peek(), query = query:peek(), count = limit() + PAGE})
				end }),
		},
	}
end
return M
