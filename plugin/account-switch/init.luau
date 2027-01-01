-- Store only slot IDs. Credentials and activation stay in the local engine.
local zeron = require("./zeron")("account-switch")
local names = {
	["claude-code"] = "Claude Code", codex = "Codex", cursor = "Cursor", devin = "Devin",
	antigravity = "Antigravity", grok = "Grok", opencode = "OpenCode", pi = "Pi", muse = "Muse Code",
}
local busy, waiting, blocked, last, notices = {}, {}, {}, {}, {}

local function enabled(p)
	return names[p] ~= nil and zeron.setting(p):peek() == true
end

local function preference(p, id)
	local raw = zeron.setting("next-" .. p):peek()
	if not raw or raw == "" then return nil end
	local ok, routes = pcall(ui.json.decode, raw)
	if not ok or type(routes) ~= "table" then return "stay" end
	return routes[id]
end

-- A weekly window can remain blocked after the shorter session window resets.
-- Unknown usage is a last resort, never assumed to be a full allowance.
local function allowance(row, now)
	if not row then return -1 end
	if row.limited_until and row.limited_until > now then return 0 end
	local left = nil
	for _, w in row.windows or {} do
		if type(w.remaining) == "number" and (type(w.resets_at) ~= "number" or w.resets_at > now) then
			left = math.min(left or 100, w.remaining)
		end
	end
	return left or -1
end

local function destinations(p, accounts, active, usage, target)
	local current = accounts[active]
	local now = ui.now()
	local candidates = {}
	for offset = 1, #accounts - 1 do
		local a = accounts[(active - 1 + offset) % #accounts + 1]
		if a.group ~= current.group or a.active or not a.switchable or a.signed_out then continue end
		if target and a.account ~= target then continue end
		if (blocked[p .. "/" .. a.account] or 0) > now then continue end
		local left = allowance(usage[a.account], now)
		if left ~= 0 then
			table.insert(candidates, { id = a.account, left = left, order = offset })
		end
	end
	table.sort(candidates, function(a, b)
		if a.left == b.left then return a.order < b.order end
		return a.left > b.left
	end)
	return candidates
end

local function notice(p, text)
	local prev = notices[p]
	if prev and prev.text == text and ui.now() < prev.until_ms then return end
	notices[p] = { text = text, until_ms = ui.now() + 300000 }
	zeron.toast(names[p] .. " · " .. text)
end

local function rotate(e)
	local p = e.provider
	if not enabled(p) or busy[p] then return end
	local now = ui.now()
	if e.deadline and now >= e.deadline then waiting[p] = nil return end
	if type(e.resets_at) == "number" and e.resets_at <= now then waiting[p] = nil return end
	-- A blocked-turn event may arrive just after a usage event for the old login.
	if last[p] and now - last[p].time < 5000 and (not e.account or e.account == last[p].from) then return end
	busy[p] = e
	local function valid()
		return busy[p] == e and enabled(p)
	end
	local function finish(text)
		if busy[p] ~= e then return end
		busy[p] = nil
		if text then notice(p, text) end
	end
	local function failed()
		finish("Couldn’t switch accounts. Check Providers.")
	end
	local function choose(accounts, rows)
		if not valid() then return finish() end
		local usage, active = {}, nil
		for _, row in rows do usage[row.account] = row end
		for i, a in accounts do
			if a.active and (not e.account or e.account == a.account) then
				if active then return finish("Several logins are active. Choose one in Providers.") end
				active = i
			end
		end
		if not active then return finish() end
		local current = accounts[active].account
		local row = usage[current]
		if e.scan and allowance(row, ui.now()) ~= 0 then return finish() end
		local key = p .. "/" .. current
		local reset = (row and row.limited_until) or e.resets_at
		blocked[key] = if type(reset) == "number" then reset else ui.now() + 300000
		local target = preference(p, current)
		if target == "stay" then return finish() end
		local candidates = destinations(p, accounts, active, usage, target)
		local function attempt(i)
			if not valid() or target ~= preference(p, current) then return finish() end
			local candidate = candidates[i]
			if not candidate then
				return finish(if target then "Chosen backup unavailable. Check Account switching."
					else "No other usable login. Check Providers.")
			end
			zeron.switch_account({
				provider = p, account = candidate.id, expected_active = current, when_idle = true,
			}):after(function(result)
				if not valid() then return finish() end
				if result.status == "busy" then
					-- Keep the reason, never a preselected destination. Recheck on idle.
					e.account = current
					e.deadline = e.deadline or ui.now() + 1800000
					waiting[p] = e
					return finish("Waiting for running chats before switching.")
				elseif result.status == "stale" then
					return finish()
				elseif result.status == "unavailable" then
					return attempt(i + 1)
				end
				last[p] = { time = ui.now(), from = current }
				finish(if result.status == "waiting" then "Switching when running chats finish." else nil)
			end, function(err)
				local why = zeron.reason(err)
				if why == "already" then return finish() end
				if why == "not_found" then return attempt(i + 1) end
				-- An ambiguous transport failure is not permission to try another account.
				failed()
			end)
		end
		attempt(1)
	end
	local function read()
		if not valid() then return finish() end
		zeron.accounts({ provider = p }):after(function(accounts)
			zeron.usage({ provider = p }):after(function(rows) choose(accounts, rows) end, failed)
		end, failed)
	end
	if e.blocked_turn and e.chat then
		zeron.pins({ provider = p }):after(function(pins)
			for _, pin in pins do
				if pin.chat == e.chat then return finish("This chat is pinned. Change its login in Providers.") end
			end
			read()
		end, failed)
	else
		read()
	end
end

local function retry()
	for p, e in waiting do
		if not busy[p] then
			waiting[p] = nil
			rotate(e)
		end
	end
end

zeron.on("limit.hit", function(e) rotate(table.clone(e)) end)
zeron.on("turn.finished", retry)
zeron.on("usage.reset", function(e)
	if names[e.provider] and e.account then
		blocked[e.provider .. "/" .. e.account] = nil
		if waiting[e.provider] and waiting[e.provider].account == e.account then waiting[e.provider] = nil end
	end
end)
zeron.on("account.switched", function(e)
	local p = e.provider
	if not names[p] then return end
	last[p], waiting[p], busy[p], notices[p] = { time = ui.now(), from = e.from }, nil, nil, nil
	if e.by and e.by.plugin == "account-switch" then
		zeron.toast(names[p] .. " switched accounts. Retry any interrupted message.")
	end
end)
local function scan()
	retry()
	for p in names do
		if enabled(p) then
			zeron.usage({}):after(function(rows)
				for _, row in rows do
					if row.active and not waiting[row.provider] and allowance(row, ui.now()) == 0 then
						rotate({ provider = row.provider, account = row.account, resets_at = row.limited_until, scan = true })
					end
				end
			end, function() end)
			return
		end
	end
end
zeron.on_setting(function(id, value)
	local p = string.gsub(id, "^next%-", "")
	if not names[p] then return end
	if id == p and not value then
		waiting[p], busy[p], notices[p] = nil, nil, nil
	elseif enabled(p) then
		notices[p] = nil
		scan()
	end
end)
zeron.every(60, scan)
scan()
