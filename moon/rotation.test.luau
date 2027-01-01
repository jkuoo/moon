-- Fresh plugin state for each scenario. No credentials, network or real switches.
local function fixture()
	local f = {
		now = 10000, events = {}, calls = {}, values = {codex = true}, notices = {},
		logins = {
			{account = "primary", active = true},
			{account = "unknown", switchable = true},
			{account = "low", switchable = true},
			{account = "high", switchable = true},
			{account = "spent", switchable = true},
			{account = "offline", signed_out = true, switchable = true},
			{account = "different", group = "other", switchable = true},
		},
		usage = {
			{account = "low", windows = {{remaining = 95}, {remaining = 10}}},
			{account = "high", windows = {{remaining = 65}, {remaining = 50}}},
			{account = "spent", windows = {{remaining = 99}, {remaining = 0, resets_at = 60000}}},
		},
	}
	local ui = { now = function() return f.now end, json = {decode = function(raw)
		if raw == "broken" then error("invalid") end
		return {primary = raw}
	end} }
	local function promise(v)
		return {after = function(_, done) done(v) end}
	end
	local api = {
		setting = function(k) return {peek = function() return f.values[k] end} end,
		toast = function(s) table.insert(f.notices, s) end,
		every = function(_, scan) f.scan = scan end,
		on = function(k, fn) f.events[k] = fn end,
		on_setting = function(fn) f.change = fn end,
		reason = function(err) return err end,
		accounts = function()
			if f.pause then return {after = function(_, cb) f.resume = cb end} end
			return promise(f.logins)
		end,
		usage = function() return promise(f.usage) end,
		pins = function() return promise({{chat = "pinned"}}) end,
		switch_account = function(args)
			assert(args.when_idle and args.provider == "codex" and args.expected_active == "primary")
			table.insert(f.calls, args.account)
			if f.refused then return {after = function(_, _, bad) bad(f.refused) end} end
			return promise({status = f.status or "switched"})
		end,
	}
	local function require() return function() return api end end
	-- ROTATION
	function f.limit()
		f.events["limit.hit"]({provider = "codex", account = "primary"})
	end
	return f
end

do
	local f = fixture()
	f.limit()
	f.limit()
	f.events["limit.hit"]({provider="codex", blocked_turn=true, chat="late"})
	assert(#f.calls == 1 and f.calls[1] == "high")
	f = fixture()
	f.values["next-codex"] = "low"
	f.limit()
	assert(#f.calls == 1 and f.calls[1] == "low")
	for _, target in {"spent","offline","different","removed","primary","stay","broken"} do
		f = fixture()
		f.values["next-codex"] = target
		f.limit()
		f.limit()
		assert(#f.calls == 0 and #f.notices <= 1)
	end
	f = fixture()
	f.values["next-codex"] = "spent"
	f.now = 61000
	f.limit()
	assert(f.calls[1] == "spent")
	f = fixture()
	f.events["limit.hit"]({provider="codex",blocked_turn=true,chat="pinned"})
	f.events["limit.hit"]({provider="codex",account="low"})
	f.events["limit.hit"]({provider="codex",account="primary",resets_at=9999})
	assert(#f.calls == 0)
	f = fixture()
	f.refused = "failed"
	f.limit()
	assert(#f.calls == 1)
	f = fixture()
	f.status = "busy"
	f.limit()
	f.status = "switched"
	f.values["next-codex"] = "low"
	f.events["turn.finished"]({})
	assert(#f.calls == 2 and f.calls[2] == "low")
	for _, event in {"disable","reset","manual","timeout"} do
		f = fixture()
		f.status = "busy"
		f.limit()
		if event == "disable" then
			f.values.codex = false
			f.change("codex",false)
		elseif event == "reset" then
			f.events["usage.reset"]({provider="codex",account="primary"})
		elseif event == "manual" then
			f.events["account.switched"]({provider="codex",account="low"})
		else
			f.now += 1800001
		end
		f.events["turn.finished"]({})
		assert(#f.calls == 1)
	end
	f = fixture()
	f.pause = true
	f.limit()
	f.values.codex = false
	f.change("codex",false)
	f.resume(f.logins)
	assert(#f.calls == 0)
	print("Passed quota ranking, explicit backup, unavailable, duplicate, pinned, stale and deferred rotations")
end
