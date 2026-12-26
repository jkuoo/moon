-- Account IDs only. The engine owns authentication, activation and idle checks.
local zeron = require("./zeron")("account-switch")
local names = {
	["claude-code"] = "Claude Code", codex = "Codex", cursor = "Cursor", devin = "Devin",
	antigravity = "Antigravity", grok = "Grok", opencode = "OpenCode", pi = "Pi", muse = "Muse Code",
}
local busy, blocked, last = {}, {}, {}
local function enabled(p)
	return names[p] ~= nil and zeron.setting(p):peek() == true
end
local function exhausted(row)
	for _, w in row.windows or {} do
		if w.remaining <= 0 and (not w.resets_at or w.resets_at > ui.now()) then return true end
	end
	return false
end
local function rotate(e)
	local p = e.provider
	if not enabled(p) or busy[p] or (last[p] and ui.now() - last[p] < 4000) then return end
	busy[p] = true
	local function finish(note)
		busy[p] = nil
		if note then zeron.toast(names[p] .. " · " .. note) end
	end
	local function failed()
		finish("Couldn’t switch accounts. Check your saved logins in Providers.")
	end
	local function choose(accounts, rows)
		local usage, active = {}, nil
		for _, row in rows do usage[row.account] = row end
		for i, a in accounts do
			if a.active and (not e.account or e.account == a.account) then
				if active then return finish("Several logins are active. Choose one in Providers.") end
				active = i
			end
		end
		if not active or not enabled(p) then return finish() end
		local current = accounts[active]
		local key = p .. "/" .. current.account
		blocked[key] = e.resets_at or (ui.now() + 300000)
		local candidates = {}
		for offset = 1, #accounts - 1 do
			local a = accounts[(active - 1 + offset) % #accounts + 1]
			local row = usage[a.account]
			if a.group == current.group and not a.active and a.switchable and not a.signed_out
				and (blocked[p .. "/" .. a.account] or 0) <= ui.now()
				and (not row or not exhausted(row)) then
				table.insert(candidates, a.account)
			end
		end
		local function attempt(i)
			if not enabled(p) then return finish() end
			local account = candidates[i]
			if not account then return finish("No other usable login. Check Providers.") end
			zeron.switch_account({ provider = p, account = account, when_idle = true }):after(function(result)
				last[p] = ui.now()
				finish(if result.status == "waiting" then "Switching when running chats finish." else nil)
			end, function(err)
				local why = zeron.reason(err)
				if why == "already" then return finish() end
				if why == "paced" or why == "denied" then return failed() end
				attempt(i + 1)
			end)
		end
		attempt(1)
	end
	local function read()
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
zeron.on("limit.hit", rotate)
zeron.on("usage.reset", function(e)
	if e.provider and e.account then blocked[e.provider .. "/" .. e.account] = nil end
end)
zeron.on("account.switched", function(e)
	if names[e.provider] and e.by and e.by.plugin == "account-switch" then
		last[e.provider] = ui.now()
		zeron.toast(names[e.provider] .. " switched accounts. Retry any interrupted message.")
	end
end)
local function check(rows)
	for _, row in rows do
		if enabled(row.provider) and row.active and exhausted(row) then
			rotate({ provider = row.provider, account = row.account, resets_at = row.limited_until })
		end
	end
end
local function scan()
	for p in names do
		if enabled(p) then
			zeron.usage({}):after(check, function() end)
			return
		end
	end
end
zeron.on_setting(function(_, on) if on then scan() end end)
zeron.every(60, scan)
scan()
