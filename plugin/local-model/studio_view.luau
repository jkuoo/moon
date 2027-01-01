-- The model page uses the same controls, shape and typography as Settings.
local Button = require("@ds/button")
local Select = require("@ds/select")
local Segmented = require("@ds/segmented")
local Switch = require("@ds/switch")
local Text = require("@ds/text")
local TextField = require("@ds/text_field")
local Settings = require("@ds/settings")
local banner = require("@ds/banner")
local progress = require("@ds/progress")
local format = require("./format")

local function str(v)
	return if type(v) == "string" then v else ""
end

local function bytes(n)
	if type(n) ~= "number" then return "" end
	if n >= 1073741824 then return string.format("%.2f GiB", n / 1073741824) end
	if n >= 1048576 then return string.format("%.1f MiB", n / 1048576) end
	return string.format("%.0f KiB", n / 1024)
end

local function description(item)
	local parts = {}
	local function add(value)
		if str(value) ~= "" then table.insert(parts, value) end
	end
	add(str(item.quant))
	add(str(item.format))
	if type(item.parts) == "number" and item.parts > 1 then add(tostring(item.parts) .. " shards") end
	if str(item.mmproj) ~= "" then add("Vision file") end
	if type(item.size_bytes) == "number" then add(bytes(item.size_bytes) .. " on disk") end
	if type(item.ram_bytes) == "number" and item.ram_bytes == item.vram_bytes then
		add("Est. " .. bytes(item.ram_bytes) .. " in RAM or VRAM for weights alone")
	else
		if type(item.ram_bytes) == "number" then add("Est. RAM " .. bytes(item.ram_bytes)) end
		if type(item.vram_bytes) == "number" then add("Est. VRAM " .. bytes(item.vram_bytes)) end
	end
	return table.concat(parts, " · ")
end

local function tools(...)
	return ui.row { gap = "$space.2", items = "center", flex_wrap = true, ... }
end

local function button(label, click, disabled, tone)
	return Button {label, size="sm", tone=tone or "secondary", disabled=disabled, on_click=click}
end

local function list(values)
	local options = {}
	for _, value in values do
		table.insert(options, {value=value, label=value})
	end
	return options
end

local function redraw(source, draw)
	return ui.presence(function()
		return ui.json.encode(source())
	end, function()
		return draw(source())
	end, { w_full=true })
end

local function box(title, description, children)
	return Settings.Section {title=title, description=description, Settings.Group(children)}
end

local function expand(label, state)
	return button(function() return if state:get() then "Hide" else label end, function() state:toggle() end, nil, "ghost")
end

