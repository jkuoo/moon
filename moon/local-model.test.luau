-- Run with local-model.test.js. The fixture records semantic controls and the
-- exact typed CLI requests without opening a server or reading user settings.
local function state(value)
	return {
		get=function() return value end, peek=function() return value end,
		set=function(_,v) value=v end, toggle=function() value=not value end,
	}
end
local function node(props) return props end
local ui = {
	state=function(_,v) return state(v) end, use_state=state, json={encode=node},
	row=node, div=node, column=node, null={}, on_cleanup=function() end, every=function() end,
	show=function(on,a,b) return if on() then a else b end,
	presence=function(get,draw) return draw(get()) end,
}
local function ctrl(kind)
	return function(props)
		props.kind=kind
		return props
	end
end
local modules = {
	["@ds/settings"]={Group=node,Section=node,Row=node},
	["@ds/select"]=ctrl("select"),["@ds/segmented"]=ctrl("segmented"),
	["@ds/switch"]=ctrl("switch"),["@ds/text"]=node,["@ds/text_field"]=ctrl("input"),
	["@ds/button"]=ctrl("button"),["@ds/banner"]={Callout=ctrl("banner")},
	["@ds/progress"]={ProgressBar=ctrl("progress")},
}
local function require(name) return assert(modules[name],name) end

-- PLUGIN_MODULES

local function find(root,kind,name)
	if type(root)~="table" then return nil end
	if root.kind==kind and (not name or root.label==name or root.name==name or root[1]==name) then return root end
	for key,child in root do
		if type(key)=="number" or key=="control" or key=="trail" then
			local found=find(child,kind,name)
			if found then return found end
		end
	end
	return nil
end
local function button(root,name)
	return assert(find(root,"button",name),"Missing button " .. name)
end
local function clicked(root,name)
	local item=button(root,name)
	assert(not item.disabled or not item.disabled(),name .. " is disabled")
	item.on_click()
end
local function noop() end
local written, reads, catalogs, benchmarks, status, listener, location = {},{}, {},{},nil,nil,nil
local function queue(items)
	return function(args,timeout,done)
		assert(timeout<=300,"timeout exceeds plugin command budget")
		table.insert(items,{args=args,done=done})
	end
end
local ctl = {
	write=queue(written),read=queue(reads),catalog=queue(catalogs),measure=queue(benchmarks),
	problem=function(answer) if not answer.ok then return "failed" end end,
	message=function(answer) return answer.json.message end,
}
local function answer(job,value) job.done({ok=value.ok~=false,json=value}) end
local host = {
	setting=function() return state("llama.cpp") end,
	on_setting=function(cb) listener=cb end,
	set_status=function(_,s) status=s end,
	open=function(route) location=route end,
}
local server = {on_status=noop,refresh=noop,read_log=noop,phase=function() return "running" end,acting=function() return "" end}
local studio = require("./studio")(host,ctl,server,{check=noop},{recheck=noop})
local view = require("./studio_view")(studio,server)
local function profile(engine)
	return {ok=true,engine=engine,active_engine="llama.cpp",settings={
		preset="Balanced",context_window=262144,max_output_tokens=32768,port=8081,compact_at_percent=75,
	},controls={{key="threads",kind="number",label="Threads",min=1,max=32,value=8}},
		presets={"Balanced","Custom"},profiles={},engines={{id=engine,installed=true,version="1"}}}
end
-- A delayed response for one engine cannot override a newer choice.
studio.refresh("llama.cpp")
find(view.engine(),"segmented").value:set("strata")
assert(#catalogs==2 and catalogs[2].args[3]=="strata")
answer(catalogs[2],profile("strata"))
answer(catalogs[1],profile("llama.cpp"))
assert(studio.profile:get().engine=="strata" and #written==0)
listener("inference_engine","strata")
assert(written[1].args[3].engine=="strata")
answer(written[1],{ok=true})
answer(catalogs[3],profile("strata"))
assert(status.badge=="llama.cpp")
-- Editing context sends only the changed field and the engine.
local settings=view.settings()
assert(not find(settings,"input","Threads"))
assert(not find(settings,"switch","MTP"))
find(settings,"input","Context length").value:set("invalid")
clicked(settings,"Save profile")
assert(#written==1 and studio.notice:get().tone=="danger")
find(settings,"input","Context length").value:set("131072")
clicked(settings,"Save profile")
local fields=written[2].args[3]
assert(fields.engine=="strata" and fields.context_window==131072 and fields.port==nil and fields.controls==nil)
answer(written[2],{ok=true})
-- Loading must never force-cancel a request without explicit confirmation.
studio.models:set({{path="D:/models/model.gguf",name="Model",favorite=false}})
clicked(view.models(),"Load model")
assert(written[3].args[3]=="strata" and written[3].args[4]=="D:/models/model.gguf")
assert(not table.find(written[3].args,"--confirm"))
answer(written[3],{ok=false,needs_confirmation=true,message="Active request"})
assert(studio.confirm:get().body=="Active request" and #written==3)
studio.dismiss()
assert(not studio.confirm:get() and #written==3)
clicked(view.models(),"Load model")
answer(written[4],{ok=false,needs_confirmation=true})
studio.accept()
assert(table.find(written[5].args,"--confirm"))
answer(written[5],{ok=true})
clicked(view.models(),"Remove…")
assert(studio.confirm:get() and #written==5)
studio.accept()
assert(written[6].args[2]=="remove" and written[6].args[4]=="--confirm")
answer(written[6],{ok=true})
-- A removed entry vanishes on the next library snapshot.
answer(catalogs[#catalogs-1],{ok=true,models={}})
assert(not find(view.models(),"button","Load model"))
-- An active job can be paused independently of the catalog lane.
studio.progress:set({state="running",bytes=2,total=8,speed=2,eta=3})
local transfer=view.download_progress()
assert(find(transfer,"progress").value()==0.25)
clicked(transfer,"Pause")
assert(written[7].args[2]=="pause")
answer(written[7],{ok=true})
answer(reads[#reads],{ok=true,state="paused"})
clicked(view.download_progress(),"Resume")
assert(written[8].args[2]=="resume")
answer(written[8],{ok=true})
-- Benchmark cancellation must use its own command and leave the server running.
clicked(view.benchmark(),"Run benchmark")
assert(benchmarks[1].args[3]=="512,2048")
clicked(view.benchmark(),"Cancel")
assert(written[9].args[1]=="benchmark" and written[9].args[2]=="cancel")
studio.open("logs")
assert(location.plugin=="local-model" and location.page=="server" and studio.tab:get()=="logs")
local stats = require("./reading").from({ok=true,system={},server={telemetry={
	work={active=2},rates={prefill_tok_s=42.5,answer_tok_s=9.5},
}},usage={latest={id="qa",last={prompt_per_second=46,output_per_second=6}}}})
assert(stats.active_requests==2 and stats.prompt_tps==42.5 and stats.generation_tps==9.5)
assert(stats.chat.prompt_speed==46 and stats.chat.speed==6 and stats.acceptance_rate==nil)
print("Local model UI contracts passed")