return function(studio, server)
	local M = {}
	local busy = studio.disabled

	function M.notifications()
		return ui.column {
			w_full=true, gap="$space.2",
			ui.show(function() return studio.busy:get() ~= "" end,
				Text {function() return studio.busy:get() end, style="caption", tone="secondary"}),
			ui.show(function() return studio.notice:get() ~= false end,
				ui.presence(function()
					local n = studio.notice:get()
					return if n then n.tone else "none"
				end, function(tone)
					if tone == "none" then return ui.div {} end
					return banner.Callout {
						tone=tone,
						title=function()
							local n = studio.notice:get()
							return if n then n.text else ""
						end,
						on_dismiss=function() studio.notice:set(false) end,
					}
				end, {w_full=true})),
			ui.show(function() return studio.confirm:get() ~= false end,
				banner.Callout {
					tone="warning",
					title=function()
						local c = studio.confirm:get()
						return if c then c.title else ""
					end,
					body=function()
						local c = studio.confirm:get()
						return if c then c.body else ""
					end,
					actions={{label="Cancel",on_click=studio.dismiss},{label="Confirm",on_click=studio.accept,primary=true}},
					on_dismiss=studio.dismiss,
				}),
		}
	end

	function M.engine()
		local bound = {}
		function bound:get() return studio.engine:get() end
		function bound:set(value) studio.choose(value) end
		local function about()
			local info = studio.profile:get()
			if not info.engine then return "Reading profiles…" end
			for _, engine in info.engines or {} do
				if engine.id == info.engine then
					local parts = {}
					if engine.installed == false then table.insert(parts, "Not installed")
					elseif str(engine.version) ~= "" then table.insert(parts, str(engine.version)) end
					if info.active_engine and info.active_engine ~= info.engine then
						table.insert(parts, studio.engine_name(info.active_engine) .. " is active")
					end
					if #parts > 0 then return table.concat(parts, " · ") end
				end
			end
			return "Choose a profile, then load a model to switch."
		end
		return Settings.Group {
			Settings.Row {
				label="Inference engine", description=about,
				control=Segmented {
					label="Inference engine", value=bound,
					options={{value="llama.cpp",label="llama.cpp"},{value="strata",label="Strata"}},
				},
			},
		}
	end

	function M.tabs()
		return Segmented {
			value=studio.tab, label="Local model views", fill=true,
			options={{value="models",label="Models"},{value="settings",label="Settings"},
				{value="benchmark",label="Benchmark"},{value="logs",label="Log"}},
		}
	end

	local function running() return studio.progress:get().state == "running" end

	function M.download_progress()
		local function pct()
			local p = studio.progress:get()
			if type(p.bytes) == "number" and type(p.total) == "number" and p.total > 0 then
				return math.clamp(p.bytes / p.total, 0, 1)
			end
			return nil
		end
		return ui.presence(function() return studio.progress:get().state or "idle" end, function(state)
			if state == "idle" then return ui.div {} end
			local function details()
				local p = studio.progress:get()
				local parts = {}
				if type(p.bytes) == "number" then table.insert(parts, bytes(p.bytes)) end
				if pct() then table.insert(parts, "of " .. bytes(p.total)) end
				if running() and type(p.speed) == "number" then table.insert(parts, bytes(p.speed) .. "/s") end
				if running() and type(p.eta) == "number" then table.insert(parts, format.uptime(p.eta) .. " remaining") end
				return table.concat(parts, "  ")
			end
			local function title()
				local p = studio.progress:get()
				local label = ({running="Downloading", paused="Paused", done="Complete", failed="Download failed"})[state] or state
				return label .. (if str(p.file) ~= "" then " · " .. p.file else "")
			end
			local function detail() return str(studio.progress:get().message) end
			local primary = if state == "running" then "pause" else "resume"
			return Settings.Group {
				Settings.Row {
					label=title, description=details, detail=detail, truncate=true, stacked=true,
					control=ui.row {
						w_full=true, gap="$space.2", items="center",
						ui.div {grow=1,min_w=0,progress.ProgressBar {value=pct,w_full=true,label="Download progress"}},
						if state == "done" then button("Dismiss", function() studio.progress:set({}) end, nil, "ghost")
						else button(if primary=="pause" then "Pause" else "Resume", function()
							studio.transfer({"library",primary})
						end,busy),
					},
				},
			}
		end,{w_full=true})
	end

	local function releases()
		return ui.show(function() return studio.engine:get() == "strata" end, redraw(function()
			return studio.release:get()
		end, function(release)
			local available = release.available == true or (str(release.version) ~= "" and release.installed == false)
			local parts = {}
			if str(release.version) ~= "" then table.insert(parts, "Latest " .. release.version) end
			if str(release.backend) ~= "" then table.insert(parts, release.backend) end
			if type(release.size_bytes) == "number" then table.insert(parts, bytes(release.size_bytes)) end
			if release.available == false and release.installed ~= false then table.insert(parts,"Up to date") end
			if #parts == 0 then table.insert(parts, "Check the official release for this hardware.") end
			return Settings.Group {
				Settings.Row {
					label="Strata installation", description=table.concat(parts, " · "),
					control=tools(
						button("Check release",studio.check_release,busy,"ghost"),
						if available then button("Install",function()
							studio.ask("Install Strata?", table.concat(parts," · ") .. ". The hardware-specific engine is an additional download.", "Install", function()
								studio.transfer({"library","install"})
							end)
						end,function() return busy() or running() end) else nil
					),
				},
			}
		end))
	end

	local function download()
		local repo = ui.use_state("")
		local function query()
			local value = repo:peek():match("^%s*(.-)%s*$")
			if value ~= "" and not busy() then studio.search(value) end
		end
		return Settings.Section {
			title="Download from Hugging Face",
			Settings.Group {
				Settings.Row {
					label="Repository", description="Paste a repository URL or owner/model.", stacked=true,
					control=ui.row {
						w_full=true, gap="$space.2",items="center",
						TextField {
							value=repo, name="Hugging Face repository", placeholder="https://huggingface.co/owner/model",
							grow=1, size="sm", on_commit=query,
						},
						button("Find files",query,function() return busy() or repo:get():match("^%s*$") ~= nil end),
					},
				},
			},
			redraw(function() return studio.catalog:get() end, function(catalog)
				local variants = catalog.variants or {}
				if #variants == 0 then return ui.div {} end
				local options = {}
				for _, item in variants do
					table.insert(options,{value=item.file,label=if str(item.quant) ~= "" then item.quant else item.name,
						description=item.file})
				end
				local selected = ui.use_state(variants[1].file)
				return Settings.Group {
					Settings.Row {
						label="Quantization", description=str(catalog.repo),
						control=Select {name="Quantization",value=selected,options=options,size="sm",w=220},
					},
					ui.presence(function() return selected:get() end, function(key)
						local variant
						for _, v in variants do if v.file == key then variant = v break end end
						if not variant then return ui.div {} end
						local extras, toggles = {}, {}
						for _, path in variant.companions or {} do
							local enabled = ui.use_state(false)
							table.insert(extras,{path=path, enabled=enabled})
							table.insert(toggles,Settings.Row {
								label=path, description="Companion file. Required files are included automatically.",truncate=true,
								control=Switch {value=enabled,label=path},
							})
						end
						local function start()
							local args = {"library","download",catalog.repo,key}
							for _, item in extras do
								if item.enabled:peek() then table.insert(args,item.path) end
							end
							studio.transfer(args)
						end
						table.insert(toggles,Settings.Row {
							label=variant.file,description=description(variant),truncate=true,
							control=button("Download",start,function() return busy() or running() end,"primary"),
						})
						return ui.column {w_full=true,table.unpack(toggles)}
					end,{w_full=true}),
				}
			end),
		}
	end

	local function installed()
		local discover = ui.use_state(false)
		local function pick()
			studio.file("model", function(path) studio.manage("import",path) end)
		end
		return ui.column {
			w_full=true, gap="$space.4",
			Settings.Section {
				title="Model library",
				description="Memory estimates cover weights on a single device, before KV cache and runtime overhead.",
				trail=tools(expand("Download",discover),button("Import model…",pick,busy)),
				ui.show(function() return discover:get() end,download()),
				redraw(function()
					return {models=studio.models:get(),info=studio.profile:get()}
				end,function(snapshot)
					local info = snapshot.info
					local engine = info.engine
					if not engine then return ui.div {} end
					local rows, ordered, byPath = {}, {}, {}
					-- Image generation is independent of the text profile being edited.
					for _, p in info.profiles or {} do
						if p.engine ~= "image" then continue end
						local function state()
							return server.text("image_state") or p.state or "Unloaded"
						end
						local function locked()
							return busy() or server.acting() ~= "" or state()=="Generating" or state()=="Loading"
						end
						local function control(label, verb, disabled, tone)
							return button(label, function() studio.image(verb) end, disabled, tone)
						end
						table.insert(rows, Settings.Row {
							label=p.name, stacked=true,
							description=function() return "Image generation · " .. state() .. " · 768 × 768 PNG" end,
							control=tools(
								control("Load","load",function() return locked() or state()=="Loaded" end,"primary"),
								control("Unload","unload",function() return locked() or state()=="Unloaded" end),
								control("Restart","restart",locked),
								control("Stop","stop",function() return busy() or state()~="Generating" end,"ghost")
							),
						})
					end
					local function key(path) return string.lower((string.gsub(path, "/", "\\"))) end
					for _, p in info.profiles or {} do
						if p.engine == engine and str(p.path) ~= "" then byPath[key(p.path)] = p end
					end
					local seen = {}
					for _, m in snapshot.models do
						if str(m.path) ~= "" then
							table.insert(ordered,m)
							seen[key(m.path)]=true
						end
					end
					for k, p in byPath do if not seen[k] then table.insert(ordered,p) end end
					table.sort(ordered,function(a,b)
						if (a.favorite==true) ~= (b.favorite==true) then return a.favorite==true end
						return str(a.name):lower() < str(b.name):lower()
					end)
					for _, item in ordered do
						local p = byPath[key(item.path)]
						local loaded = p and p.loaded == true
						local native = string.lower(item.path):match("%.strata$") ~= nil
						local target = if native then "strata" else engine
						local infoLine = description(item)
						local name = if str(item.name) ~= "" then item.name else item.path
						local function show_details()
							local parts = {if loaded then "Loaded" else studio.engine_name(target)}
							if infoLine ~= "" then table.insert(parts,infoLine) end
							return table.concat(parts," · ")
						end
						local function remove()
							local body = if item.managed then "Delete Moon’s downloaded model files from disk? This cannot be undone."
								else "Remove this entry from the library? The files will stay on disk."
							studio.ask("Remove " .. name .. "?",body,"Remove",function()
								studio.manage("remove",item.path)
							end)
						end
						table.insert(rows,Settings.Row {
							label=name,description=show_details(),truncate=true,stacked=true,
							control=tools(
								button(if loaded then "Unload" elseif target~=engine then "Use Strata" else "Load model",function()
									if loaded then server.act("stop") else studio.switch(target,item.path) end
								end,function() return busy() or server.acting() ~= "" end),
								button(if item.favorite then "Unfavorite" else "Favorite",function()
									studio.manage("favorite",item.path)
								end,busy,"ghost"),
								button("Remove…",remove,function() return busy() or loaded==true end,"ghost")
							),
						})
					end
					if #rows == 0 then
						table.insert(rows,Settings.Row {label="No models found",description="Import a model or choose a download above."})
					end
					return Settings.Group(rows)
				end),
			},
		}
	end

	function M.models()
		return ui.column {w_full=true,gap="$space.4",releases(),installed()}
	end

	local function editor(info)
		if not info.engine then return ui.div {} end
		local prefs = info.settings or {}
		local saved = {}
		local function row(key, label, kind, current, options, advanced)
			local value = if kind=="switch" then current==true elseif current==nil or current==ui.null then "" else tostring(current)
			local state = ui.use_state(value)
			table.insert(saved,{key=key, label=label, kind=kind, value=value, state=state, advanced=advanced})
			local input
			if kind == "switch" then
				input = Switch {value=state,label=label}
			elseif kind == "select" then
				input = Select {value=state,options=list(options or {}),size="sm",name=label,w=184}
			elseif key == "exe" or key == "model_dir" then
				input = ui.row {
					w_full=true, gap="$space.2", items="center",
					TextField {name=label,value=state,size="sm",grow=1,placeholder="Automatic"},
					if key=="exe" then button("Browse…",function()
						studio.file("server",function(path) state:set(path) end)
					end,busy) else nil,
				}
			else
				input = TextField {
					name=label,value=state,size="sm",w=if kind=="number" then 125 else 200,
					inputmode=if kind=="number" then "numeric" else "text",
				}
			end
			return Settings.Row {
				label=label, control=input, stacked=key=="exe" or key=="model_dir",
			}
		end
		local function save()
			local data = {engine=info.engine}
			local controls = {}
			for _, field in saved do
				local value = field.state:peek()
				if value == field.value then continue end
				if field.kind=="number" then
					value=tonumber(value)
					if not value or value ~= value or math.abs(value) > 9007199254740991 then
						studio.fail(field.label .. " needs a valid number.")
						return
					end
					if value ~= math.floor(value) and not field.advanced then
						studio.fail(field.label .. " needs a whole number.")
						return
					end
					if type(field.min)=="number" and value < field.min then
						studio.fail(field.label .. " must be at least " .. tostring(field.min) .. ".")
						return
					end
					if type(field.max)=="number" and value > field.max then
						studio.fail(field.label .. " must be at most " .. tostring(field.max) .. ".")
						return
					end
				end
				if field.advanced then controls[field.key]=value else data[field.key]=value end
			end
			if next(controls) then data.controls = controls end
			studio.apply(data)
		end
		local performance = {}
		if type(info.presets)=="table" and #info.presets > 0 then
			table.insert(performance,row("preset","Performance preset","select",prefs.preset,info.presets))
		end
		table.insert(performance,row("context_window","Context length","number",prefs.context_window))
		table.insert(performance,row("max_output_tokens","Maximum output tokens","number",prefs.max_output_tokens))
		table.insert(performance,row("compact_at_percent","Auto-compact at (%)","number",prefs.compact_at_percent))
		local advanced = {}
		for _, spec in info.controls or {} do
			local item = row(spec.key,spec.label,spec.kind,spec.value,spec.options,true)
			saved[#saved].min = spec.min
			saved[#saved].max = spec.max
			table.insert(advanced,item)
		end
		local open = ui.use_state(false)
		local files = ui.use_state(false)
		local function changed()
			for _, field in saved do
				if field.value ~= field.state:get() then return true end
			end
			return false
		end
		return ui.column {
			w_full=true, gap="$space.4",
			box(studio.engine_name(info.engine) .. " profile", if str(info.recommendation) ~= "" then info.recommendation else nil, performance),
			Settings.Section {
				title="Engine files and connection",
				trail=expand("Show",files),
				ui.show(function() return files:get() end,Settings.Group {
					row("exe","Engine program","text",prefs.exe),
					row("model_dir","Model directory","text",prefs.model_dir),
					row("port","Local port","number",prefs.port),
					row("autostart","Start when a chat needs this model","switch",prefs.autostart),
				}),
			},
			ui.show(function() return #advanced>0 end, Settings.Section {
				title="Advanced controls", trail=expand("Show",open),
				ui.show(function() return open:get() end, Settings.Group(advanced)),
			}),
			tools(
				button("Save profile",save,function() return busy() or not changed() end,"primary"),
				button("Discard changes",function()
					for _,field in saved do field.state:set(field.value) end
				end,function() return busy() or not changed() end,"ghost")
			),
		}
	end

	function M.settings()
		return redraw(function() return studio.profile:get() end,editor)
	end

	function M.benchmark()
		local contexts = ui.use_state("512,2048")
		local function measuring() return studio.busy:get() == "Benchmark running…" end
		local function number(n, unit)
			return if type(n)=="number" then string.format("%.1f %s",n,unit) else "—"
		end
		local function run()
			local raw = string.gsub(contexts:peek(),"%s+","")
			if raw=="" or string.find(raw,"[^%d,]") or string.match(raw,"^,") or string.match(raw,",$") or string.find(raw,",,") then
				studio.fail("Enter token counts separated by commas.")
				return
			end
			studio.benchmark(raw)
		end
		return Settings.Section {
			title="Benchmark",
			description="Measure the loaded model with test prompts. Use comma-separated token counts and leave the server idle during the run.",
			Settings.Group {
				Settings.Row {
					label="Prompt lengths", stacked=true,
					control=ui.row {
						w_full=true, gap="$space.2",items="center",
						TextField {value=contexts,name="Prompt lengths",size="sm",grow=1},
						ui.show(measuring,button("Cancel",studio.cancel_benchmark),
							button("Run benchmark",run,function() return busy() or server.phase()~="running" end,"primary")),
					},
				},
			},
			redraw(function() return studio.bench:get() end,function(report)
				local rows = {}
				for _, sample in report.results or {} do
					local title = tostring(sample.context) .. " tokens"
					local parts = {"Prompt " .. number(sample.prompt_tps,"tok/s"), "Generation " .. number(sample.generation_tps,"tok/s"),
						"Latency " .. number(sample.latency_ms,"ms")}
					if type(sample.ram_mb)=="number" then table.insert(parts,"RAM " .. format.memory(sample.ram_mb)) end
					if type(sample.vram_mb)=="number" then table.insert(parts,"VRAM " .. format.memory(sample.vram_mb)) end
					table.insert(rows,Settings.Row {
						label=title,description=table.concat(parts," · "),detail=str(sample.message),
						control=Text {if sample.ok then "Passed" else "Failed",tone=if sample.ok then "secondary" else "danger"},
					})
				end
				if #rows==0 then return ui.div {} end
				return Settings.Group(rows)
			end),
		}
	end
	return M
end
